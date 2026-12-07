//! Screen recording: the commands, the state file the bar reads, and the
//! job description handed to an engine (`gsr.rs`: gpu-screen-recorder).
//!
//! There is no noshot daemon. The recorder is the long-running process;
//! every `noshot record…` call is a short-lived client that starts it, talks
//! to its socket, or reads the state file.

mod adopt;
mod audio;
mod clock;
mod gsr;
mod menu;
mod menu_wl;
mod region;
mod replay;
mod strip;
mod state;
mod strip_wl;
mod timer;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::config::{self, Config, Record, RecordTarget};
use crate::image::Rect;
use crate::{hyprland, output};

pub use region::RegionArg;
pub use state::{Paths, State, peek_live, pid_alive, read_live, read_live_or_adopt, status_json, write_state};
use state::{SignalGuard, lock, now, now_f64, status_state};
pub use timer::{TIMER, run_timer};
use timer::{same_recording, spawn_timer, timer_running};
#[cfg(test)]
use timer::is_timer_for;

/// What the recording is of.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// The desktop portal's picker (a screen or a window).
    Portal {
        restore: bool,
    },
    Monitor(String),
    /// A rectangle of one monitor, in logical compositor coordinates, with
    /// even sides (`region.rs`).
    Region(Rect),
}

/// noshot's description of one recording, independent of the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub target: Target,
    pub fps: u32,
    pub quality: String,
    pub codec: String,
    pub audio_codec: String,
    /// Audio sources, mixed into one track. Empty means no audio.
    pub audio: Vec<String>,
    pub cursor: bool,
    /// For a replay buffer `output` is the directory gsr keeps its buffer and writes clips in.
    pub output: PathBuf,
    pub replay: Option<Replay>,
}

/// The replay buffer's own settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Replay {
    pub seconds: u32,
    /// gsr's `-replay-storage`: `ram` or `disk`.
    pub storage: &'static str,
}

pub enum Start {
    Running {
        pid: u32,
    },
    /// The portal's picker was dismissed: not an error.
    Cancelled,
}

/// A recording backend.
pub trait Engine {
    /// Fail early, with a useful message, if `target` can't be recorded.
    fn check_target(&self, target: &Target) -> Result<()>;
    /// Start recording and return once it really has (or the picker was cancelled).
    fn start(&self, spec: &Spec) -> Result<Start>;
    /// Stop, wait for the file to be finished and return its path if the engine says.
    fn stop(&self, state: &State) -> Result<Option<PathBuf>>;
    /// Save the replay buffer (its last `seconds`, or all of it) and return the
    /// clip's path if the engine says.
    fn save_replay(&self, state: &State, seconds: Option<u32>) -> Result<Option<PathBuf>>;
    /// Pause or resume. `state.paused` is what the recorder is believed to be
    /// doing now (only needed by engines that can merely toggle).
    fn set_paused(&self, state: &State, paused: bool) -> Result<()>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Start if nothing records, stop otherwise.
    Toggle,
    /// `record-menu`: start (through the Hub) if nothing records, else the live strip.
    Menu,
    Stop,
    /// Pause, or resume if paused.
    Pause,
    Status,
    /// `replay`: arm the instant-replay buffer, or stop it if it runs.
    Replay,
    /// `replay-save`: write the buffer to a file.
    ReplaySave,
}

/// The command line, as far as recording cares.
#[derive(Default)]
pub struct Args {
    pub output: Option<String>,
    /// `--pick` or `--window`: the portal's picker.
    pub pick: bool,
    pub focused: bool,
    /// `--region`: pick it in the overlay, or give it as geometry.
    pub region: Option<RegionArg>,
    pub audio: bool,
    pub mic: bool,
    pub cursor: bool,
    pub no_cursor: bool,
    pub fps: Option<u32>,
    pub quality: Option<String>,
    pub codec: Option<String>,
    /// `--duration`: auto-stop after this many seconds (0 = never).
    pub duration: Option<u32>,
    /// `--seconds`: the replay buffer's length (`replay`), or how much of it to save (`replay-save`).
    pub seconds: Option<u32>,
    pub dir: Option<PathBuf>,
    pub name_format: Option<String>,
    pub notify: bool,
    pub no_notify: bool,
}

