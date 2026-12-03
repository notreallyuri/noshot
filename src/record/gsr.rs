//! The recording engine: gpu-screen-recorder (gsr), started detached and
//! controlled over its `-ipc` socket (JSON requests, one per line).

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use super::{Engine, Spec, Start, State, Target, pid_alive};
#[cfg(test)]
use super::Replay;

/// What gsr prints (even with `-v no`) when the portal's picker is dismissed.
const CANCELLED: &str = "canceled by the user";
/// A monitor recording that has not produced a file after this long is stuck.
/// The portal picker has no limit: the user is choosing.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// The reply to `stop` comes once the file is finalised.
const STOP_REPLY_TIMEOUT: Duration = Duration::from_secs(30);
/// A replay buffer has no output file to wait for: it counts as running once
/// gsr has had this long to fail (encoder, monitor, permissions) after its
/// socket appeared.
const REPLAY_SETTLE: Duration = Duration::from_millis(800);
/// Saving a clip writes the file before the reply comes.
const SAVE_REPLY_TIMEOUT: Duration = Duration::from_secs(30);
/// Requests that are answered as soon as they are accepted.
const IPC_TIMEOUT: Duration = Duration::from_secs(5);
const EXIT_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Gsr {
    binary: String,
    socket: PathBuf,
    log: PathBuf,
}

impl Gsr {
    pub fn new(binary: &str, socket: &Path, log: &Path) -> Self {
        Self {
            binary: binary.to_string(),
            socket: socket.to_path_buf(),
            log: log.to_path_buf(),
        }
    }

    fn command(&self) -> Command {
        Command::new(&self.binary)
    }

    /// `NAME|WxH` lines of `--list-monitors`, as names. None if it can't be asked.
    fn monitors(&self) -> Option<Vec<String>> {
        let out = self
            .command()
            .arg("--list-monitors")
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| parse_monitors(&String::from_utf8_lossy(&out.stdout)))
    }

    /// The picker needs the desktop portal on the bus and gsr built with portal support.
    fn check_portal(&self) -> Result<()> {
        if let Ok(out) = self
            .command()
            .arg("--list-capture-options")
            .stderr(Stdio::null())
            .output()
            && out.status.success()
            && !String::from_utf8_lossy(&out.stdout)
                .lines()
                .any(|l| l.trim() == "portal")
        {
            bail!(
                "this gpu-screen-recorder has no portal capture (--list-capture-options lacks \"portal\")"
            );
        }
        // activatable names count: the portal starts on demand
        let listed = Command::new("busctl")
            .args(["--user", "--no-pager", "list"])
            .stderr(Stdio::null())
            .output();
        if let Ok(out) = listed
            && out.status.success()
            && !String::from_utf8_lossy(&out.stdout)
                .lines()
                .any(|l| l.starts_with("org.freedesktop.portal.Desktop "))
        {
            bail!(
                "xdg-desktop-portal is not running; install it (and xdg-desktop-portal-hyprland) or use --focused / --output"
            );
        }
        Ok(())
    }
}

pub fn parse_monitors(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|l| l.split('|').next())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(String::from)
        .collect()
}

/// The gsr command line for `spec`.
pub fn args(spec: &Spec, socket: &Path) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
    match &spec.target {
        Target::Portal { restore } => {
            push(&[
                "-w",
                "portal",
                "-restore-portal-session",
                if *restore { "yes" } else { "no" },
            ]);
        }
        Target::Monitor(name) => push(&["-w", name]),
        Target::Region(r) => push(&["-w", "region", "-region", &super::region::format(*r)]),
    }
    push(&[
        "-f",
        &spec.fps.to_string(),
        "-q",
        &spec.quality,
        "-k",
        &spec.codec,
    ]);
    push(&["-cursor", if spec.cursor { "yes" } else { "no" }]);
    if !spec.audio.is_empty() {
        // sources joined with | end up mixed into one track
        push(&["-a", &spec.audio.join("|"), "-ac", &spec.audio_codec]);
    }
    if let Some(r) = &spec.replay {
        // in replay mode -o is the directory the clips land in, which is why
        // the container is spelled out with -c
        push(&["-r", &r.seconds.to_string(), "-replay-storage", r.storage]);
    }
    push(&[
        "-c",
        "mp4",
        "-ipc",
        &socket.to_string_lossy(),
        "-v",
        "no",
        "-o",
        &spec.output.to_string_lossy(),
    ]);
    a
}

