mod config;
mod draw;
mod hyprland;
mod icons;
mod image;
mod ocr;
mod output;
mod paint;
mod record;
mod search;
mod ui;
mod wayland;

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow};
use clap::{Parser, ValueEnum};

use crate::config::{Act, Config, SaveMode};
use crate::image::{Image, Rect, compose};
use crate::ui::Action;
use crate::wayland::Session;

/// Freeze, select and capture on Hyprland.
///
/// Settings live in ~/.config/nothings/noshot.toml (see --default-config);
/// the flags below override them for one run.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// What to capture.
    #[arg(value_enum, default_value_t = Mode::Region)]
    mode: Mode,

    /// Monitor for `screen` (default: the focused one), `record` or `replay`.
    #[arg(long, short, conflicts_with_all = ["pick", "window", "focused", "region"])]
    output: Option<String>,

    /// Include the mouse pointer (`record`: on unless the config says otherwise).
    #[arg(long)]
    cursor: bool,

    /// `record`, `replay`: choose a screen or window in the desktop portal's picker (the default for `record`).
    #[arg(long, conflicts_with_all = ["window", "focused"])]
    pick: bool,

    /// `record`: same as --pick; the picker offers windows too.
    #[arg(long, conflicts_with = "focused")]
    window: bool,

    /// `record`, `replay`: the focused monitor, no dialog (the default for `replay`).
    #[arg(long)]
    focused: bool,

    /// `record`: one region of one monitor. Without a value, select it on a
    /// frozen overlay (Record or Enter starts, Escape cancels); with one,
    /// `--region=800x600+100+50` (or `--region="100,50 800x600"`, slurp's
    /// format; logical coordinates), no overlay. A selection across monitors
    /// is cut to the monitor it covers most; odd sizes are rounded down to even.
    #[arg(
        long,
        value_name = "WxH+X+Y",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        conflicts_with_all = ["pick", "window", "focused"]
    )]
    region: Option<String>,

    /// `record`, `replay`: also record the desktop's sound.
    #[arg(long)]
    audio: bool,

    /// `record`, `replay`: also record the microphone (mixed with --audio into one track).
    #[arg(long)]
    mic: bool,

    /// `record`, `replay`: leave the pointer out.
    #[arg(long, conflicts_with = "cursor")]
    no_cursor: bool,

    /// `record`, `replay`: frames per second.
    #[arg(long)]
    fps: Option<u32>,

    /// `record`, `replay`: medium, high, very_high or ultra.
    #[arg(long)]
    quality: Option<String>,

    /// `record`, `replay`: h264, hevc, av1, ...
    #[arg(long)]
    codec: Option<String>,

    /// `record`: stop by itself after this many seconds (0 = never).
    #[arg(long, value_name = "SECS")]
    duration: Option<u32>,

    /// `replay`: how many seconds the buffer keeps (the config's `replay_seconds`
    /// otherwise). `replay-save`: save only the last SECS seconds of it.
    #[arg(long, value_name = "SECS")]
    seconds: Option<u32>,

    /// Write the PNG to stdout and do nothing else (no save, copy or notification).
    #[arg(long)]
    stdout: bool,

    /// Leave copying out of the default action.
    #[arg(long)]
    no_copy: bool,

    /// Leave saving out of the default action.
    #[arg(long)]
    no_save: bool,

    /// Pick where to save in the desktop's save dialog.
    #[arg(long)]
    ask: bool,

    /// `region`: capture as soon as the drag ends, skipping the editing step.
    #[arg(long)]
    instant: bool,

    /// `region`: start in drawing mode; the configured edit tool is picked up
    /// as soon as the first selection is made.
    #[arg(long, conflicts_with = "instant")]
    edit: bool,

    /// Make reverse image search the default action: upload the capture to a
    /// public image host and open Google Lens on it (nothing is saved).
    #[arg(long)]
    search: bool,

    /// Make text recognition (OCR) the default action: read the text in the
    /// capture and copy it (nothing is saved).
    #[arg(long, conflicts_with = "search")]
    ocr: bool,

    /// Notify on every success, whatever the config says.
    #[arg(long, conflicts_with = "no_notify")]
    notify: bool,

    /// Send no notifications at all, not even for errors.
    #[arg(long)]
    no_notify: bool,

    /// Where to save captures (`record`: recordings).
    #[arg(long, env = "NOSHOT_DIR")]
    dir: Option<PathBuf>,

    /// Write the capture directly to this file (instead of `dir` / `name_format`).
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with_all = ["dir", "name_format", "ask", "no_save", "stdout"]
    )]
    file: Option<PathBuf>,

    /// strftime pattern for file names.
    #[arg(long)]
    name_format: Option<String>,

    /// Read settings from this file instead.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Print a commented config with every default, then exit.
    #[arg(long)]
    default_config: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    /// Drag a rectangle on the frozen screen (click for a window, or a whole monitor), adjust it, then pick an action.
    Region,
    /// One whole monitor, no interaction.
    Screen,
    /// Every monitor stitched together.
    All,
    /// Start recording the screen, or stop if one is running.
    Record,
    /// The recording menu: the options before a recording, the live strip during one.
    RecordMenu,
    /// Stop the recording and save it.
    RecordStop,
    /// Pause the recording, or resume it if paused.
    RecordPause,
    /// Print the recording state as JSON, for a status bar.
    Status,
    /// Keep the last seconds of the screen in memory (instant replay), or stop doing so.
    Replay,
    /// Save the instant-replay buffer to a clip.
    ReplaySave,
}

