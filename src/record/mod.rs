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
mod strip_wl;

use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::config::{self, Config, Record, RecordTarget};
use crate::image::Rect;
use crate::{hyprland, output};

pub use region::RegionArg;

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

// ---------------------------------------------------------------- paths

/// Everything lives under `$XDG_RUNTIME_DIR`.
pub struct Paths {
    pub state: PathBuf,
    pub socket: PathBuf,
    pub log: PathBuf,
    pub lock: PathBuf,
    /// noshot's own bookkeeping (`clock.rs`): paused time and auto-stop.
    pub clock: PathBuf,
}

impl Paths {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            state: dir.join("noshot-record.state"),
            socket: dir.join("noshot-record.sock"),
            log: dir.join("noshot-record.log"),
            lock: dir.join("noshot-record.lock"),
            clock: dir.join("noshot-record.json"),
        }
    }

    pub fn runtime() -> Self {
        Self::in_dir(
            &std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir),
        )
    }
}

// ---------------------------------------------------------------- state

/// The state file: `key=value` lines, the format the old Lua script wrote and
/// the Noctalia widget reads. A live `pid` means "recording".
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub pid: u32,
    pub comm: String,
    pub backend: String,
    /// `record` or `replay`.
    pub mode: String,
    /// The recording's file; for a replay buffer, the directory of its clips.
    pub file: String,
    /// Epoch seconds.
    pub start: u64,
    pub paused: bool,
}

impl State {
    pub fn render(&self) -> String {
        format!(
            "pid={}\ncomm={}\nbackend={}\nmode={}\nfile={}\nstart={}\npaused={}\n",
            self.pid, self.comm, self.backend, self.mode, self.file, self.start, self.paused as u8
        )
    }

    pub fn parse(text: &str) -> Option<State> {
        let get = |key: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                .map(str::to_string)
        };
        Some(State {
            pid: get("pid")?.parse().ok()?,
            comm: get("comm")?,
            backend: get("backend").unwrap_or_default(),
            mode: get("mode").unwrap_or_else(|| "record".into()),
            file: get("file").unwrap_or_default(),
            start: get("start").and_then(|s| s.parse().ok()).unwrap_or(0),
            paused: get("paused").is_some_and(|p| p == "1"),
        })
    }

    pub fn elapsed(&self, now: u64) -> String {
        let secs = now.saturating_sub(self.start);
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

/// Write atomically, so the widget never reads half a file.
pub fn write_state(paths: &Paths, state: &State) -> Result<()> {
    let tmp = paths.state.with_extension("state.tmp");
    std::fs::write(&tmp, state.render()).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &paths.state).context("replacing the state file")
}

/// Whether `pid` is still the recorder: a pid the kernel has handed to
/// something else must not count (or get signalled). `comm` is cut to 15
/// characters by the kernel, hence the prefix comparison.
pub fn pid_alive(pid: u32, comm: &str) -> bool {
    let Ok(actual) = std::fs::read_to_string(format!("/proc/{pid}/comm")) else {
        return false;
    };
    let actual = actual.trim();
    !actual.is_empty() && comm.chars().take(15).collect::<String>() == actual
}

/// The recording in flight, if any. A state file whose recorder is gone is
/// stale: it and the socket are removed, and that counts as nothing.
pub fn read_live(paths: &Paths) -> Option<State> {
    let text = std::fs::read_to_string(&paths.state).ok()?;
    match State::parse(&text).filter(|s| pid_alive(s.pid, &s.comm)) {
        Some(s) => Some(s),
        None => {
            let _ = std::fs::remove_file(&paths.state);
            let _ = std::fs::remove_file(&paths.socket);
            // the recorder is gone: so are the audio modules it recorded from
            if let Some(a) = clock::read(&paths.clock).audio {
                audio::teardown(Some(&a));
            }
            let _ = std::fs::remove_file(&paths.clock);
            None
        }
    }
}

/// `read_live`, and failing that a recorder bound to our socket that has no
/// state file (its client died first): its state is rebuilt and written, so
/// from here on it is tracked like any other. Call it with the lock held, or
/// when nobody could be starting (see `adopt_if_idle`): a recorder that is
/// still waiting for the portal's picker looks the same.
pub fn read_live_or_adopt(paths: &Paths) -> Option<State> {
    let state = adopt::choose(read_live(paths), || adopt::find_orphan(paths))?;
    if !paths.state.exists() {
        eprintln!(
            "noshot: adopting the untracked recorder (pid {})",
            state.pid
        );
        let _ = write_state(paths, &state);
    }
    Some(state)
}

/// For `status`: adopt only if no other command holds the lock, since a
/// command that is starting a recorder has not written its state yet.
fn status_state(paths: &Paths) -> Option<State> {
    let lock = File::create(&paths.lock).ok()?;
    if lock.try_lock().is_ok() {
        read_live_or_adopt(paths)
    } else {
        read_live(paths)
    }
}