impl Args {
    /// Whether a plain `noshot record` (no target or option flags) was asked
    /// for, the only start that opens the options menu. `dir`, `name_format`
    /// and the notification flags don't count: they pick no recording option.
    pub fn is_plain(&self) -> bool {
        self.output.is_none()
            && !self.pick
            && !self.focused
            && self.region.is_none()
            && !self.audio
            && !self.mic
            && !self.cursor
            && !self.no_cursor
            && self.fps.is_none()
            && self.quality.is_none()
            && self.codec.is_none()
            && self.duration.is_none()
    }
}


fn which(binary: &str) -> bool {
    if binary.contains('/') {
        return Path::new(binary).exists();
    }
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(binary).is_file()))
}

/// Which notifications to show.
struct Notices {
    saved: bool,
    info: bool,
}

/// Ok(false) when nothing happened that deserves a success exit: the picker
/// was cancelled, or there was nothing to stop.
pub fn run(command: Command, args: &Args, cfg: &Config) -> Result<bool> {
    let paths = Paths::runtime();
    if command == Command::Status {
        println!("{}", status_json(status_state(&paths).as_ref(), now()));
        return Ok(true);
    }
    let rec = &cfg.record;
    if !which(&rec.binary) {
        bail!(
            "Recording needs gpu-screen-recorder ({:?} was not found in PATH)",
            rec.binary
        );
    }
    let engine = gsr::Gsr::new(&rec.binary, &paths.socket, &paths.log);
    let notices = Notices {
        saved: !args.no_notify && (args.notify || cfg.notify.on_save),
        info: !args.no_notify,
    };

    let _lock = lock(&paths)?;
    match (command, read_live_or_adopt(&paths)) {
        (Command::ReplaySave, Some(state)) => {
            let name_format = args.name_format.as_deref().unwrap_or(&rec.name_format);
            replay_save(&engine, &state, args.seconds, name_format, &notices).map(|()| true)
        }
        (Command::ReplaySave, None) => {
            eprintln!("noshot: the replay buffer is not running (start it with `noshot replay`)");
            if notices.info {
                output::notify("Replay", "The replay buffer is not running", None);
            }
            Ok(false)
        }
        // replay and record share the one recorder: say so rather than stop the other kind
        (Command::Toggle, Some(state)) if state.mode == "replay" => bail!(
            "the replay buffer is running; stop it with `noshot replay` first, a recording can't run beside it"
        ),
        (Command::Replay, Some(state)) if state.mode != "replay" => {
            bail!("a recording is in progress; stop it first, the replay buffer can't run beside it")
        }
        (Command::Pause, Some(state)) => pause(&paths, &engine, &state, &notices).map(|()| true),
        (Command::Menu, Some(state)) => {
            live_strip(&paths, &engine, &state, cfg, &notices).map(|()| true)
        }
        (_, Some(state)) => stop(&paths, &engine, &state, &notices).map(|()| true),
        (Command::Replay, None) => {
            start_replay(&paths, &engine, args, cfg, &notices, hyprland::focused_monitor)
        }
        (Command::Stop | Command::Pause, None) => {
            eprintln!("noshot: nothing is being recorded");
            if notices.info {
                output::notify("Recording", "Nothing is being recorded", None);
            }
            Ok(false)
        }
        _ => {
            let show_menu =
                rec.menu && matches!(command, Command::Toggle | Command::Menu) && args.is_plain();
            let menu = |rec: &Record| -> Result<Option<menu::Choices>> {
                if show_menu {
                    menu_wl::run(&cfg.style, rec)
                } else {
                    Ok(Some(menu::Choices::from_config(rec)))
                }
            };
            let pick = || pick_region(cfg);
            start(&paths, &engine, args, rec, &menu, &pick, &notices)
        }
    }
}

/// What the replay buffer captures: `--output`, `--focused` or `--pick` for one
/// run, else `[record] replay_target`.
fn replay_target(
    args: &Args,
    rec: &Record,
    focused: impl FnOnce() -> Result<String>,
) -> Result<Target> {
    let portal = Target::Portal {
        restore: rec.portal_restore,
    };
    Ok(if let Some(name) = &args.output {
        Target::Monitor(name.clone())
    } else if args.focused {
        Target::Monitor(focused()?)
    } else if args.pick {
        portal
    } else {
        match rec.replay_target.trim() {
            "focused" => Target::Monitor(focused()?),
            "pick" => portal,
            name => Target::Monitor(name.to_string()),
        }
    })
}

/// The buffer length: `--seconds`, else `[record] replay_seconds`.
fn replay_seconds(args: &Args, rec: &Record) -> Result<u32> {
    let secs = args.seconds.unwrap_or(rec.replay_seconds);
    anyhow::ensure!(
        (2..=86400).contains(&secs),
        "--seconds for the replay buffer must be between 2 and 86400, not {secs}"
    );
    Ok(secs)
}