impl Mode {
    fn record_command(self) -> Option<record::Command> {
        match self {
            Mode::Record => Some(record::Command::Toggle),
            Mode::RecordMenu => Some(record::Command::Menu),
            Mode::RecordStop => Some(record::Command::Stop),
            Mode::RecordPause => Some(record::Command::Pause),
            Mode::Status => Some(record::Command::Status),
            Mode::Replay => Some(record::Command::Replay),
            Mode::ReplaySave => Some(record::Command::ReplaySave),
            _ => None,
        }
    }
}

/// Flags that don't fit `replay` / `replay-save` (or `--seconds` outside them).
fn misplaced_replay_flags(cli: &Cli) -> Option<String> {
    let (mode, wrong): (&str, Vec<(&str, bool)>) = match cli.mode {
        Mode::Replay => (
            "replay",
            vec![
                ("--region", cli.region.is_some()),
                ("--duration", cli.duration.is_some()),
            ],
        ),
        Mode::ReplaySave => (
            "replay-save",
            vec![
                ("--output", cli.output.is_some()),
                ("--pick", cli.pick),
                ("--window", cli.window),
                ("--focused", cli.focused),
                ("--region", cli.region.is_some()),
                ("--audio", cli.audio),
                ("--mic", cli.mic),
                ("--cursor", cli.cursor),
                ("--no-cursor", cli.no_cursor),
                ("--fps", cli.fps.is_some()),
                ("--quality", cli.quality.is_some()),
                ("--codec", cli.codec.is_some()),
                ("--duration", cli.duration.is_some()),
            ],
        ),
        _ => {
            return cli
                .seconds
                .is_some()
                .then(|| "--seconds only works with replay and replay-save".to_string());
        }
    };
    let names: Vec<&str> = wrong.iter().filter(|(_, set)| *set).map(|(n, _)| *n).collect();
    (!names.is_empty()).then(|| format!("{} can't be used with {mode}", names.join(", ")))
}

/// Flags that belong to one family of modes only, named when misused.
fn misplaced_flags(cli: &Cli) -> Option<String> {
    if let Some(problem) = misplaced_replay_flags(cli) {
        return Some(problem);
    }
    let (shots, recs): (&[_], &[_]) = (
        &[
            ("--stdout", cli.stdout),
            ("--no-copy", cli.no_copy),
            ("--no-save", cli.no_save),
            ("--ask", cli.ask),
            ("--file", cli.file.is_some()),
            ("--instant", cli.instant),
            ("--edit", cli.edit),
            ("--search", cli.search),
            ("--ocr", cli.ocr),
        ],
        &[
            ("--pick", cli.pick),
            ("--window", cli.window),
            ("--focused", cli.focused),
            ("--region", cli.region.is_some()),
            ("--audio", cli.audio),
            ("--mic", cli.mic),
            ("--no-cursor", cli.no_cursor),
            ("--fps", cli.fps.is_some()),
            ("--quality", cli.quality.is_some()),
            ("--codec", cli.codec.is_some()),
            ("--duration", cli.duration.is_some()),
        ],
    );
    let (wrong, family, kind) = if cli.mode.record_command().is_some() {
        (shots, "screenshots", "recording")
    } else {
        (recs, "recording", "screenshot")
    };
    let names: Vec<&str> = wrong
        .iter()
        .filter(|(_, set)| *set)
        .map(|(n, _)| *n)
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "{} only work{} with {family}, not with a {kind} mode",
            names.join(", "),
            if names.len() == 1 { "s" } else { "" }
        )
    })
}

