//! Recorded-time bookkeeping, in `$XDG_RUNTIME_DIR/noshot-record.json`.
//!
//! This file is noshot's own: the state file's format belongs to the bar
//! widget and gets no new keys. Pause/resume update the paused time here, and
//! `stop_after` (the auto-stop, in *recorded* seconds) is read by the
//! `__record-timer` helper, so anything that rewrites it changes or cancels
//! the auto-stop.

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::State;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Clock {
    /// Seconds spent paused, not counting a pause in progress.
    #[serde(default)]
    pub paused_total: f64,
    /// Epoch seconds the current pause began, if paused.
    #[serde(default)]
    pub paused_since: Option<f64>,
    /// Auto-stop once this many seconds have been recorded; None = never.
    #[serde(default)]
    pub stop_after: Option<f64>,
    /// How the recording's audio is routed (`audio.rs`); None for a recording
    /// begun before routing existed or adopted without its file.
    #[serde(default)]
    pub audio: Option<Audio>,
}

/// noshot's PipeWire audio routing for one recording, and what is muted now.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Audio {
    /// The loopbacks exist, so mic and desktop sound can be muted live. False
    /// when routing failed and gsr records the devices directly.
    #[serde(default)]
    pub live: bool,
    /// pactl module ids (0 = not loaded).
    #[serde(default)]
    pub sink_module: u32,
    #[serde(default)]
    pub mic_module: u32,
    #[serde(default)]
    pub desktop_module: u32,
    /// Whether the microphone / desktop sound is audible in the recording.
    #[serde(default)]
    pub mic: bool,
    #[serde(default)]
    pub desktop: bool,
}

impl Clock {
    /// Seconds actually recorded by `now` (epoch seconds) for a recording begun at `start`.
    pub fn active_secs(&self, start: u64, now: f64) -> f64 {
        let in_pause = self.paused_since.map_or(0.0, |s| now - s);
        (now - start as f64 - self.paused_total - in_pause).max(0.0)
    }

    pub fn pause(&mut self, now: f64) {
        self.paused_since.get_or_insert(now);
    }

    pub fn resume(&mut self, now: f64) {
        if let Some(since) = self.paused_since.take() {
            self.paused_total += (now - since).max(0.0);
        }
    }
}

/// The clock; a missing or unreadable file means nothing paused, no auto-stop.
pub fn read(path: &Path) -> Clock {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Write atomically: the timer polls this file.
pub fn write(path: &Path, clock: &Clock) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string(clock)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).context("replacing the clock file")
}

#[derive(Debug, PartialEq, Eq)]
pub enum Timer {
    Wait,
    Stop,
    /// The recording is gone or auto-stop was cancelled.
    GiveUp,
}