fn pick_target(
    args: &Args,
    rec: &Record,
    focused: impl FnOnce() -> Result<String>,
) -> Result<Target> {
    let portal = Target::Portal {
        restore: rec.portal_restore,
    };
    Ok(if let Some(name) = &args.output {
        Target::Monitor(name.clone())
    } else if args.focused {
        Target::Monitor(focused()?)
    } else if args.pick {
        portal
    } else {
        match rec.target {
            RecordTarget::Pick => portal,
            RecordTarget::Focused => Target::Monitor(focused()?),
        }
    })
}

/// The target of a `--region` recording; `None` when the overlay was cancelled.
/// `monitors` are the monitors' logical rectangles (asked only for a region
/// typed on the command line); `pick` shows the overlay and returns the
/// selection with the monitors it was made on.
fn region_target(
    arg: &RegionArg,
    monitors: impl FnOnce() -> Result<Vec<Rect>>,
    pick: impl FnOnce() -> Result<Option<(Rect, Vec<Rect>)>>,
) -> Result<Option<Target>> {
    Ok(match arg {
        RegionArg::Fixed(r) => Some(Target::Region(region::fixed(*r, &monitors()?)?)),
        RegionArg::Pick => match pick()? {
            Some((sel, monitors)) => Some(Target::Region(region::picked(sel, &monitors)?)),
            None => None,
        },
    })
}

/// The overlay's recording variant: freeze every monitor, let the user select
/// and press Record. Everything of it (surfaces, connection) is gone when this
/// returns, so it can't end up in the recording. Takes the screenshot lock
/// for as long as the overlay is up, like `region` does.
fn pick_region(cfg: &Config) -> Result<Option<(Rect, Vec<Rect>)>> {
    let Some(_screen) = crate::single_instance()? else {
        bail!("another capture is already in progress");
    };
    let mut session = crate::wayland::Session::connect()?;
    session.capture(None, cfg.capture.cursor)?;
    // right after the freeze, so the rectangles match the frozen frames
    let windows = if cfg.region.windows {
        hyprland::windows().unwrap_or_else(|e| {
            eprintln!("noshot: no window snapping: {e:#}");
            Vec::new()
        })
    } else {
        Vec::new()
    };
    let monitors: Vec<Rect> = session.shots().iter().map(|s| s.logical).collect();
    let picked = session.select(windows, false, None, &cfg.style, crate::ui::Mode::Record)?;
    Ok(picked.map(|(area, _, _)| (area, monitors)))
}

/// The config with the command line applied on top.
fn build_spec(args: &Args, rec: &Record, target: Target, output: PathBuf) -> Result<Spec> {
    let fps = args.fps.unwrap_or(rec.fps);
    config::check_fps(fps)?;
    let quality = args.quality.clone().unwrap_or_else(|| rec.quality.clone());
    config::one_of("--quality", &quality, config::QUALITIES)?;
    let codec = args.codec.clone().unwrap_or_else(|| rec.codec.clone());
    config::one_of("--codec", &codec, config::CODECS)?;
    let mut audio = Vec::new();
    if args.audio || rec.audio {
        audio.push(rec.audio_device.clone());
    }
    if args.mic || rec.mic {
        audio.push(rec.mic_device.clone());
    }
    Ok(Spec {
        target,
        fps,
        quality,
        codec,
        audio_codec: rec.audio_codec.clone(),
        audio,
        cursor: args.cursor || (rec.cursor && !args.no_cursor),
        output,
        replay: None,
    })
}

/// What the options menu is asked: the config's values in, the choices (or
/// `None` for a cancel) out.
type MenuFn<'a> = &'a dyn Fn(&Record) -> Result<Option<menu::Choices>>;