/// The config file with the command line applied on top.
struct Settings {
    copy: bool,
    save: bool,
    ask: bool,
    dir: PathBuf,
    file: Option<PathBuf>,
    name_format: String,
    cursor: bool,
    instant: bool,
    edit: Option<draw::Tool>,
    windows: bool,
    notify_save: bool,
    notify_copy: bool,
    notify_errors: bool,
    search: bool,
    ocr: bool,
    notify_search: bool,
    search_cfg: config::Search,
    ocr_cfg: config::Ocr,
    style: config::Style,
}

impl Settings {
    fn new(cli: &Cli, mut cfg: Config) -> Self {
        let default_has = |a| cfg.actions.default.contains(&a);
        Self {
            copy: default_has(Act::Copy) && !cli.no_copy,
            save: cli.file.is_some() || (default_has(Act::Save) && !cli.no_save),
            ask: cli.ask || cfg.save.mode == SaveMode::Ask,
            dir: cli
                .dir
                .clone()
                .unwrap_or_else(|| config::expand(&cfg.save.dir)),
            file: cli.file.clone(),
            name_format: cli.name_format.clone().unwrap_or(cfg.save.name_format),
            cursor: cli.cursor || cfg.capture.cursor,
            // --edit wins over `instant` in the config: there is no editing step to draw in otherwise
            instant: !cli.edit && (cli.instant || cfg.region.instant),
            edit: (cli.edit || cfg.region.edit).then(|| cfg.region.edit_tool.tool()),
            windows: cfg.region.windows,
            notify_save: !cli.no_notify && (cli.notify || cfg.notify.on_save),
            notify_copy: !cli.no_notify && (cli.notify || cfg.notify.on_copy),
            notify_errors: !cli.no_notify && !cli.stdout && cfg.notify.errors,
            search: cli.search,
            ocr: cli.ocr,
            ocr_cfg: std::mem::take(&mut cfg.ocr),
            notify_search: !cli.no_notify,
            search_cfg: std::mem::take(&mut cfg.search),
            style: cfg.style,
        }
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    match args.next().and_then(|a| a.into_string().ok()).as_deref() {
        Some(output::SERVE_CLIPBOARD) => {
            let mime = args
                .next()
                .and_then(|a| a.into_string().ok())
                .unwrap_or_else(|| "image/png".into());
            return report(output::serve_clipboard(&mime));
        }
        Some(output::NOTIFY_SAVED) => {
            let summary = args.next().unwrap_or_default();
            let path = PathBuf::from(args.next().unwrap_or_default());
            return report(output::run_notify_saved(&summary.to_string_lossy(), &path));
        }
        Some(record::TIMER) => {
            let rest: Vec<String> = args.filter_map(|a| a.into_string().ok()).collect();
            return report(record::run_timer(&rest));
        }
        _ => {}
    }

    let cli = Cli::parse();
    if cli.default_config {
        print!("{}", config::EXAMPLE);
        return ExitCode::SUCCESS;
    }

    let cfg = match config::load(cli.config.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            // a broken config is worth a popup: otherwise Print just silently does nothing
            eprintln!("noshot: {e:#}");
            if !cli.no_notify && !cli.stdout {
                output::notify_error(&format!("{e:#}"));
            }
            return ExitCode::FAILURE;
        }
    };
    if let Some(problem) = misplaced_flags(&cli) {
        eprintln!("noshot: {problem}");
        return ExitCode::FAILURE;
    }
    if let Some(command) = cli.mode.record_command() {
        return record_main(command, &cli, &cfg);
    }
    if cli.edit && !matches!(cli.mode, Mode::Region) {
        eprintln!("noshot: --edit only works with `region`");
        return ExitCode::FAILURE;
    }
    let settings = Settings::new(&cli, cfg);