/// Catches SIGINT, SIGTERM and SIGHUP while a recorder is starting, so a
/// Ctrl+C or a closing terminal can't kill the client between spawning gsr
/// and writing the state file. (A handler, not SIG_IGN: ignoring would be
/// inherited by gsr, and it stops on SIGINT.) The old handlers come back on drop.
struct SignalGuard(Vec<(i32, libc::sigaction)>);

extern "C" fn ignore_signal(_: i32) {}

impl SignalGuard {
    fn new() -> Self {
        let mut saved = Vec::new();
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: zeroed sigaction is valid; the handler does nothing
            unsafe {
                let mut new: libc::sigaction = std::mem::zeroed();
                new.sa_sigaction = ignore_signal as extern "C" fn(i32) as usize;
                libc::sigemptyset(&mut new.sa_mask);
                let mut old: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(sig, &new, &mut old) == 0 {
                    saved.push((sig, old));
                }
            }
        }
        Self(saved)
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        for (sig, old) in &self.0 {
            // SAFETY: restores what sigaction returned
            unsafe { libc::sigaction(*sig, old, std::ptr::null_mut()) };
        }
    }
}

#[derive(Serialize)]
struct Status {
    recording: bool,
    mode: String,
    paused: bool,
    elapsed: String,
    file: String,
    text: String,
}

/// The JSON `noshot status` prints, for the bar.
pub fn status_json(state: Option<&State>, now: u64) -> String {
    let status = match state {
        None => Status {
            recording: false,
            mode: "idle".into(),
            paused: false,
            elapsed: String::new(),
            file: String::new(),
            text: String::new(),
        },
        Some(s) => {
            let elapsed = s.elapsed(now);
            let text = match (s.mode.as_str(), s.paused) {
                ("replay", _) => "REPLAY".to_string(),
                (_, true) => format!("PAUSED {elapsed}"),
                _ => format!("REC {elapsed}"),
            };
            Status {
                recording: true,
                mode: s.mode.clone(),
                paused: s.paused,
                elapsed,
                file: s.file.clone(),
                text,
            }
        }
    };
    serde_json::to_string(&status).expect("plain struct")
}

/// Epoch seconds with the fraction.
fn now_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------- commands

/// Held while starting or stopping, so two quick toggles can't race. It is
/// not the screenshot lock: a screenshot during a recording must work.
fn lock(paths: &Paths) -> Result<File> {
    let file = File::create(&paths.lock).context("creating the lock file")?;
    for _ in 0..20 {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e).context("locking"),
        }
    }
    bail!("another record command is still busy (is the screen picker open?)")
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

// ---------------------------------------------------------------- auto-stop

/// The hidden subcommand that stops a recording after `--duration`.
pub const TIMER: &str = "__record-timer";

/// Whether `state` still names the recording the timer was started for: the
/// same recorder and the same start. A recording stopped by hand, or stopped
/// and begun again, is somebody else's to stop.
fn same_recording(state: Option<&State>, pid: u32, start: u64) -> bool {
    state.is_some_and(|s| s.pid == pid && s.start == start && s.mode == "record")
}

/// Start the timer helper, detached like the notification helper. The state
/// file keeps its format; pid and start travel as arguments, the limit is
/// read from the clock file (`stop_after`) as the helper polls.
fn spawn_timer(state: &State, secs: u32, rec: &Record, notices: &Notices) {
    let spawned = std::env::current_exe().and_then(|exe| {
        Process::new(exe)
            .arg(TIMER)
            .arg(state.pid.to_string())
            .arg(state.start.to_string())
            .arg(notices.saved.to_string())
            .arg(notices.info.to_string())
            .arg(&rec.binary)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .current_dir("/")
            .process_group(0)
            .spawn()
    });
    if let Err(e) = spawned {
        eprintln!("noshot: the auto-stop timer failed to start: {e}");
        if notices.info {
            output::notify(
                "Recording",
                &format!("Auto-stop after {secs}s is not active: {e}"),
                None,
            );
        }
    }
}

/// How often the timer looks at the clock file.
const TIMER_POLL: Duration = Duration::from_millis(500);