fn start(
    paths: &Paths,
    engine: &dyn Engine,
    args: &Args,
    rec: &Record,
    menu: MenuFn,
    pick_region: &dyn Fn() -> Result<Option<(Rect, Vec<Rect>)>>,
    notices: &Notices,
) -> Result<bool> {
    let target = match &args.region {
        // the overlay (if any) is gone once this returns, before gsr starts
        Some(arg) => match region_target(arg, hyprland::monitors, pick_region)? {
            Some(t) => t,
            None => return Ok(false),
        },
        None => pick_target(args, rec, hyprland::focused_monitor)?,
    };
    engine.check_target(&target)?;
    // the menu's choices go onto a copy of the config, then flags on top as
    // usual (a menu only opens when there are no flags to override)
    let Some(choices) = menu(rec)? else {
        return Ok(false);
    };
    let rec = &choices.apply(rec);
    let duration = args.duration.unwrap_or(rec.duration);
    anyhow::ensure!(
        duration <= 86400,
        "--duration must be at most 86400 seconds, not {duration}"
    );
    let dir = args.dir.clone().unwrap_or_else(|| config::expand(&rec.dir));
    let name_format = args.name_format.as_deref().unwrap_or(&rec.name_format);
    let file = output::unique_path(&dir, name_format, "mp4")?;
    let mut spec = build_spec(args, rec, target, file.clone())?;
    let route = route_audio(
        &mut spec,
        rec,
        args.mic || rec.mic,
        args.audio || rec.audio,
        notices,
    );

    // The state file is written once the recording has really begun, not
    // before: the widget treats a live pid as "recording", and while the
    // portal's picker is open nothing is being recorded yet.
    let signals = SignalGuard::new();
    let started = engine.start(&spec);
    if !matches!(started, Ok(Start::Running { .. })) {
        // cancelled or failed: nothing will record from our sources
        audio::teardown(route.live.then_some(&route));
    }
    match started? {
        Start::Cancelled => Ok(false),
        Start::Running { pid } => {
            let state = State {
                pid,
                comm: "gpu-screen-recorder".into(),
                backend: "gpu".into(),
                mode: "record".into(),
                file: file.to_string_lossy().into_owned(),
                start: now(),
                paused: false,
            };
            write_state(paths, &state)?;
            // the auto-stop counts recorded time and lives in the clock file
            let clock = clock::Clock {
                stop_after: (duration > 0).then_some(f64::from(duration)),
                audio: Some(route),
                ..Default::default()
            };
            clock::write(&paths.clock, &clock)?;
            drop(signals);
            if duration > 0 {
                spawn_timer(&state, duration, rec, notices);
            }
            Ok(true)
        }
    }
}

/// What the notification calls a target.
fn target_label(target: &Target) -> String {
    match target {
        Target::Monitor(name) => name.clone(),
        Target::Portal { .. } => "the screen you picked".into(),
        Target::Region(_) => "a region".into(),
    }
}

/// `replay`, nothing running: arm the buffer. The audio is the devices
/// directly (`--audio`, `--mic`, or the config's defaults), not noshot's
/// PipeWire routing: nothing can switch it live on a buffer that runs for
/// hours (it can't pause, so there is no strip), and a routing left loaded
/// that long would be one more thing to leak.
fn start_replay(
    paths: &Paths,
    engine: &dyn Engine,
    args: &Args,
    cfg: &Config,
    notices: &Notices,
    focused: impl FnOnce() -> Result<String>,
) -> Result<bool> {
    // replay-only overrides on top of the normal settings; flags apply in build_spec
    let rec = &cfg.record.for_replay();
    let seconds = replay_seconds(args, rec)?;
    let target = replay_target(args, rec, focused)?;
    engine.check_target(&target)?;
    let dir = args.dir.clone().unwrap_or_else(|| config::expand(&rec.dir));
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let buffer_dir = replay_buffer_dir(rec, &dir);
    std::fs::create_dir_all(&buffer_dir)
        .with_context(|| format!("creating {}", buffer_dir.display()))?;
    // nothing runs (the caller checked), so folders gsr left from a crash are dead weight
    replay::clear_leftovers(&buffer_dir);
    let label = target_label(&target);
    let mut spec = build_spec(args, rec, target, buffer_dir)?;
    spec.replay = Some(Replay {
        seconds,
        storage: rec.replay_storage.as_str(),
    });

    // as for a recording: a Ctrl+C must not kill us between spawn and state file
    let signals = SignalGuard::new();
    match engine.start(&spec)? {
        Start::Cancelled => Ok(false),
        Start::Running { pid } => {
            let state = State {
                pid,
                comm: "gpu-screen-recorder".into(),
                backend: "gpu".into(),
                mode: "replay".into(),
                file: dir.to_string_lossy().into_owned(),
                start: now(),
                paused: false,
            };
            write_state(paths, &state)?;
            drop(signals);
            if notices.info {
                output::notify(
                    "Replay buffer armed",
                    &format!("Keeping the last {} of {label}", human_secs(seconds)),
                    None,
                );
            }
            Ok(true)
        }
    }
}