    match run(&cli, &settings) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1), // cancelled: nothing to report
        Err(e) => {
            eprintln!("noshot: {e:#}");
            if settings.notify_errors {
                output::notify_error(&format!("{e:#}"));
            }
            ExitCode::FAILURE
        }
    }
}

/// `record`, `record-menu`, `record-stop`, `record-pause`, `replay`, `replay-save` and `status`: no screenshot settings, no overlay,
/// and not the screenshot lock — a screenshot during a recording must work.
fn record_main(command: record::Command, cli: &Cli, cfg: &Config) -> ExitCode {
    let region = match cli
        .region
        .as_deref()
        .map(record::RegionArg::parse)
        .transpose()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("noshot: {e:#}");
            if !cli.no_notify && cfg.notify.errors {
                output::notify_error_as("Recording failed", &format!("{e:#}"));
            }
            return ExitCode::FAILURE;
        }
    };
    let args = record::Args {
        output: cli.output.clone(),
        pick: cli.pick || cli.window,
        focused: cli.focused,
        region,
        audio: cli.audio,
        mic: cli.mic,
        cursor: cli.cursor,
        no_cursor: cli.no_cursor,
        fps: cli.fps,
        quality: cli.quality.clone(),
        codec: cli.codec.clone(),
        duration: cli.duration,
        seconds: cli.seconds,
        dir: cli.dir.clone(),
        name_format: cli.name_format.clone(),
        notify: cli.notify,
        no_notify: cli.no_notify,
    };
    match record::run(command, &args, cfg) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1), // cancelled, or nothing to stop
        Err(e) => {
            eprintln!("noshot: {e:#}");
            if !cli.no_notify && cfg.notify.errors {
                output::notify_error_as("Recording failed", &format!("{e:#}"));
            }
            ExitCode::FAILURE
        }
    }
}

fn report(result: Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("noshot: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// One capture at a time: a second instance would photograph the first one's
/// overlay. The lock is a kernel file lock, so it vanishes with the process —
/// there is no stale lock to clean up after a crash.
fn single_instance() -> Result<Option<File>> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let file = File::create(dir.join("noshot.lock")).context("creating the lock file")?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e).context("locking"),
    }
}

/// Draw the overlay's annotations onto the composed selection, at the scale
/// the composition came out at.
fn annotate(image: &mut Image, area: Rect, strokes: &[draw::Stroke], style: &config::Style) {
    if strokes.is_empty() {
        return;
    }
    let needs_font = strokes
        .iter()
        .any(|s| matches!(s.tool, draw::Tool::Text | draw::Tool::Step));
    let font = needs_font
        .then(|| paint::Font::load(&style.font, style.font_size))
        .flatten();
    let scale = image.width as f64 / area.w.max(1) as f64;
    let (width, height) = (image.width as usize, image.height as usize);
    let mut canvas = paint::Canvas {
        data: &mut image.data,
        width,
        height,
        translucent: false,
    };
    draw::render(
        &mut canvas,
        strokes,
        None,
        (area.x as f64, area.y as f64),
        scale,
        area,
        font.as_ref(),
        &style.palette,
    );
}

