//! Finding a recorder that runs without a state file (its starting client
//! died before writing it) and rebuilding the state from `/proc`.
//!
//! A recorder is ours when its command line has `-ipc <our socket path>`.

use std::path::Path;

use super::{Paths, State, pid_alive};

pub const COMM: &str = "gpu-screen-recorder";

/// `/proc/<pid>/cmdline`: NUL-separated, with a trailing NUL.
pub fn split_cmdline(raw: &[u8]) -> Vec<String> {
    raw.split(|&b| b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect()
}

fn value_of<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

/// The state of the recorder run with `args`, if it is bound to `socket`.
pub fn state_from_args(args: &[String], socket: &Path, pid: u32, start: u64) -> Option<State> {
    if value_of(args, "-ipc")? != socket.to_str()? {
        return None;
    }
    Some(State {
        pid,
        comm: COMM.into(),
        backend: "gpu".into(),
        mode: if args.iter().any(|a| a == "-r") {
            "replay"
        } else {
            "record"
        }
        .into(),
        file: value_of(args, "-o").unwrap_or_default().to_string(),
        start,
        paused: false,
    })
}

/// Epoch seconds a process started, from its `/proc/<pid>/stat` (field 22,
/// clock ticks since boot) and the `btime` line of `/proc/stat`.
pub fn start_time(stat: &str, proc_stat: &str, clk_tck: u64) -> Option<u64> {
    // the comm (field 2) may hold spaces and parentheses: fields resume after the last ')'
    let rest = &stat[stat.rfind(')')? + 1..];
    // rest begins with field 3 (state), so field 22 is the 20th
    let ticks: u64 = rest.split_whitespace().nth(19)?.parse().ok()?;
    let btime: u64 = proc_stat
        .lines()
        .find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok())?;
    Some(btime + ticks / clk_tck.max(1))
}

/// Which state counts: a live one, else an orphaned recorder's.
pub fn choose(live: Option<State>, orphan: impl FnOnce() -> Option<State>) -> Option<State> {
    live.or_else(orphan)
}

/// Live processes whose command line is `gpu-screen-recorder … -ipc <socket> …`.
pub fn owners(socket: &Path) -> Vec<(u32, Vec<String>)> {
    let Some(sock) = socket.to_str() else {
        return Vec::new();
    };
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let args = split_cmdline(&raw);
        if value_of(&args, "-ipc") == Some(sock) && pid_alive(pid, COMM) {
            found.push((pid, args));
        }
    }
    found
}

fn started_at(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let proc_stat = std::fs::read_to_string("/proc/stat").ok()?;
    // SAFETY: plain libc query
    let tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    start_time(&stat, &proc_stat, u64::try_from(tck).ok()?)
}

/// The state of a running recorder bound to our socket, rebuilt from `/proc`.
pub fn find_orphan(paths: &Paths) -> Option<State> {
    let now = super::now();
    owners(&paths.socket).into_iter().find_map(|(pid, args)| {
        state_from_args(&args, &paths.socket, pid, started_at(pid).unwrap_or(now))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    const SOCK: &str = "/run/user/1000/noshot-record.sock";

    #[test]
    fn cmdline_is_split_on_nul() {
        assert_eq!(split_cmdline(b"gsr\0-w\0a b\0"), ["gsr", "-w", "a b"]);
        assert!(split_cmdline(b"").is_empty());
    }

    #[test]
    fn record_state_from_a_command_line() {
        let a = args(&format!(
            "gpu-screen-recorder -w portal -f 60 -c mp4 -ipc {SOCK} -v no -o /v/a.mp4"
        ));
        let s = state_from_args(&a, Path::new(SOCK), 77, 1234).unwrap();
        assert_eq!(
            s,
            State {
                pid: 77,
                comm: "gpu-screen-recorder".into(),
                backend: "gpu".into(),
                mode: "record".into(),
                file: "/v/a.mp4".into(),
                start: 1234,
                paused: false
            }
        );
    }

    #[test]
    fn replay_flag_makes_a_replay() {
        let a = args(&format!(
            "gpu-screen-recorder -w DP-1 -r 30 -ipc {SOCK} -o /v/replays"
        ));
        let s = state_from_args(&a, Path::new(SOCK), 1, 0).unwrap();
        assert_eq!((s.mode.as_str(), s.file.as_str()), ("replay", "/v/replays"));
    }

    #[test]
    fn another_socket_or_none_is_not_ours() {
        let other = args("gpu-screen-recorder -w DP-1 -ipc /tmp/other.sock -o /v/a.mp4");
        assert_eq!(state_from_args(&other, Path::new(SOCK), 1, 0), None);
        let none = args("gpu-screen-recorder -w DP-1 -o /v/a.mp4");
        assert_eq!(state_from_args(&none, Path::new(SOCK), 1, 0), None);
        // -ipc as the last word has no value
        assert_eq!(
            state_from_args(&args("gpu-screen-recorder -ipc"), Path::new(SOCK), 1, 0),
            None
        );
    }

    #[test]
    fn start_time_from_stat_and_btime() {
        // comm with a space and a ')' in it; field 22 is 5000 ticks
        let stat =
            "597714 (gpu (screen) rec) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 5000 23 24";
        assert_eq!(
            start_time(stat, "cpu 1 2\nbtime 1000000\nprocs 3\n", 100),
            Some(1_000_050)
        );
        assert_eq!(start_time(stat, "cpu 1 2\n", 100), None);
        assert_eq!(start_time("1 (x) S 1", "btime 5\n", 100), None);
    }

    #[test]
    fn a_live_state_wins_over_an_orphan() {
        let live = state_from_args(
            &args(&format!("g -ipc {SOCK} -o /a")),
            Path::new(SOCK),
            1,
            0,
        );
        let orphan = || {
            state_from_args(
                &args(&format!("g -ipc {SOCK} -o /b")),
                Path::new(SOCK),
                2,
                0,
            )
        };
        assert_eq!(choose(live.clone(), orphan).unwrap().pid, 1);
        assert_eq!(choose(None, orphan).unwrap().pid, 2);
        assert_eq!(choose(None, || None), None);
        // the orphan is not even looked up when there is a live state
        assert_eq!(choose(live, || panic!("looked up")).unwrap().pid, 1);
    }

    #[test]
    fn our_own_process_is_no_recorder() {
        // /proc/self is read for real; it must not be taken for a recorder
        assert!(owners(Path::new("/nonexistent/noshot-test.sock")).is_empty());
    }
}