/// Where gsr keeps the buffer and writes clips: `[record] replay_buffer_dir`
/// with disk storage, else (or when empty) the clip directory `dir`.
fn replay_buffer_dir(rec: &Record, dir: &Path) -> PathBuf {
    let custom = rec.replay_buffer_dir.trim();
    if rec.replay_storage == config::ReplayStorage::Disk && !custom.is_empty() {
        config::expand(custom)
    } else {
        dir.to_path_buf()
    }
}

/// `90` as "1m 30s", `30` as "30s".
fn human_secs(secs: u32) -> String {
    match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, 0) => format!("{m}m"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, 0, 0) => format!("{h}h"),
        (h, m, 0) => format!("{h}h {m}m"),
        (h, m, s) => format!("{h}h {m}m {s}s"),
    }
}

/// `replay-save`: write the buffer (or its last `seconds`) to a clip.
fn replay_save(
    engine: &dyn Engine,
    state: &State,
    seconds: Option<u32>,
    name_format: &str,
    notices: &Notices,
) -> Result<()> {
    if state.mode != "replay" {
        bail!("a recording is running, not the replay buffer; start it with `noshot replay`");
    }
    if let Some(n) = seconds {
        anyhow::ensure!(
            (1..=86400).contains(&n),
            "--seconds must be between 1 and 86400, not {n}"
        );
    }
    let saved = engine.save_replay(state, seconds)?;
    let summary = match seconds {
        Some(n) => format!("Replay saved · last {}", human_secs(n)),
        None => "Replay saved".to_string(),
    };
    match saved {
        Some(file) => {
            if std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0) == 0 {
                bail!("the recorder reported {} but it is empty or missing", file.display());
            }
            // gsr names it Replay_<time>.mp4, possibly in the buffer dir: file it
            // under name_format in the clip dir (state.file), never losing it
            let (file, warning) = replay::place_clip(&file, Path::new(&state.file), name_format);
            if let Some(why) = &warning {
                eprintln!("noshot: could not move the clip to {}: {why}", state.file);
            }
            if notices.saved {
                match warning {
                    None => output::notify_saved(&summary, &file),
                    Some(_) => output::notify_saved(
                        &format!("{summary} (could not be moved to {})", output::shorten(Path::new(&state.file))),
                        &file,
                    ),
                }
            }
        }
        // a buffer started by the old Lua script: signalled, no path told
        None => {
            if notices.info {
                output::notify(
                    &summary,
                    &format!("Clip written to {}", output::shorten(Path::new(&state.file))),
                    None,
                );
            }
        }
    }
    Ok(())
}

/// Route the audio through noshot's PipeWire sources (`audio.rs`) and point
/// the spec at them: always, even with both muted, so the recording has a
/// track and mic / desktop sound can be switched live. If that fails (no
/// pactl, an unroutable device name) the spec keeps recording the devices
/// directly and the strip's toggles are disabled; that is said once.
fn route_audio(
    spec: &mut Spec,
    rec: &Record,
    mic: bool,
    desktop: bool,
    notices: &Notices,
) -> clock::Audio {
    match audio::setup(&rec.mic_device, &rec.audio_device, mic, desktop) {
        Ok(route) => {
            spec.audio = vec![audio::gsr_source()];
            route
        }
        Err(e) => {
            eprintln!(
                "noshot: live audio control is unavailable, recording the devices directly: {e:#}"
            );
            if notices.info {
                output::notify(
                    "Recording",
                    "Live audio control is unavailable; the audio is recorded as chosen at start",
                    None,
                );
            }
            clock::Audio {
                live: false,
                mic,
                desktop,
                ..Default::default()
            }
        }
    }
}


/// Pause, or resume if paused.
fn pause(paths: &Paths, engine: &dyn Engine, state: &State, notices: &Notices) -> Result<()> {
    set_pause(paths, engine, state, !state.paused, notices.info)
}

/// Pause or resume: the engine, then the state file and the clock.
fn set_pause(
    paths: &Paths,
    engine: &dyn Engine,
    state: &State,
    paused: bool,
    notify: bool,
) -> Result<()> {
    if state.mode != "record" {
        bail!("the replay buffer can't be paused; only a recording can");
    }
    engine.set_paused(state, paused)?;
    write_state(
        paths,
        &State {
            paused,
            ..state.clone()
        },
    )?;
    let mut clock = clock::read(&paths.clock);
    if paused {
        clock.pause(now_f64())
    } else {
        clock.resume(now_f64())
    }
    clock::write(&paths.clock, &clock)?;
    if notify {
        output::notify("Recording", if paused { "Paused" } else { "Resumed" }, None);
    }
    Ok(())
}