/// Ok(false) when the user cancelled or another capture is already running.
fn run(cli: &Cli, s: &Settings) -> Result<bool> {
    let Some(lock) = single_instance()? else {
        eprintln!("noshot: another capture is already in progress");
        return Ok(false);
    };

    let mut session = Session::connect()?;

    let mut action = Action::Default;
    let mut annotations = None;
    let image = match cli.mode {
        Mode::Region => {
            session.capture(None, s.cursor)?;
            // right after the freeze, so the rectangles match the frozen frames
            let windows = if s.windows {
                hyprland::windows().unwrap_or_else(|e| {
                    eprintln!("noshot: no window snapping: {e:#}");
                    Vec::new()
                })
            } else {
                Vec::new()
            };
            let Some((area, chosen, strokes)) =
                session.select(windows, s.instant, s.edit, &s.style, ui::Mode::Screenshot)?
            else {
                return Ok(false);
            };
            action = chosen;
            annotations = Some((area, strokes));
            compose(session.shots(), area)
        }
        Mode::Screen => {
            let name = match &cli.output {
                Some(n) => n.clone(),
                None => hyprland::focused_monitor()
                    .or_else(|e| session.monitor_names().into_iter().next().ok_or(e))?,
            };
            let shots = session.capture(Some(&name), s.cursor)?;
            compose(shots, shots[0].logical)
        }
        Mode::All => {
            let shots = session.capture(None, s.cursor)?;
            let area = shots
                .iter()
                .map(|s| s.logical)
                .reduce(|a, b| a.union(&b))
                .unwrap_or(Rect::new(0, 0, 0, 0));
            compose(shots, area)
        }
        Mode::Record
        | Mode::RecordMenu
        | Mode::RecordStop
        | Mode::RecordPause
        | Mode::Status
        | Mode::Replay
        | Mode::ReplaySave => {
            unreachable!("dispatched in main")
        }
    }
    .ok_or_else(|| anyhow!("the selection is not on any monitor"))?;
    let mut image = image;
    if let Some((area, strokes)) = annotations {
        annotate(&mut image, area, &strokes, &s.style);
    }

    // the screen is ours again; everything from here is bookkeeping
    drop(session);
    drop(lock);

    if cli.stdout {
        let png = image.to_png()?;
        let mut out = std::io::stdout().lock();
        out.write_all(&png)?;
        out.flush()?;
        return Ok(true);
    }

    let action = match action {
        Action::Default if s.search => Action::Search,
        Action::Default if s.ocr => Action::Text,
        a => a,
    };
    if action == Action::Text {
        return text(&image, s).map(|()| true);
    }
    if action == Action::Search {
        let png = image.to_png()?;
        return search(&png, s).map(|()| true);
    }

    // a button picked in the overlay does exactly that, whatever the default is
    let (want_copy, want_save) = match action {
        Action::Copy => (true, false),
        Action::Save => (false, true),
        Action::Default => (s.copy, s.save),
        Action::Search | Action::Text => unreachable!("handled above"),
    };
    if !want_copy && !want_save {
        return Ok(true);
    }
    let png = image.to_png()?;

    // copy first: it's instant, and the save dialog may sit open a while
    let copied = want_copy
        && match output::copy(&png) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("noshot: {e:#}");
                if s.notify_errors {
                    output::notify_error(&format!("Not copied: {e:#}"));
                }
                false
            }
        };

    let saved = match (want_save, &s.file, s.ask) {
        (false, _, _) => None,
        (true, Some(path), _) => Some(output::save_to(&png, path)?),
        (true, None, false) => Some(output::save(&png, &s.dir, &s.name_format)?),
        (true, None, true) => output::save_as(&png, &s.dir, &s.name_format)?,
    };

    match (&saved, copied) {
        (Some(path), copied) if s.notify_save => {
            let summary = if copied {
                "Screenshot copied and saved"
            } else {
                "Screenshot saved"
            };
            output::notify_saved(summary, path);
        }
        (None, true) if s.notify_copy => output::notify("Screenshot copied", "", None),
        _ => {}
    }
    Ok(true)
}

/// Upload the capture, open the search, copy the image URL.
fn search(png: &[u8], s: &Settings) -> Result<()> {
    if s.notify_search {
        output::notify("Reverse search", "Uploading capture…", None);
    }
    let url = search::run(png, &s.search_cfg)?;
    if let Err(e) = output::copy_text(&url) {
        eprintln!("noshot: {e:#}");
        if s.notify_errors {
            output::notify_error(&format!("Image URL not copied: {e:#}"));
        }
    }
    if s.notify_search {
        output::notify(
            "Reverse search",
            "Opened Google Lens — image URL copied",
            None,
        );
    }
    Ok(())
}