/// Whether a recorder that has just been started is up. A recording is when its
/// socket exists *and* its output file has been created; a replay buffer has no
/// file yet (its output is a directory), so it is when the socket has been there
/// for `REPLAY_SETTLE` without gsr exiting.
fn is_ready(replay: bool, socket: bool, output: bool, socket_age: Option<Duration>) -> bool {
    if replay {
        socket && socket_age.is_some_and(|a| a >= REPLAY_SETTLE)
    } else {
        socket && output
    }
}

#[derive(Debug)]
pub struct Reply {
    pub ok: bool,
    pub data: Option<Value>,
}

impl Reply {
    /// gsr's `data` as a string, or its error message.
    pub fn into_string(self) -> Result<Option<String>> {
        let text = self.data.as_ref().and_then(Value::as_str).map(String::from);
        if self.ok {
            Ok(text)
        } else {
            Err(anyhow!(
                "gpu-screen-recorder: {}",
                text.unwrap_or_else(|| "unknown error".into())
            ))
        }
    }
}

/// Send one request and wait for its reply.
pub fn request(
    socket: &Path,
    id: u64,
    name: &str,
    data: Option<Value>,
    timeout: Duration,
) -> Result<Reply> {
    let mut stream = UnixStream::connect(socket)
        .with_context(|| format!("connecting to {}", socket.display()))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut req = json!({ "id": id, "name": name });
    if let Some(d) = data {
        req["data"] = d;
    }
    writeln!(stream, "{req}").context("sending the request")?;
    let mut line = String::new();
    match BufReader::new(&stream).read_line(&mut line) {
        Ok(0) => bail!("the recorder closed the connection without replying"),
        Ok(_) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            bail!("no reply to {name:?} within {}s", timeout.as_secs())
        }
        Err(e) => return Err(e).context("reading the reply"),
    }
    let v: Value =
        serde_json::from_str(line.trim()).with_context(|| format!("unreadable reply {line:?}"))?;
    Ok(Reply {
        ok: v["result"] == "ok",
        data: v.get("data").cloned(),
    })
}

/// The last few non-empty lines of the log written after `offset`.
fn log_tail(log: &Path, offset: u64) -> String {
    let mut text = String::new();
    if let Ok(mut f) = File::open(log) {
        let _ = f.seek(SeekFrom::Start(offset));
        let _ = f.read_to_string(&mut text);
    }
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines[lines.len().saturating_sub(3)..].join("\n")
}

impl Engine for Gsr {
    fn check_target(&self, target: &Target) -> Result<()> {
        match target {
            Target::Portal { .. } => self.check_portal(),
            // checked against the monitors when it was made (region.rs)
            Target::Region(_) => Ok(()),
            Target::Monitor(name) => match self.monitors() {
                Some(list) if !list.contains(name) => {
                    bail!("no monitor named {name:?}; available: {}", list.join(", "))
                }
                _ => Ok(()),
            },
        }
    }