// ---------------------------------------------------------------- live strip

/// `record-menu` during a recording: pause (unless it is paused already),
/// show the strip, then do what it asks. Mute switches are applied while it is
/// open; a new auto-stop limit is written to the clock file when it closes.
fn live_strip(
    paths: &Paths,
    engine: &dyn Engine,
    state: &State,
    cfg: &Config,
    notices: &Notices,
) -> Result<()> {
    if state.mode != "record" {
        bail!("the replay buffer has no strip (it can't pause or change audio); use `noshot replay-save`");
    }
    let was_paused = state.paused;
    if !was_paused {
        set_pause(paths, engine, state, true, false)?;
    }
    let resume = |why: &str| {
        if let Err(e) = set_pause(
            paths,
            engine,
            &State {
                paused: true,
                ..state.clone()
            },
            false,
            false,
        ) {
            eprintln!("noshot: could not resume after {why}: {e:#}");
        }
    };

    let clock = clock::read(&paths.clock);
    let audio = clock.audio.clone().unwrap_or_default();
    let input = strip::Input {
        recorded: clock.active_secs(state.start, now_f64()),
        stop_after: clock.stop_after,
        mic: audio.mic,
        desktop: audio.desktop,
        live: audio.live,
    };
    let shown = strip_wl::run(&cfg.style, input, &mut |strip, actions| {
        for strip::Action::Mute { which, muted } in actions {
            let result = audio::set_mute(&audio, which, muted).and_then(|()| {
                // what is muted is kept in the clock file, so the strip opens right next time
                let mut c = clock::read(&paths.clock);
                if let Some(a) = &mut c.audio {
                    match which {
                        audio::Which::Mic => a.mic = !muted,
                        audio::Which::Desktop => a.desktop = !muted,
                    }
                }
                clock::write(&paths.clock, &c)
            });
            if let Err(e) = result {
                eprintln!("noshot: switching the {which:?} audio failed: {e:#}");
                strip.force(which, muted);
            }
        }
    });
    let done = match shown {
        Ok(d) => d,
        Err(e) => {
            if !was_paused {
                resume("the strip failed");
            }
            return Err(e);
        }
    };

    // a new auto-stop limit; a timer is needed if there wasn't one running
    if done.stop_after != clock.stop_after {
        let mut c = clock::read(&paths.clock);
        c.stop_after = done.stop_after;
        clock::write(&paths.clock, &c)?;
        if let Some(secs) = done.stop_after
            && !timer_running(state.pid, state.start)
        {
            spawn_timer(state, secs as u32, &cfg.record, notices);
        }
    }
    match done.outcome {
        strip::Outcome::Resume => resume("closing the strip"),
        strip::Outcome::Restore if !was_paused => resume("closing the strip"),
        strip::Outcome::Restore | strip::Outcome::StayPaused => {}
        strip::Outcome::Stop => {
            return stop(
                paths,
                engine,
                &State {
                    paused: true,
                    ..state.clone()
                },
                notices,
            );
        }
    }
    Ok(())
}

fn stop(paths: &Paths, engine: &dyn Engine, state: &State, notices: &Notices) -> Result<()> {
    let result = engine.stop(state);
    // whatever happened, the recorder is no longer ours to track
    let clock = clock::read(&paths.clock);
    let _ = std::fs::remove_file(&paths.state);
    let _ = std::fs::remove_file(&paths.clock);
    if !pid_alive(state.pid, &state.comm) {
        let _ = std::fs::remove_file(&paths.socket);
        // the recorder has exited: drop its audio sources (and any an adopted
        // recorder or a crash left, which have no clock file to name them)
        audio::teardown(clock.audio.as_ref());
    }
    let saved = result?;
    if state.mode == "replay" {
        // the buffer's clips were saved when asked; stopping keeps nothing
        if notices.info {
            output::notify("Replay buffer stopped", "", None);
        }
        return Ok(());
    }
    let file = saved.unwrap_or_else(|| PathBuf::from(&state.file));
    if std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0) == 0 {
        bail!("the recorder produced no file; see {}", paths.log.display());
    }
    if notices.saved {
        let secs = clock.active_secs(state.start, now_f64()) as u64;
        output::notify_saved(
            &format!("Recording saved · {:02}:{:02}", secs / 60, secs % 60),
            &file,
        );
    }
    Ok(())
}