/// Body of the helper: `pid start saved info binary`. Polls the recorded time
/// (paused time doesn't count) and stops that recording once it reaches
/// `stop_after` in the clock file. Ends quietly when the recording is gone,
/// replaced, or `stop_after` was cleared.
pub fn run_timer(args: &[String]) -> Result<()> {
    let [pid, start, saved, info, binary] = args else {
        bail!("{TIMER}: expected pid start saved info binary")
    };
    let (pid, start): (u32, u64) = (pid.parse()?, start.parse()?);
    let notices = Notices {
        saved: saved == "true",
        info: info == "true",
    };
    let paths = Paths::runtime();
    let engine = gsr::Gsr::new(binary, &paths.socket, &paths.log);
    let decide = |paths: &Paths| {
        clock::timer_decision(
            read_live(paths).as_ref(),
            &clock::read(&paths.clock),
            pid,
            start,
            now_f64(),
        )
    };
    loop {
        match decide(&paths) {
            clock::Timer::GiveUp => return Ok(()),
            clock::Timer::Wait => std::thread::sleep(TIMER_POLL),
            clock::Timer::Stop => {
                let result = (|| {
                    let _lock = lock(&paths)?;
                    // a pause or a new limit may have come in while waiting for the lock
                    match (decide(&paths), read_live(&paths)) {
                        (clock::Timer::Stop, Some(state)) => {
                            stop(&paths, &engine, &state, &notices).map(|()| true)
                        }
                        (clock::Timer::Wait, _) => Ok(false),
                        _ => Ok(true),
                    }
                })();
                match result {
                    Ok(false) => std::thread::sleep(TIMER_POLL),
                    Ok(true) => return Ok(()),
                    Err(e) => {
                        if notices.info {
                            output::notify_error_as("Recording failed", &format!("{e:#}"));
                        }
                        return Err(e);
                    }
                }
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

/// Whether `args` (a process's command line) is the auto-stop timer for the
/// recording `pid`/`start`.
fn is_timer_for(args: &[String], pid: u32, start: u64) -> bool {
    args.get(1).is_some_and(|a| a == TIMER)
        && args.get(2) == Some(&pid.to_string())
        && args.get(3) == Some(&start.to_string())
}

fn timer_running(pid: u32, start: u64) -> bool {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return false;
    };
    dir.flatten().any(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            && std::fs::read(e.path().join("cmdline"))
                .is_ok_and(|raw| is_timer_for(&adopt::split_cmdline(&raw), pid, start))
    })
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State {
            pid: 4242,
            comm: "gpu-screen-recorder".into(),
            backend: "gpu".into(),
            mode: "record".into(),
            file: "/v/a b.mp4".into(),
            start: 1000,
            paused: false,
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("noshot-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn state_round_trip_and_format() {
        let s = state();
        let text = s.render();
        assert_eq!(
            text,
            "pid=4242\ncomm=gpu-screen-recorder\nbackend=gpu\nmode=record\nfile=/v/a b.mp4\nstart=1000\npaused=0\n"
        );
        assert_eq!(State::parse(&text), Some(s.clone()));
        let paused = State { paused: true, ..s };
        assert_eq!(State::parse(&paused.render()), Some(paused));
        assert_eq!(State::parse("nonsense"), None);
    }

    #[test]
    fn state_file_is_written_atomically() {
        let dir = tmp("state");
        let paths = Paths::in_dir(&dir);
        write_state(&paths, &state()).unwrap();
        assert_eq!(
            State::parse(&std::fs::read_to_string(&paths.state).unwrap()),
            Some(state())
        );
        assert!(!dir.join("noshot-record.state.tmp").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_state_is_cleaned_up() {
        let dir = tmp("stale");
        let paths = Paths::in_dir(&dir);
        // pid_max is at most 2^22, so this one can't exist
        write_state(
            &paths,
            &State {
                pid: u32::MAX - 1,
                ..state()
            },
        )
        .unwrap();
        std::fs::write(&paths.socket, "").unwrap();
        assert_eq!(read_live(&paths), None);
        assert!(!paths.state.exists() && !paths.socket.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reused_pid_with_another_program_is_stale() {
        // our own pid is alive but it is not the recorder
        let dir = tmp("reused");
        let paths = Paths::in_dir(&dir);
        write_state(
            &paths,
            &State {
                pid: std::process::id(),
                ..state()
            },
        )
        .unwrap();
        assert_eq!(read_live(&paths), None);
        assert!(!paths.state.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn live_state_is_kept() {
        let dir = tmp("live");
        let paths = Paths::in_dir(&dir);
        let comm = std::fs::read_to_string("/proc/self/comm")
            .unwrap()
            .trim()
            .to_string();
        let s = State {
            pid: std::process::id(),
            comm,
            ..state()
        };
        write_state(&paths, &s).unwrap();
        assert_eq!(read_live(&paths), Some(s));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn comm_is_matched_by_prefix() {
        // the kernel cuts comm at 15 characters
        assert!(pid_alive(
            std::process::id(),
            std::fs::read_to_string("/proc/self/comm").unwrap().trim()
        ));
        assert!(!pid_alive(u32::MAX - 1, "x"));
    }

    #[test]
    fn status_json_matches_the_lua_output() {
        assert_eq!(
            status_json(None, 5),
            r#"{"recording":false,"mode":"idle","paused":false,"elapsed":"","file":"","text":""}"#
        );
        assert_eq!(
            status_json(Some(&state()), 1000 + 75),
            r#"{"recording":true,"mode":"record","paused":false,"elapsed":"01:15","file":"/v/a b.mp4","text":"REC 01:15"}"#
        );
        let paused = State {
            paused: true,
            ..state()
        };
        let j: serde_json::Value = serde_json::from_str(&status_json(Some(&paused), 1003)).unwrap();
        assert_eq!(j["paused"], true);
        assert_eq!(j["text"], "PAUSED 00:03");
        // minutes keep counting past an hour, like the Lua script
        assert_eq!(state().elapsed(1000 + 3600 + 5), "60:05");
    }

    #[test]
    fn replay_spec_flags_beat_overrides_beat_normal() {
        let rec = Record {
            fps: 60,
            replay_fps: Some(20),
            replay_quality: Some("medium".into()),
            replay_audio: Some(true),
            replay_cursor: Some(false),
            ..Record::default()
        };
        let t = Target::Monitor("DP-1".into());
        let s = build_spec(&Args::default(), &rec.for_replay(), t.clone(), "/b".into()).unwrap();
        assert_eq!((s.fps, s.quality.as_str(), s.cursor), (20, "medium", false));
        assert_eq!(s.audio, vec!["default_output"]);
        let args = Args {
            fps: Some(10),
            quality: Some("ultra".into()),
            ..Args::default()
        };
        let s = build_spec(&args, &rec.for_replay(), t.clone(), "/b".into()).unwrap();
        assert_eq!((s.fps, s.quality.as_str()), (10, "ultra"));
        // a normal recording ignores the overrides
        let s = build_spec(&Args::default(), &rec, t, "/b".into()).unwrap();
        assert_eq!((s.fps, s.quality.as_str(), s.cursor), (60, "very_high", true));
    }

    #[test]
    fn spec_from_config_and_flags() {
        let rec = Record::default();
        let t = Target::Monitor("DP-1".into());
        let s = build_spec(&Args::default(), &rec, t.clone(), "/v/a.mp4".into()).unwrap();
        assert_eq!(
            (s.fps, s.quality.as_str(), s.codec.as_str(), s.cursor),
            (60, "very_high", "h264", true)
        );
        assert!(s.audio.is_empty());

        let args = Args {
            audio: true,
            mic: true,
            no_cursor: true,
            fps: Some(30),
            codec: Some("hevc".into()),
            quality: Some("high".into()),
            ..Args::default()
        };
        let s = build_spec(&args, &rec, t.clone(), "/v/a.mp4".into()).unwrap();
        assert_eq!(s.audio, vec!["default_output", "default_input"]);
        assert_eq!(
            (s.fps, s.quality.as_str(), s.codec.as_str(), s.cursor),
            (30, "high", "hevc", false)
        );

        // --cursor turns it back on when the config has it off
        let off = Record {
            cursor: false,
            ..Record::default()
        };
        assert!(
            build_spec(
                &Args {
                    cursor: true,
                    ..Args::default()
                },
                &off,
                t.clone(),
                "/x".into()
            )
            .unwrap()
            .cursor
        );
        assert!(
            !build_spec(&Args::default(), &off, t.clone(), "/x".into())
                .unwrap()
                .cursor
        );

        // configured device names are used
        let rec = Record {
            audio: true,
            audio_device: "device:foo".into(),
            ..Record::default()
        };
        assert_eq!(
            build_spec(&Args::default(), &rec, t.clone(), "/x".into())
                .unwrap()
                .audio,
            vec!["device:foo"]
        );

        assert!(
            build_spec(
                &Args {
                    codec: Some("gif".into()),
                    ..Args::default()
                },
                &Record::default(),
                t.clone(),
                "/x".into()
            )
            .is_err()
        );
        assert!(
            build_spec(
                &Args {
                    fps: Some(0),
                    ..Args::default()
                },
                &Record::default(),
                t,
                "/x".into()
            )
            .is_err()
        );
    }

    fn mons() -> Vec<Rect> {
        vec![
            Rect::new(0, 0, 2560, 1440),
            Rect::new(2560, 180, 1920, 1080),
        ]
    }

    #[test]
    fn region_flag_skips_the_menu_and_picks_no_overlay_for_geometry() {
        for region in [RegionArg::Pick, RegionArg::Fixed(Rect::new(0, 0, 2, 2))] {
            assert!(
                !Args {
                    region: Some(region),
                    ..Args::default()
                }
                .is_plain()
            );
        }
    }

    #[test]
    fn region_geometry_is_checked_and_needs_no_overlay() {
        let never = || -> Result<Option<(Rect, Vec<Rect>)>> { panic!("no overlay for geometry") };
        let t = region_target(
            &RegionArg::Fixed(Rect::new(100, 100, 641, 361)),
            || Ok(mons()),
            never,
        )
        .unwrap();
        assert_eq!(t, Some(Target::Region(Rect::new(100, 100, 640, 360))));
        let err = region_target(
            &RegionArg::Fixed(Rect::new(2400, 500, 400, 300)),
            || Ok(mons()),
            never,
        )
        .unwrap_err();
        assert!(err.to_string().contains("single monitor"), "{err}");
    }

    #[test]
    fn region_overlay_result_is_cut_to_a_monitor_and_cancel_is_none() {
        let never = || -> Result<Vec<Rect>> { panic!("the overlay knows the monitors") };
        let t = region_target(&RegionArg::Pick, never, || {
            Ok(Some((Rect::new(2400, 500, 400, 300), mons())))
        })
        .unwrap();
        assert_eq!(t, Some(Target::Region(Rect::new(2560, 500, 240, 300))));
        let cancelled = region_target(&RegionArg::Pick, never, || Ok(None)).unwrap();
        assert_eq!(cancelled, None);
        assert!(region_target(&RegionArg::Pick, never, || Err(anyhow::anyhow!("boom"))).is_err());
    }

    #[test]
    fn menu_only_for_plain_record() {
        assert!(Args::default().is_plain());
        // paths and notification flags pick no recording option
        let plain = Args {
            dir: Some("/x".into()),
            name_format: Some("%Y".into()),
            no_notify: true,
            notify: true,
            ..Args::default()
        };
        assert!(plain.is_plain());
        let flagged = [
            Args {
                output: Some("DP-1".into()),
                ..Args::default()
            },
            Args {
                pick: true,
                ..Args::default()
            },
            Args {
                focused: true,
                ..Args::default()
            },
            Args {
                audio: true,
                ..Args::default()
            },
            Args {
                mic: true,
                ..Args::default()
            },
            Args {
                cursor: true,
                ..Args::default()
            },
            Args {
                no_cursor: true,
                ..Args::default()
            },
            Args {
                fps: Some(30),
                ..Args::default()
            },
            Args {
                quality: Some("high".into()),
                ..Args::default()
            },
            Args {
                codec: Some("hevc".into()),
                ..Args::default()
            },
            Args {
                duration: Some(0),
                ..Args::default()
            },
        ];
        for a in flagged {
            assert!(!a.is_plain());
        }
    }

    #[test]
    fn timer_only_stops_the_same_recording() {
        let s = state();
        assert!(same_recording(Some(&s), 4242, 1000));
        // gone, or stopped by hand
        assert!(!same_recording(None, 4242, 1000));
        // stopped and started again: new pid, or a new start with a reused pid
        assert!(!same_recording(
            Some(&State {
                pid: 4243,
                ..s.clone()
            }),
            4242,
            1000
        ));
        assert!(!same_recording(
            Some(&State {
                start: 1005,
                ..s.clone()
            }),
            4242,
            1000
        ));
        // a replay buffer is not a recording
        assert!(!same_recording(
            Some(&State {
                mode: "replay".into(),
                ..s
            }),
            4242,
            1000
        ));
    }

    #[test]
    fn timer_processes_are_recognised() {
        let a = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert!(is_timer_for(
            &a("/bin/noshot __record-timer 4242 1000 true true gpu-screen-recorder"),
            4242,
            1000
        ));
        assert!(!is_timer_for(
            &a("/bin/noshot __record-timer 4242 1000 true true x"),
            4243,
            1000
        ));
        assert!(!is_timer_for(
            &a("/bin/noshot __record-timer 4242 1000 true true x"),
            4242,
            1001
        ));
        assert!(!is_timer_for(
            &a("/bin/noshot record 4242 1000"),
            4242,
            1000
        ));
        assert!(!is_timer_for(&a("noshot"), 4242, 1000));
    }

    /// An engine that only remembers what it was asked.
    struct Fake(std::cell::RefCell<Vec<bool>>, bool);

    impl Engine for Fake {
        fn check_target(&self, _: &Target) -> Result<()> {
            Ok(())
        }
        fn start(&self, _: &Spec) -> Result<Start> {
            Ok(Start::Cancelled)
        }
        fn stop(&self, _: &State) -> Result<Option<PathBuf>> {
            Ok(None)
        }
        fn save_replay(&self, _: &State, _: Option<u32>) -> Result<Option<PathBuf>> {
            Ok(None)
        }
        fn set_paused(&self, _: &State, paused: bool) -> Result<()> {
            self.0.borrow_mut().push(paused);
            if self.1 { bail!("refused") } else { Ok(()) }
        }
    }

    /// An engine that records the specs it is started with and "starts" as this very process.
    struct Spy(std::cell::RefCell<Vec<Spec>>, std::cell::RefCell<Vec<Option<u32>>>);

    impl Engine for Spy {
        fn check_target(&self, _: &Target) -> Result<()> {
            Ok(())
        }
        fn start(&self, spec: &Spec) -> Result<Start> {
            self.0.borrow_mut().push(spec.clone());
            Ok(Start::Running {
                pid: std::process::id(),
            })
        }
        fn stop(&self, _: &State) -> Result<Option<PathBuf>> {
            Ok(None)
        }
        fn save_replay(&self, _: &State, seconds: Option<u32>) -> Result<Option<PathBuf>> {
            self.1.borrow_mut().push(seconds);
            Ok(None)
        }
        fn set_paused(&self, _: &State, _: bool) -> Result<()> {
            Ok(())
        }
    }

    const QUIET: Notices = Notices {
        saved: false,
        info: false,
    };

    fn replay_state() -> State {
        State {
            mode: "replay".into(),
            file: "/v".into(),
            ..state()
        }
    }

    #[test]
    fn replay_target_choice() {
        let rec = Record::default();
        let focused = || Ok("DP-2".to_string());
        let t = |args: &Args, rec: &Record| replay_target(args, rec, focused).unwrap();
        // the default is the focused monitor, never the picker
        assert_eq!(t(&Args::default(), &rec), Target::Monitor("DP-2".into()));
        let named = Record {
            replay_target: "HDMI-A-1".into(),
            ..Record::default()
        };
        assert_eq!(t(&Args::default(), &named), Target::Monitor("HDMI-A-1".into()));
        let pick = Record {
            replay_target: "pick".into(),
            portal_restore: true,
            ..Record::default()
        };
        assert_eq!(
            t(&Args::default(), &pick),
            Target::Portal { restore: true }
        );
        // flags win for one run
        let out = Args {
            output: Some("DP-1".into()),
            ..Args::default()
        };
        assert_eq!(t(&out, &pick), Target::Monitor("DP-1".into()));
        let f = Args {
            focused: true,
            ..Args::default()
        };
        assert_eq!(t(&f, &named), Target::Monitor("DP-2".into()));
        let p = Args {
            pick: true,
            ..Args::default()
        };
        assert_eq!(t(&p, &rec), Target::Portal { restore: false });
    }

    #[test]
    fn replay_length_is_validated() {
        let rec = Record::default();
        let secs = |n: Option<u32>| {
            replay_seconds(
                &Args {
                    seconds: n,
                    ..Args::default()
                },
                &rec,
            )
        };
        assert_eq!(secs(None).unwrap(), 30);
        assert_eq!(secs(Some(120)).unwrap(), 120);
        assert!(secs(Some(1)).is_err());
        assert!(secs(Some(0)).is_err());
        assert!(secs(Some(86401)).is_err());
    }

    #[test]
    fn human_seconds() {
        assert_eq!(human_secs(30), "30s");
        assert_eq!(human_secs(60), "1m");
        assert_eq!(human_secs(90), "1m 30s");
        assert_eq!(human_secs(3600), "1h");
        assert_eq!(human_secs(3660), "1h 1m");
        assert_eq!(human_secs(3661), "1h 1m 1s");
    }

    #[test]
    fn start_replay_writes_a_replay_state_and_no_clock() {
        let dir = tmp("replay-start");
        let paths = Paths::in_dir(&dir);
        let clips = dir.join("clips");
        let mut cfg = Config::default();
        cfg.record.replay_storage = config::ReplayStorage::Disk;
        cfg.record.audio = true;
        let spy = Spy(Default::default(), Default::default());
        let args = Args {
            seconds: Some(12),
            dir: Some(clips.clone()),
            ..Args::default()
        };
        let ok = start_replay(&paths, &spy, &args, &cfg, &QUIET, || Ok("DP-2".into())).unwrap();
        assert!(ok);
        let specs = spy.0.borrow();
        let spec = &specs[0];
        assert_eq!(spec.target, Target::Monitor("DP-2".into()));
        assert_eq!(spec.output, clips);
        assert_eq!(
            spec.replay,
            Some(Replay {
                seconds: 12,
                storage: "disk"
            })
        );
        // devices directly, not noshot's routed source
        assert_eq!(spec.audio, vec!["default_output"]);
        assert!(clips.is_dir());
        let s = State::parse(&std::fs::read_to_string(&paths.state).unwrap()).unwrap();
        assert_eq!((s.mode.as_str(), s.file.as_str()), ("replay", clips.to_str().unwrap()));
        assert_eq!((s.backend.as_str(), s.paused), ("gpu", false));
        assert!(!paths.clock.exists());
        // a replay is not something a recording timer may stop
        assert!(!same_recording(Some(&s), s.pid, s.start));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn start_replay_rejects_a_bad_length_before_starting_anything() {
        let dir = tmp("replay-bad");
        let paths = Paths::in_dir(&dir);
        let spy = Spy(Default::default(), Default::default());
        let args = Args {
            seconds: Some(1),
            dir: Some(dir.join("c")),
            ..Args::default()
        };
        assert!(start_replay(&paths, &spy, &args, &Config::default(), &QUIET, || Ok("x".into())).is_err());
        assert!(spy.0.borrow().is_empty() && !paths.state.exists() && !dir.join("c").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn replay_buffer_dir_only_applies_to_disk_storage() {
        let clips = Path::new("/v/clips");
        let mut rec = Record::default();
        assert_eq!(replay_buffer_dir(&rec, clips), clips);
        rec.replay_buffer_dir = "/b/buf".into();
        // ram: ignored
        assert_eq!(replay_buffer_dir(&rec, clips), clips);
        rec.replay_storage = config::ReplayStorage::Disk;
        assert_eq!(replay_buffer_dir(&rec, clips), Path::new("/b/buf"));
        rec.replay_buffer_dir = "  ".into();
        assert_eq!(replay_buffer_dir(&rec, clips), clips);
    }

    #[test]
    fn start_replay_uses_the_buffer_dir_and_clears_leftovers() {
        let dir = tmp("replay-buf");
        let paths = Paths::in_dir(&dir);
        let clips = dir.join("clips");
        let buf = dir.join("buf");
        std::fs::create_dir_all(buf.join("gsr-replay-old.gsr")).unwrap();
        std::fs::create_dir_all(buf.join("keep")).unwrap();
        let mut cfg = Config::default();
        cfg.record.replay_storage = config::ReplayStorage::Disk;
        cfg.record.replay_buffer_dir = buf.to_string_lossy().into_owned();
        let spy = Spy(Default::default(), Default::default());
        let args = Args {
            dir: Some(clips.clone()),
            ..Args::default()
        };
        assert!(start_replay(&paths, &spy, &args, &cfg, &QUIET, || Ok("DP-2".into())).unwrap());
        assert_eq!(spy.0.borrow()[0].output, buf);
        assert!(!buf.join("gsr-replay-old.gsr").exists() && buf.join("keep").is_dir());
        // the state names the clip directory, where the clips end up
        let s = State::parse(&std::fs::read_to_string(&paths.state).unwrap()).unwrap();
        assert_eq!(s.file, clips.to_str().unwrap());
        assert!(clips.is_dir());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An engine whose saves land on a fixed file.
    struct Clip(PathBuf);

    impl Engine for Clip {
        fn check_target(&self, _: &Target) -> Result<()> {
            Ok(())
        }
        fn start(&self, _: &Spec) -> Result<Start> {
            Ok(Start::Cancelled)
        }
        fn stop(&self, _: &State) -> Result<Option<PathBuf>> {
            Ok(None)
        }
        fn save_replay(&self, _: &State, _: Option<u32>) -> Result<Option<PathBuf>> {
            let p = self.0.clone();
            std::fs::write(&p, b"clip")?;
            Ok(Some(p))
        }
        fn set_paused(&self, _: &State, _: bool) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn replay_save_moves_the_clip_into_the_clip_dir_uniquely() {
        let dir = tmp("replay-move");
        let clips = dir.join("clips");
        let buf = dir.join("buf");
        std::fs::create_dir_all(&buf).unwrap();
        let state = State {
            mode: "replay".into(),
            file: clips.to_string_lossy().into_owned(),
            ..state()
        };
        let engine = Clip(buf.join("Replay_x.mp4"));
        replay_save(&engine, &state, None, "clip", &QUIET).unwrap();
        replay_save(&engine, &state, None, "clip", &QUIET).unwrap();
        assert_eq!(std::fs::read(clips.join("clip.mp4")).unwrap(), b"clip");
        assert_eq!(std::fs::read(clips.join("clip-1.mp4")).unwrap(), b"clip");
        assert!(!buf.join("Replay_x.mp4").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn replay_save_keeps_the_clip_where_it_is_if_the_move_fails() {
        let dir = tmp("replay-nomove");
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let state = State {
            mode: "replay".into(),
            file: blocker.join("clips").to_string_lossy().into_owned(),
            ..state()
        };
        let engine = Clip(dir.join("Replay_x.mp4"));
        replay_save(&engine, &state, None, "clip", &QUIET).unwrap();
        assert_eq!(std::fs::read(dir.join("Replay_x.mp4")).unwrap(), b"clip");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn replay_save_passes_the_length_and_checks_the_mode() {
        let spy = Spy(Default::default(), Default::default());
        replay_save(&spy, &replay_state(), None, "n", &QUIET).unwrap();
        replay_save(&spy, &replay_state(), Some(7), "n", &QUIET).unwrap();
        assert_eq!(*spy.1.borrow(), vec![None, Some(7)]);
        // a recording is not a replay buffer
        let e = replay_save(&spy, &state(), None, "n", &QUIET).unwrap_err().to_string();
        assert!(e.contains("not the replay buffer"), "{e}");
        // bad lengths never reach the engine
        for n in [0, 86401] {
            assert!(replay_save(&spy, &replay_state(), Some(n), "n", &QUIET).is_err());
        }
        assert_eq!(spy.1.borrow().len(), 2);
    }

    #[test]
    fn replay_status_json() {
        let j: serde_json::Value =
            serde_json::from_str(&status_json(Some(&replay_state()), 1000 + 61)).unwrap();
        assert_eq!(j["recording"], true);
        assert_eq!(j["mode"], "replay");
        assert_eq!(j["text"], "REPLAY");
        assert_eq!(j["file"], "/v");
        assert_eq!(j["paused"], false);
    }

    #[test]
    fn pause_toggles_state_and_clock() {
        let dir = tmp("pause");
        let paths = Paths::in_dir(&dir);
        let quiet = Notices {
            saved: false,
            info: false,
        };
        let engine = Fake(Default::default(), false);
        write_state(&paths, &state()).unwrap();
        clock::write(
            &paths.clock,
            &clock::Clock {
                stop_after: Some(9.0),
                ..Default::default()
            },
        )
        .unwrap();

        pause(&paths, &engine, &state(), &quiet).unwrap();
        let s = State::parse(&std::fs::read_to_string(&paths.state).unwrap()).unwrap();
        assert!(s.paused);
        let c = clock::read(&paths.clock);
        assert!(c.paused_since.is_some());
        assert_eq!(c.stop_after, Some(9.0));

        std::thread::sleep(Duration::from_millis(30));
        pause(&paths, &engine, &s, &quiet).unwrap();
        let s = State::parse(&std::fs::read_to_string(&paths.state).unwrap()).unwrap();
        assert!(!s.paused);
        let c = clock::read(&paths.clock);
        assert_eq!(c.paused_since, None);
        assert!(c.paused_total > 0.0);
        assert_eq!(*engine.0.borrow(), vec![true, false]);
        // the state file keeps exactly the widget's keys
        let text = std::fs::read_to_string(&paths.state).unwrap();
        let keys: Vec<&str> = text.lines().map(|l| l.split('=').next().unwrap()).collect();
        assert_eq!(
            keys,
            ["pid", "comm", "backend", "mode", "file", "start", "paused"]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_pause_changes_nothing() {
        let dir = tmp("pause-fail");
        let paths = Paths::in_dir(&dir);
        let quiet = Notices {
            saved: false,
            info: false,
        };
        write_state(&paths, &state()).unwrap();
        assert!(pause(&paths, &Fake(Default::default(), true), &state(), &quiet).is_err());
        assert!(
            !State::parse(&std::fs::read_to_string(&paths.state).unwrap())
                .unwrap()
                .paused
        );
        assert!(!paths.clock.exists());
        let replay = State {
            mode: "replay".into(),
            ..state()
        };
        assert!(pause(&paths, &Fake(Default::default(), false), &replay, &quiet).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_cleanup_removes_the_clock_too() {
        let dir = tmp("stale-clock");
        let paths = Paths::in_dir(&dir);
        write_state(
            &paths,
            &State {
                pid: u32::MAX - 1,
                ..state()
            },
        )
        .unwrap();
        clock::write(&paths.clock, &clock::Clock::default()).unwrap();
        assert_eq!(read_live(&paths), None);
        assert!(!paths.clock.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn target_choice() {
        let rec = Record::default();
        let focused = || Ok("DP-2".to_string());
        let portal = Target::Portal { restore: false };
        assert_eq!(
            pick_target(&Args::default(), &rec, focused).unwrap(),
            portal
        );
        assert_eq!(
            pick_target(
                &Args {
                    pick: true,
                    ..Args::default()
                },
                &rec,
                focused
            )
            .unwrap(),
            portal
        );
        assert_eq!(
            pick_target(
                &Args {
                    focused: true,
                    ..Args::default()
                },
                &rec,
                focused
            )
            .unwrap(),
            Target::Monitor("DP-2".into())
        );
        assert_eq!(
            pick_target(
                &Args {
                    output: Some("DP-1".into()),
                    ..Args::default()
                },
                &rec,
                focused
            )
            .unwrap(),
            Target::Monitor("DP-1".into())
        );
        let cfg = Record {
            target: RecordTarget::Focused,
            ..Record::default()
        };
        assert_eq!(
            pick_target(&Args::default(), &cfg, focused).unwrap(),
            Target::Monitor("DP-2".into())
        );
        assert_eq!(
            pick_target(
                &Args {
                    pick: true,
                    ..Args::default()
                },
                &cfg,
                focused
            )
            .unwrap(),
            portal
        );
        let cfg = Record {
            portal_restore: true,
            ..Record::default()
        };
        assert_eq!(
            pick_target(&Args::default(), &cfg, focused).unwrap(),
            Target::Portal { restore: true }
        );
    }
}