/// What the auto-stop timer does next. `state` is the live recording (if any),
/// `pid`/`start` identify the one the timer was started for.
pub fn timer_decision(
    state: Option<&State>,
    clock: &Clock,
    pid: u32,
    start: u64,
    now: f64,
) -> Timer {
    if !super::same_recording(state, pid, start) {
        return Timer::GiveUp;
    }
    match clock.stop_after {
        None => Timer::GiveUp,
        Some(limit) if clock.active_secs(start, now) >= limit => Timer::Stop,
        Some(_) => Timer::Wait,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State {
            pid: 7,
            comm: "gpu-screen-recorder".into(),
            backend: "gpu".into(),
            mode: "record".into(),
            file: "/v/a.mp4".into(),
            start: 1000,
            paused: false,
        }
    }

    #[test]
    fn active_time_running_paused_and_repeated() {
        let mut c = Clock::default();
        assert_eq!(c.active_secs(1000, 1010.0), 10.0);
        c.pause(1004.0);
        // frozen while paused
        assert_eq!(c.active_secs(1000, 1004.0), 4.0);
        assert_eq!(c.active_secs(1000, 1020.0), 4.0);
        c.resume(1020.0);
        assert_eq!(c.paused_total, 16.0);
        assert_eq!(c.active_secs(1000, 1025.0), 9.0);
        // a second pause adds up
        c.pause(1030.0);
        c.resume(1040.0);
        assert_eq!(c.paused_total, 26.0);
        assert_eq!(c.active_secs(1000, 1050.0), 24.0);
        // pausing twice or resuming when running changes nothing
        c.pause(1060.0);
        c.pause(1070.0);
        assert_eq!(c.paused_since, Some(1060.0));
        c.resume(1080.0);
        c.resume(1090.0);
        assert_eq!(c.paused_total, 46.0);
        // never negative
        assert_eq!(Clock::default().active_secs(1000, 990.0), 0.0);
    }

    #[test]
    fn json_round_trip_and_missing_file() {
        let dir = std::env::temp_dir().join(format!("noshot-test-clock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("noshot-record.json");
        // no file: zero paused time, no auto-stop
        assert_eq!(read(&p), Clock::default());
        let audio = Audio {
            live: true,
            sink_module: 5,
            mic_module: 6,
            desktop_module: 7,
            mic: true,
            desktop: false,
        };
        let c = Clock {
            paused_total: 2.5,
            paused_since: Some(1003.25),
            stop_after: Some(4.0),
            audio: Some(audio),
        };
        write(&p, &c).unwrap();
        assert_eq!(read(&p), c);
        assert!(!dir.join("noshot-record.json.tmp").exists());
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["paused_total"], 2.5);
        assert_eq!(v["stop_after"], 4.0);
        assert_eq!(v["audio"]["mic_module"], 6);
        assert_eq!(v["audio"]["desktop"], false);
        // null and absent fields
        std::fs::write(
            &p,
            r#"{"paused_total":1,"paused_since":null,"stop_after":null}"#,
        )
        .unwrap();
        assert_eq!(
            read(&p),
            Clock {
                paused_total: 1.0,
                ..Clock::default()
            }
        );
        std::fs::write(&p, "{}").unwrap();
        assert_eq!(read(&p), Clock::default());
        std::fs::write(&p, "garbage").unwrap();
        assert_eq!(read(&p), Clock::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn timer_decisions() {
        let s = state();
        let mut c = Clock {
            stop_after: Some(4.0),
            ..Clock::default()
        };
        assert_eq!(timer_decision(Some(&s), &c, 7, 1000, 1002.0), Timer::Wait);
        assert_eq!(timer_decision(Some(&s), &c, 7, 1000, 1004.0), Timer::Stop);
        // paused: the clock stands still, however long the wall clock runs
        c.pause(1003.0);
        assert_eq!(timer_decision(Some(&s), &c, 7, 1000, 1100.0), Timer::Wait);
        c.resume(1103.0);
        assert_eq!(timer_decision(Some(&s), &c, 7, 1000, 1103.5), Timer::Wait);
        assert_eq!(timer_decision(Some(&s), &c, 7, 1000, 1104.0), Timer::Stop);
        // someone raised or cancelled the limit
        c.stop_after = Some(60.0);
        assert_eq!(timer_decision(Some(&s), &c, 7, 1000, 1104.0), Timer::Wait);
        c.stop_after = None;
        assert_eq!(timer_decision(Some(&s), &c, 7, 1000, 1104.0), Timer::GiveUp);
        // the recording is gone, or another one took its place
        let c = Clock {
            stop_after: Some(1.0),
            ..Clock::default()
        };
        assert_eq!(timer_decision(None, &c, 7, 1000, 2000.0), Timer::GiveUp);
        assert_eq!(
            timer_decision(
                Some(&State {
                    start: 1500,
                    ..s.clone()
                }),
                &c,
                7,
                1000,
                2000.0
            ),
            Timer::GiveUp
        );
        assert_eq!(
            timer_decision(Some(&State { pid: 8, ..s }), &c, 7, 1000, 2000.0),
            Timer::GiveUp
        );
    }
}