/// Read the text in the capture and copy it.
fn text(image: &Image, s: &Settings) -> Result<()> {
    let notify_title = "OCR";
    let mut fetching = || {
        if s.notify_search {
            output::notify(notify_title, "Downloading OCR models (one time)…", None);
        }
    };
    let text = ocr::recognize(image, &s.ocr_cfg, &mut fetching)?;
    if text.is_empty() {
        if s.notify_search {
            output::notify(notify_title, "No text found in the capture", None);
        }
        return Ok(());
    }
    output::copy_text(&text).context("copying the recognized text")?;
    if s.notify_search {
        output::notify("OCR — text copied", &ocr::preview(&text, 120), None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("noshot").chain(args.iter().copied()))
    }

    fn region_of(args: &[&str]) -> Option<String> {
        parse(args).unwrap().region
    }

    #[test]
    fn region_flag_forms() {
        assert_eq!(region_of(&["record", "--region"]).as_deref(), Some(""));
        assert_eq!(
            region_of(&["record", "--region=800x600+1+2"]).as_deref(),
            Some("800x600+1+2")
        );
        assert_eq!(
            region_of(&["record", "--region=1,2 800x600"]).as_deref(),
            Some("1,2 800x600")
        );
        assert_eq!(region_of(&["record"]), None);
        // a value attaches only with `=`, so a following word is still the mode
        let cli = parse(&["--region", "record"]).unwrap();
        assert!(matches!(cli.mode, Mode::Record) && cli.region.as_deref() == Some(""));
    }

    #[test]
    fn region_conflicts_with_the_other_targets() {
        for other in [
            &["--pick"][..],
            &["--window"],
            &["--focused"],
            &["--output", "DP-1"],
        ] {
            let mut args = vec!["record", "--region"];
            args.extend(other);
            let err = parse(&args).err().unwrap_or_else(|| panic!("{other:?}"));
            assert!(err.to_string().contains("cannot be used with"), "{err}");
        }
    }

    #[test]
    fn region_is_record_only() {
        let problem = misplaced_flags(&parse(&["region", "--region"]).unwrap()).unwrap();
        assert!(problem.contains("--region"), "{problem}");
        assert!(misplaced_flags(&parse(&["record", "--region"]).unwrap()).is_none());
    }

    fn problem(args: &[&str]) -> Option<String> {
        misplaced_flags(&parse(args).unwrap())
    }

    #[test]
    fn seconds_is_for_replay_only() {
        assert!(problem(&["replay", "--seconds", "20"]).is_none());
        assert!(problem(&["replay-save", "--seconds", "5"]).is_none());
        for mode in ["record", "region", "status", "record-stop"] {
            let p = problem(&[mode, "--seconds", "5"]).unwrap();
            assert!(p.contains("--seconds"), "{mode}: {p}");
        }
    }

    #[test]
    fn replay_takes_target_and_audio_flags_but_not_record_only_ones() {
        assert!(problem(&["replay", "--output", "DP-1", "--audio", "--mic", "--fps", "30"]).is_none());
        assert!(problem(&["replay", "--focused", "--no-cursor"]).is_none());
        let p = problem(&["replay", "--duration", "5"]).unwrap();
        assert!(p.contains("--duration") && p.contains("replay"), "{p}");
        assert!(problem(&["replay", "--region"]).is_some());
        // replay-save only saves: nothing about how to record
        let p = problem(&["replay-save", "--audio", "--fps", "30"]).unwrap();
        assert!(p.contains("--audio, --fps"), "{p}");
        // screenshot-only flags are rejected as for any recording command
        assert!(problem(&["replay", "--no-save"]).is_some());
    }

    #[test]
    fn file_flag_conflicts_and_is_screenshot_only() {
        for flag in [
            &["--dir", "/tmp"][..],
            &["--name-format", "x"],
            &["--ask"],
            &["--no-save"],
            &["--stdout"],
        ] {
            let mut args = vec!["screen", "--file", "/tmp/a.png"];
            args.extend(flag);
            assert!(parse(&args).is_err(), "{flag:?}");
        }
        let p = problem(&["record", "--file", "/tmp/a.png"]).unwrap();
        assert!(p.contains("--file"), "{p}");
        assert!(problem(&["screen", "--file", "/tmp/a.png"]).is_none());
    }
}
