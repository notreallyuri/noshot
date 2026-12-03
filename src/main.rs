mod config;
mod draw;
mod hyprland;
mod image;
mod ocr;
mod output;
mod paint;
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

    /// Monitor for `screen` (default: the focused one).
    #[arg(long, short)]
    output: Option<String>,

    /// Include the mouse pointer.
    #[arg(long)]
    cursor: bool,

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

    /// Where to save captures.
    #[arg(long, env = "NOSHOT_DIR")]
    dir: Option<PathBuf>,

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
}

/// The config file with the command line applied on top.
struct Settings {
    copy: bool,
    save: bool,
    ask: bool,
    dir: PathBuf,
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
            save: default_has(Act::Save) && !cli.no_save,
            ask: cli.ask || cfg.save.mode == SaveMode::Ask,
            dir: cli.dir.clone().unwrap_or_else(|| config::expand(&cfg.save.dir)),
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
            let mime = args.next().and_then(|a| a.into_string().ok()).unwrap_or_else(|| "image/png".into());
            return report(output::serve_clipboard(&mime));
        }
        Some(output::NOTIFY_SAVED) => {
            let summary = args.next().unwrap_or_default();
            let path = PathBuf::from(args.next().unwrap_or_default());
            return report(output::run_notify_saved(&summary.to_string_lossy(), &path));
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
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let file = File::create(dir.join("noshot.lock")).context("creating the lock file")?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e).context("locking"),
    }
}

/// Draw the overlay's annotations onto the composed selection, at the scale
/// the composition came out at.
fn annotate(image: &mut Image, area: Rect, strokes: &[draw::Stroke]) {
    let scale = image.width as f64 / area.w.max(1) as f64;
    let (width, height) = (image.width as usize, image.height as usize);
    let mut canvas = paint::Canvas { data: &mut image.data, width, height };
    draw::render(&mut canvas, strokes, (area.x as f64, area.y as f64), scale, area);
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
            let Some((area, chosen, strokes)) = session.select(windows, s.instant, s.edit, &s.style)? else { return Ok(false) };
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
            let area = shots.iter().map(|s| s.logical).reduce(|a, b| a.union(&b)).unwrap_or(Rect::new(0, 0, 0, 0));
            compose(shots, area)
        }
    }
    .ok_or_else(|| anyhow!("the selection is not on any monitor"))?;
    let mut image = image;
    if let Some((area, strokes)) = annotations {
        annotate(&mut image, area, &strokes);
    }

    // the screen is ours again; everything from here is bookkeeping
    drop(session);
    drop(lock);

    let png = image.to_png()?;

    if cli.stdout {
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
    if action == Action::Search {
        return search(&png, s).map(|()| true);
    }
    if action == Action::Text {
        return text(&image, s).map(|()| true);
    }

    // a button picked in the overlay does exactly that, whatever the default is
    let (want_copy, want_save) = match action {
        Action::Copy => (true, false),
        Action::Save => (false, true),
        Action::Default => (s.copy, s.save),
        Action::Search | Action::Text => unreachable!("handled above"),
    };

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

    let saved = match (want_save, s.ask) {
        (false, _) => None,
        (true, false) => Some(output::save(&png, &s.dir, &s.name_format)?),
        (true, true) => output::save_as(&png, &s.dir, &s.name_format)?,
    };

    match (&saved, copied) {
        (Some(path), copied) if s.notify_save => {
            let summary = if copied { "Screenshot copied and saved" } else { "Screenshot saved" };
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
        output::notify("Reverse search", "Opened Google Lens — image URL copied", None);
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