    fn start(&self, spec: &Spec) -> Result<Start> {
        // never take the socket from a live recorder: it would be unreachable
        if let Some((pid, _)) = super::adopt::owners(&self.socket).first() {
            bail!(
                "a recorder (pid {pid}) is already running on {}",
                self.socket.display()
            );
        }
        // a leftover socket (a crashed recorder) would make gsr refuse to bind
        let _ = std::fs::remove_file(&self.socket);
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
            .context("opening the recorder log")?;
        let offset = log.metadata().map(|m| m.len()).unwrap_or(0);
        let mut child = self
            .command()
            .args(args(spec, &self.socket))
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .current_dir("/")
            // its own process group: it must outlive us and the bind that started us
            .process_group(0)
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    anyhow!(
                        "Recording needs gpu-screen-recorder ({:?} was not found in PATH)",
                        self.binary
                    )
                }
                _ => anyhow!(e).context(format!("starting {}", self.binary)),
            })?;

        // Ready = the socket is up *and* the output file exists. The socket
        // alone would not do: gsr creates it before the portal's picker is
        // answered, so it says nothing about whether recording has begun.
        let began = Instant::now();
        let mut socket_seen: Option<Instant> = None;
        loop {
            if let Some(status) = child.try_wait()? {
                let tail = log_tail(&self.log, offset);
                if matches!(spec.target, Target::Portal { .. }) && tail.contains(CANCELLED) {
                    return Ok(Start::Cancelled);
                }
                let tail = if tail.is_empty() {
                    "the recorder exited immediately".to_string()
                } else {
                    tail
                };
                bail!("{tail} ({status})");
            }
            if self.socket.exists() {
                socket_seen.get_or_insert_with(Instant::now);
            }
            if is_ready(
                spec.replay.is_some(),
                self.socket.exists(),
                spec.output.exists(),
                socket_seen.map(|t| t.elapsed()),
            ) {
                return Ok(Start::Running { pid: child.id() });
            }
            if !matches!(spec.target, Target::Portal { .. }) && began.elapsed() > START_TIMEOUT {
                // SAFETY: plain signal to a child we spawned
                unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
                let _ = child.wait();
                bail!(
                    "the recorder did not start within {}s; see {}",
                    START_TIMEOUT.as_secs(),
                    self.log.display()
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop(&self, state: &State) -> Result<Option<PathBuf>> {
        let mut saved = None;
        let mut signalled = false;
        if self.socket.exists() {
            match request(&self.socket, 1, "stop", None, STOP_REPLY_TIMEOUT) {
                Ok(reply) => saved = reply.into_string()?.map(PathBuf::from),
                Err(e) => {
                    eprintln!("noshot: {e:#}; signalling the recorder instead");
                    signalled = true;
                }
            }
        } else {
            // started by something else (the old Lua script): no socket to talk to
            signalled = true;
        }
        if signalled {
            // SAFETY: SIGINT is gsr's documented "stop and save"; the pid was checked against /proc comm
            unsafe { libc::kill(state.pid as i32, libc::SIGINT) };
        }
        let began = Instant::now();
        while pid_alive(state.pid, &state.comm) {
            if began.elapsed() > EXIT_TIMEOUT {
                bail!(
                    "the recorder is still finishing the file after {}s",
                    EXIT_TIMEOUT.as_secs()
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(saved)
    }

    fn save_replay(&self, state: &State, seconds: Option<u32>) -> Result<Option<PathBuf>> {
        if self.socket.exists() {
            let reply = request(
                &self.socket,
                1,
                "save-replay",
                seconds.map(|n| json!({ "seconds": n })),
                SAVE_REPLY_TIMEOUT,
            )?;
            return Ok(reply.into_string()?.map(PathBuf::from));
        }
        // started by something else (the old Lua script): no socket. SIGUSR1
        // saves the whole buffer; where the clip went is not told.
        if seconds.is_some() {
            bail!("this replay buffer was not started by noshot, so it can't save just part of it");
        }
        // SAFETY: SIGUSR1 is gsr's documented "save replay"; the pid was checked against /proc comm
        unsafe { libc::kill(state.pid as i32, libc::SIGUSR1) };
        Ok(None)
    }

    fn set_paused(&self, state: &State, paused: bool) -> Result<()> {
        if self.socket.exists() {
            return request(
                &self.socket,
                1,
                "set-paused",
                Some(json!(paused)),
                IPC_TIMEOUT,
            )?
            .into_string()
            .map(|_| ());
        }
        // started by something else (the old Lua script): no socket. SIGUSR2
        // only toggles, so send it just when the wanted state differs.
        if state.paused != paused {
            // SAFETY: SIGUSR2 is gsr's documented pause toggle; the pid was checked against /proc comm
            unsafe { libc::kill(state.pid as i32, libc::SIGUSR2) };
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    use super::*;

    fn spec(target: Target) -> Spec {
        Spec {
            target,
            fps: 60,
            quality: "very_high".into(),
            codec: "h264".into(),
            audio_codec: "aac".into(),
            audio: vec![],
            cursor: true,
            output: "/v/a.mp4".into(),
            replay: None,
        }
    }

    fn line(a: &[String]) -> String {
        a.join(" ")
    }

    const TAIL: &str = "-c mp4 -ipc /run/s.sock -v no -o /v/a.mp4";

    #[test]
    fn portal_default() {
        let a = args(
            &spec(Target::Portal { restore: false }),
            Path::new("/run/s.sock"),
        );
        assert_eq!(
            line(&a),
            format!(
                "-w portal -restore-portal-session no -f 60 -q very_high -k h264 -cursor yes {TAIL}"
            )
        );
    }

    #[test]
    fn portal_restore() {
        let a = args(
            &spec(Target::Portal { restore: true }),
            Path::new("/run/s.sock"),
        );
        assert!(line(&a).starts_with("-w portal -restore-portal-session yes "));
    }

    #[test]
    fn monitor_has_no_portal_flags() {
        let a = args(
            &spec(Target::Monitor("DP-1".into())),
            Path::new("/run/s.sock"),
        );
        assert_eq!(
            line(&a),
            format!("-w DP-1 -f 60 -q very_high -k h264 -cursor yes {TAIL}")
        );
    }

    #[test]
    fn region_command_line() {
        let a = args(
            &spec(Target::Region(crate::image::Rect::new(400, -900, 640, 360))),
            Path::new("/run/s.sock"),
        );
        assert_eq!(
            line(&a),
            format!(
                "-w region -region 640x360+400+-900 -f 60 -q very_high -k h264 -cursor yes {TAIL}"
            )
        );
    }

    #[test]
    fn audio_sources() {
        let mon = || Target::Monitor("DP-1".into());
        let mut s = spec(mon());
        s.audio = vec!["default_output".into()];
        let a = args(&s, Path::new("/run/s.sock"));
        assert!(
            line(&a).contains("-cursor yes -a default_output -ac aac -c mp4"),
            "{}",
            line(&a)
        );
        s.audio = vec!["default_input".into()];
        assert!(line(&args(&s, Path::new("/x"))).contains("-a default_input -ac aac"));
        // both: one merged track, a single -a
        s.audio = vec!["default_output".into(), "default_input".into()];
        let a = args(&s, Path::new("/x"));
        assert!(line(&a).contains("-a default_output|default_input -ac aac"));
        assert_eq!(a.iter().filter(|x| *x == "-a").count(), 1);
        // no audio, no -ac
        assert!(!line(&args(&spec(mon()), Path::new("/x"))).contains("-ac"));
    }

    #[test]
    fn cursor_codec_fps_quality() {
        let mut s = spec(Target::Monitor("HDMI-A-1".into()));
        s.cursor = false;
        s.fps = 30;
        s.codec = "av1".into();
        s.quality = "ultra".into();
        s.audio_codec = "opus".into();
        s.audio = vec!["x".into()];
        let l = line(&args(&s, Path::new("/x")));
        assert!(
            l.contains("-w HDMI-A-1 -f 30 -q ultra -k av1 -cursor no -a x -ac opus"),
            "{l}"
        );
    }

    #[test]
    fn replay_command_line() {
        let mut s = spec(Target::Monitor("DP-2".into()));
        s.output = "/v/clips".into();
        s.audio = vec!["default_output".into()];
        s.replay = Some(Replay {
            seconds: 45,
            storage: "ram",
        });
        assert_eq!(
            line(&args(&s, Path::new("/run/s.sock"))),
            "-w DP-2 -f 60 -q very_high -k h264 -cursor yes -a default_output -ac aac \
             -r 45 -replay-storage ram -c mp4 -ipc /run/s.sock -v no -o /v/clips"
        );
        s.replay = Some(Replay {
            seconds: 5,
            storage: "disk",
        });
        assert!(line(&args(&s, Path::new("/x"))).contains("-r 5 -replay-storage disk -c mp4"));
        // a recording has neither
        let rec = spec(Target::Monitor("a".into()));
        assert!(!line(&args(&rec, Path::new("/x"))).contains("-r "));
    }

    #[test]
    fn readiness() {
        let ms = Duration::from_millis;
        // a recording: socket and file, no matter how long
        assert!(is_ready(false, true, true, Some(ms(0))));
        assert!(!is_ready(false, true, false, Some(ms(5000))));
        assert!(!is_ready(false, false, true, None));
        // a replay: the socket, for long enough (its output is a directory that exists from the start)
        assert!(!is_ready(true, true, true, Some(ms(100))));
        assert!(is_ready(true, true, true, Some(ms(900))));
        assert!(!is_ready(true, false, true, None));
    }

    #[test]
    fn save_replay_whole_buffer() {
        let dir = tmp("save-all");
        let (sock, h) = fake(&dir, |_| {
            Some("{\"id\":1,\"result\":\"ok\",\"data\":\"/v/Replay_x.mp4\"}\n".into())
        });
        let gsr = Gsr::new("gsr", &sock, &dir.join("l.log"));
        let saved = gsr.save_replay(&running(false), None).unwrap();
        assert_eq!(saved, Some(PathBuf::from("/v/Replay_x.mp4")));
        let req: Value = serde_json::from_str(&h.join().unwrap()).unwrap();
        // no data at all: gsr saves everything it keeps
        assert_eq!(req, json!({"id": 1, "name": "save-replay"}));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_replay_last_seconds_and_errors() {
        let dir = tmp("save-n");
        let (sock, h) = fake(&dir, |_| {
            Some("{\"id\":1,\"result\":\"ok\",\"data\":\"/v/c.mp4\"}\n".into())
        });
        let gsr = Gsr::new("gsr", &sock, &dir.join("l.log"));
        gsr.save_replay(&running(false), Some(7)).unwrap();
        let req: Value = serde_json::from_str(&h.join().unwrap()).unwrap();
        assert_eq!(
            req,
            json!({"id": 1, "name": "save-replay", "data": {"seconds": 7}})
        );

        let _ = std::fs::remove_file(&sock);
        let (sock, h) = fake(&dir, |_| {
            Some("{\"id\":1,\"result\":\"error\",\"data\":\"not a replay\"}\n".into())
        });
        let gsr = Gsr::new("gsr", &sock, &dir.join("l.log"));
        let e = gsr
            .save_replay(&running(false), None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("not a replay"), "{e}");
        h.join().unwrap();

        // no socket and a length: refuse (SIGUSR1 saves everything); never signals here
        let gsr = Gsr::new("gsr", &dir.join("none.sock"), &dir.join("l.log"));
        assert!(gsr.save_replay(&running(false), Some(3)).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn monitor_listing() {
        assert_eq!(
            parse_monitors("DP-1|2560x1440\nHDMI-A-1|1920x1080\n\n"),
            vec!["DP-1", "HDMI-A-1"]
        );
    }

    /// A fake gsr: accepts one connection, reads a line, hands it to `reply`.
    fn fake(
        dir: &Path,
        reply: impl FnOnce(String) -> Option<String> + Send + 'static,
    ) -> (PathBuf, std::thread::JoinHandle<String>) {
        let sock = dir.join("gsr.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let h = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut req = String::new();
            BufReader::new(&conn).read_line(&mut req).unwrap();
            if let Some(r) = reply(req.clone()) {
                conn.write_all(r.as_bytes()).unwrap();
            } else {
                std::thread::sleep(Duration::from_millis(600)); // silence
            }
            req
        });
        (sock, h)
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("noshot-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn ipc_stop_ok_with_path() {
        let dir = tmp("ipc-ok");
        let (sock, h) = fake(&dir, |_| {
            Some("{\"id\":7,\"result\":\"ok\",\"data\":\"/v/a.mp4\"}\n".into())
        });
        let reply = request(&sock, 7, "stop", None, Duration::from_secs(2)).unwrap();
        assert_eq!(reply.into_string().unwrap().as_deref(), Some("/v/a.mp4"));
        let req: Value = serde_json::from_str(&h.join().unwrap()).unwrap();
        assert_eq!(req, json!({"id": 7, "name": "stop"}));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ipc_error_reply_and_data_field() {
        let dir = tmp("ipc-err");
        let (sock, h) = fake(&dir, |_| {
            Some("{\"id\":1,\"result\":\"error\",\"data\":\"not recording\"}\n".into())
        });
        let reply = request(
            &sock,
            1,
            "set-paused",
            Some(json!(true)),
            Duration::from_secs(2),
        )
        .unwrap();
        let e = reply.into_string().unwrap_err().to_string();
        assert!(e.contains("not recording"), "{e}");
        let req: Value = serde_json::from_str(&h.join().unwrap()).unwrap();
        assert_eq!(req["data"], json!(true));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn running(paused: bool) -> State {
        State {
            pid: std::process::id(),
            comm: "x".into(),
            backend: "gpu".into(),
            mode: "record".into(),
            file: String::new(),
            start: 0,
            paused,
        }
    }

    #[test]
    fn set_paused_over_ipc() {
        let dir = tmp("pause-ok");
        let (sock, h) = fake(&dir, |_| Some("{\"id\":1,\"result\":\"ok\"}\n".into()));
        let gsr = Gsr::new("gsr", &sock, &dir.join("l.log"));
        gsr.set_paused(&running(false), true).unwrap();
        let req: Value = serde_json::from_str(&h.join().unwrap()).unwrap();
        assert_eq!(req, json!({"id": 1, "name": "set-paused", "data": true}));

        let _ = std::fs::remove_file(&sock);
        let (sock, h) = fake(&dir, |_| Some("{\"id\":1,\"result\":\"ok\"}\n".into()));
        let gsr = Gsr::new("gsr", &sock, &dir.join("l.log"));
        gsr.set_paused(&running(true), false).unwrap();
        let req: Value = serde_json::from_str(&h.join().unwrap()).unwrap();
        assert_eq!(req["data"], json!(false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn set_paused_error_reply() {
        let dir = tmp("pause-err");
        let (sock, h) = fake(&dir, |_| {
            Some("{\"id\":1,\"result\":\"error\",\"data\":\"not supported\"}\n".into())
        });
        let gsr = Gsr::new("gsr", &sock, &dir.join("l.log"));
        let e = gsr
            .set_paused(&running(false), true)
            .unwrap_err()
            .to_string();
        assert!(e.contains("not supported"), "{e}");
        h.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn set_paused_without_socket_is_a_no_op_when_already_so() {
        // pid is our own: a SIGUSR2 here would kill the test, so equal states must not signal
        let dir = tmp("pause-sig");
        let gsr = Gsr::new("gsr", &dir.join("none.sock"), &dir.join("l.log"));
        gsr.set_paused(&running(true), true).unwrap();
        gsr.set_paused(&running(false), false).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ipc_times_out_without_reply() {
        let dir = tmp("ipc-timeout");
        let (sock, h) = fake(&dir, |_| None);
        let e = request(&sock, 1, "stop", None, Duration::from_millis(150))
            .unwrap_err()
            .to_string();
        assert!(e.contains("no reply"), "{e}");
        h.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ipc_closed_without_reply() {
        let dir = tmp("ipc-closed");
        let (sock, h) = fake(&dir, |_| Some(String::new()));
        let e = request(&sock, 1, "stop", None, Duration::from_secs(2))
            .unwrap_err()
            .to_string();
        assert!(e.contains("closed"), "{e}");
        h.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn log_tail_reads_from_offset() {
        let dir = tmp("log");
        let p = dir.join("l.log");
        std::fs::write(&p, "old\nolder\n").unwrap();
        let off = std::fs::metadata(&p).unwrap().len();
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        write!(f, "a\n\nb\nc\nd\n").unwrap();
        assert_eq!(log_tail(&p, off), "b\nc\nd");
        let _ = std::fs::remove_dir_all(dir);
    }
}
