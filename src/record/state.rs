//! Recording runtime paths, state file I/O, process liveness checks, locking,
//! signal guarding during startup, and status JSON for bar widgets.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use super::{adopt, audio, clock};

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

/// Read the live recording from the state file without touching anything on
/// disk — safe to call without holding `noshot-record.lock`.
pub fn peek_live(paths: &Paths) -> Option<State> {
    let text = std::fs::read_to_string(&paths.state).ok()?;
    State::parse(&text).filter(|s| pid_alive(s.pid, &s.comm))
}

/// The recording in flight, if any. A state file whose recorder is gone is
/// stale: it and the socket are removed, and that counts as nothing.
/// Call only while holding `noshot-record.lock`.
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
pub(super) fn status_state(paths: &Paths) -> Option<State> {
    let lock = File::create(&paths.lock).ok()?;
    if lock.try_lock().is_ok() {
        read_live_or_adopt(paths)
    } else {
        peek_live(paths)
    }
}

/// Catches SIGINT, SIGTERM and SIGHUP while a recorder is starting, so a
/// Ctrl+C or a closing terminal can't kill the client between spawning gsr
/// and writing the state file. (A handler, not SIG_IGN: ignoring would be
/// inherited by gsr, and it stops on SIGINT.) The old handlers come back on drop.
pub(super) struct SignalGuard(Vec<(i32, libc::sigaction)>);

extern "C" fn ignore_signal(_: i32) {}

impl SignalGuard {
    pub(super) fn new() -> Self {
        let mut saved = Vec::new();
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: zeroed sigaction is valid; the handler does nothing
            unsafe {
                let mut new: libc::sigaction = std::mem::zeroed();
                new.sa_sigaction = ignore_signal as extern "C" fn(i32) as usize;
                new.sa_flags = libc::SA_RESTART;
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
pub(super) fn now_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------- commands

/// Held while starting or stopping, so two quick toggles can't race. It is
/// not the screenshot lock: a screenshot during a recording must work.
pub(super) fn lock(paths: &Paths) -> Result<File> {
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
