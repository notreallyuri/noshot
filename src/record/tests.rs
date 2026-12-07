use std::time::Duration;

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
    assert_eq!(peek_live(&paths), None);
    assert!(
        paths.state.exists() && paths.socket.exists(),
        "unlocked peek must not delete stale files"
    );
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
