//! Auto-stop timer helper (`__record-timer`): polls recorded time in the clock
//! file and stops the recording once `stop_after` is reached.

use std::os::unix::process::CommandExt;
use std::process::{Command as Process, Stdio};
use std::time::Duration;

use anyhow::{Result, bail};

use super::{
    Notices, Paths, State, adopt, clock, gsr, lock, now_f64, peek_live, read_live, stop,
};
use crate::config::Record;
use crate::output;

// ---------------------------------------------------------------- auto-stop

/// The hidden subcommand that stops a recording after `--duration`.
pub const TIMER: &str = "__record-timer";

/// Whether `state` still names the recording the timer was started for: the
/// same recorder and the same start. A recording stopped by hand, or stopped
/// and begun again, is somebody else's to stop.
pub(super) fn same_recording(state: Option<&State>, pid: u32, start: u64) -> bool {
    state.is_some_and(|s| s.pid == pid && s.start == start && s.mode == "record")
}

/// Start the timer helper, detached like the notification helper. The state
/// file keeps its format; pid and start travel as arguments, the limit is
/// read from the clock file (`stop_after`) as the helper polls.
pub(super) fn spawn_timer(state: &State, secs: u32, rec: &Record, notices: &Notices) {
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
    let decide = |state: Option<&State>| {
        clock::timer_decision(
            state,
            &clock::read(&paths.clock),
            pid,
            start,
            now_f64(),
        )
    };
    loop {
        match decide(peek_live(&paths).as_ref()) {
            clock::Timer::GiveUp => return Ok(()),
            clock::Timer::Wait => std::thread::sleep(TIMER_POLL),
            clock::Timer::Stop => {
                let result = (|| {
                    let _lock = lock(&paths)?;
                    // a pause or a new limit may have come in while waiting for the lock
                    let state = read_live(&paths);
                    match (decide(state.as_ref()), state) {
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

/// Whether `args` (a process's command line) is the auto-stop timer for the
/// recording `pid`/`start`.
pub(super) fn is_timer_for(args: &[String], pid: u32, start: u64) -> bool {
    args.get(1).is_some_and(|a| a == TIMER)
        && args.get(2) == Some(&pid.to_string())
        && args.get(3) == Some(&start.to_string())
}

pub(super) fn timer_running(pid: u32, start: u64) -> bool {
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
