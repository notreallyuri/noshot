//! Audio routing for recordings, through noshot's own PipeWire nodes.
//!
//! gsr can't change its audio sources while recording, so every recording
//! records from one null sink, `noshot_rec`, fed by two loopbacks: the
//! microphone and the desktop sound (the default sink's monitor). Muting a
//! loopback's sink-input mutes that source in the recording only, never the
//! system microphone or the speakers. gsr records `noshot_rec.monitor`.
//!
//! All of it is `pactl` (pipewire-pulse): the command lines and the parsing of
//! its output are pure functions below, tested on sample text. The null sink
//! is not made the default sink, and nothing here changes a default.

use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use super::clock::Audio;

/// The null sink's name; leftovers are recognised by it.
pub const SINK: &str = "noshot_rec";
/// Loopback buffer, in ms: small enough that sound and picture stay in sync,
/// large enough not to crackle (30 ms ran clean on this machine's PipeWire).
pub const LATENCY_MS: u32 = 30;

/// What gsr is asked to record.
pub fn gsr_source() -> String {
    format!("device:{SINK}.monitor")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Mic,
    Desktop,
}

// ---------------------------------------------------------------- command lines

pub fn load_sink_args() -> Vec<String> {
    [
        "load-module",
        "module-null-sink",
        &format!("sink_name={SINK}"),
        "sink_properties=device.description='noshot recording'",
    ]
    .map(String::from)
    .to_vec()
}

pub fn load_loopback_args(source: &str) -> Vec<String> {
    [
        "load-module",
        "module-loopback",
        &format!("source={source}"),
        &format!("sink={SINK}"),
        &format!("latency_msec={LATENCY_MS}"),
        // nothing may pull a loopback away from its source or the recording sink
        "source_dont_move=true",
        "sink_dont_move=true",
    ]
    .map(String::from)
    .to_vec()
}

pub fn unload_args(module: u32) -> Vec<String> {
    vec!["unload-module".into(), module.to_string()]
}

pub fn mute_args(sink_input: u32, muted: bool) -> Vec<String> {
    vec![
        "set-sink-input-mute".into(),
        sink_input.to_string(),
        if muted { "1" } else { "0" }.into(),
    ]
}

/// The pulse source a configured gsr audio name stands for. `default_output`
/// is the default sink's monitor; app names can't be routed (None).
pub fn resolve_source(name: &str, default_sink: &str, default_source: &str) -> Option<String> {
    match name {
        "default_output" => Some(format!("{default_sink}.monitor")),
        "default_input" => Some(default_source.to_string()),
        n if n.starts_with("app:") || n.starts_with("app-inverse:") || n.contains('|') => None,
        n => Some(n.strip_prefix("device:").unwrap_or(n).to_string()),
    }
}

/// Module arguments are one space-separated string: names with spaces or
/// quotes would be split or misread.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '"')
}

// ---------------------------------------------------------------- parsing

#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub id: u32,
    pub name: String,
    pub args: String,
}

/// `pactl list short modules`: `id<TAB>name<TAB>arguments`. PipeWire's own
/// modules have multi-line arguments; lines that don't start with an id are
/// skipped.
pub fn parse_modules(text: &str) -> Vec<Module> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let id = f.next()?.trim().parse().ok()?;
            let name = f.next()?.trim().to_string();
            Some(Module {
                id,
                name,
                args: f.next().unwrap_or("").to_string(),
            })
        })
        .collect()
}

/// Modules left by an earlier run (a crash): loopbacks into our sink first,
/// then the sink, the order they must be unloaded in.
pub fn leftovers(modules: &[Module]) -> Vec<u32> {
    let has = |m: &Module, token: &str| m.args.split_whitespace().any(|a| a == token);
    let loops = modules
        .iter()
        .filter(|m| m.name == "module-loopback" && has(m, &format!("sink={SINK}")));
    let sinks = modules
        .iter()
        .filter(|m| m.name == "module-null-sink" && has(m, &format!("sink_name={SINK}")));
    loops.chain(sinks).map(|m| m.id).collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct SinkInput {
    pub id: u32,
    pub owner: Option<u32>,
    pub muted: bool,
}

/// `pactl list sink-inputs` (English, run with `LC_ALL=C`): blocks starting
/// `Sink Input #N`, with `Owner Module: M` (or `n/a`) and `Mute: yes|no`.
/// The short listing has no owner, which is what tells our loopbacks apart.
pub fn parse_sink_inputs(text: &str) -> Vec<SinkInput> {
    let mut out: Vec<SinkInput> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(id) = line.strip_prefix("Sink Input #") {
            if let Ok(id) = id.trim().parse() {
                out.push(SinkInput {
                    id,
                    owner: None,
                    muted: false,
                });
            }
        } else if let Some(last) = out.last_mut() {
            if let Some(v) = line.strip_prefix("Owner Module:") {
                last.owner = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("Mute:") {
                last.muted = v.trim() == "yes";
            }
        }
    }
    out
}

/// The module id `pactl load-module` prints.
pub fn parse_module_id(out: &str) -> Result<u32> {
    out.trim()
        .parse()
        .with_context(|| format!("pactl load-module printed {out:?}, not a module id"))
}

// ---------------------------------------------------------------- pactl

fn pactl(args: &[String]) -> Result<String> {
    let out = Command::new("pactl")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| anyhow!("running pactl: {e}"))?;
    if !out.status.success() {
        bail!(
            "pactl {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn pactl_str(args: &[&str]) -> Result<String> {
    pactl(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

/// Unload what an earlier run left (best effort).
pub fn unload_leftovers() {
    if let Ok(text) = pactl_str(&["list", "short", "modules"]) {
        for id in leftovers(&parse_modules(&text)) {
            let _ = pactl(&unload_args(id));
        }
    }
}

/// Build the routing: our sink, and a loopback each for the microphone and
/// the desktop sound, muted unless wanted. On any failure nothing stays loaded.
pub fn setup(mic_device: &str, desktop_device: &str, mic: bool, desktop: bool) -> Result<Audio> {
    let default_sink = pactl_str(&["get-default-sink"])?.trim().to_string();
    let default_source = pactl_str(&["get-default-source"])?.trim().to_string();
    let source = |device: &str| {
        resolve_source(device, &default_sink, &default_source)
            .filter(|s| plain_name(s))
            .ok_or_else(|| anyhow!("{device:?} can't be routed through a PipeWire source"))
    };
    let (mic_source, desktop_source) = (source(mic_device)?, source(desktop_device)?);
    unload_leftovers();

    let mut route = Audio {
        live: true,
        mic,
        desktop,
        ..Audio::default()
    };
    let built = (|| -> Result<()> {
        route.sink_module = parse_module_id(&pactl(&load_sink_args())?)?;
        route.mic_module = parse_module_id(&pactl(&load_loopback_args(&mic_source))?)?;
        route.desktop_module = parse_module_id(&pactl(&load_loopback_args(&desktop_source))?)?;
        for (which, on) in [(Which::Mic, mic), (Which::Desktop, desktop)] {
            if !on {
                set_mute(&route, which, true)?;
            }
        }
        Ok(())
    })();
    if let Err(e) = built {
        teardown(Some(&route));
        return Err(e);
    }
    Ok(route)
}

/// Mute or unmute one loopback's sink-input, and make sure it took. The input
/// appears a moment after the module loads, and a stream that has just been
/// created forgets a mute set in its first moments (found on this machine's
/// pipewire-pulse), so the state is read back and the command repeated until
/// it has held for two looks in a row.
pub fn set_mute(route: &Audio, which: Which, muted: bool) -> Result<()> {
    let module = match which {
        Which::Mic => route.mic_module,
        Which::Desktop => route.desktop_module,
    };
    let mut held = 0;
    for _ in 0..40 {
        let inputs = parse_sink_inputs(&pactl_str(&["list", "sink-inputs"])?);
        if let Some(i) = inputs.iter().find(|i| i.owner == Some(module)) {
            if i.muted == muted {
                held += 1;
                if held == 2 {
                    return Ok(());
                }
            } else {
                held = 0;
                pactl(&mute_args(i.id, muted))?;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("could not set the mute of the loopback (module {module})")
}

/// Whether a loopback is muted right now (for tests).
#[cfg(test)]
pub fn is_muted(route: &Audio, which: Which) -> Result<bool> {
    let module = match which {
        Which::Mic => route.mic_module,
        Which::Desktop => route.desktop_module,
    };
    let inputs = parse_sink_inputs(&pactl_str(&["list", "sink-inputs"])?);
    inputs
        .iter()
        .find(|i| i.owner == Some(module))
        .map(|i| i.muted)
        .ok_or_else(|| anyhow!("no sink-input for module {module}"))
}

/// Unload the modules of `route` (loopbacks before their sink), then anything
/// of ours still around. Call it once the recorder has exited.
pub fn teardown(route: Option<&Audio>) {
    if let Some(r) = route {
        for id in [r.desktop_module, r.mic_module, r.sink_module] {
            if id != 0 {
                let _ = pactl(&unload_args(id));
            }
        }
    }
    unload_leftovers();
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODULES: &str = "\
1\tlibpipewire-module-rt\t{
            nice.level    = -11
            rt.prio       = 88
        }\t
536870915\tmodule-stream-restore\t
536870916\tmodule-null-sink\tsink_name=noshot_rec sink_properties=device.description='noshot recording'\t
536870917\tmodule-loopback\tsource=alsa_input.usb-X.analog-stereo sink=noshot_rec latency_msec=30 source_dont_move=true sink_dont_move=true\t
536870918\tmodule-loopback\tsource=bluez_output.1.monitor sink=noshot_rec latency_msec=30\t
536870919\tmodule-loopback\tsource=a sink=other_sink\t
536870920\tmodule-null-sink\tsink_name=noshot_rec_not\t
";

    #[test]
    fn command_lines() {
        assert_eq!(
            load_sink_args(),
            [
                "load-module",
                "module-null-sink",
                "sink_name=noshot_rec",
                "sink_properties=device.description='noshot recording'"
            ]
        );
        assert_eq!(
            load_loopback_args("alsa_input.x"),
            [
                "load-module",
                "module-loopback",
                "source=alsa_input.x",
                "sink=noshot_rec",
                "latency_msec=30",
                "source_dont_move=true",
                "sink_dont_move=true"
            ]
        );
        assert_eq!(unload_args(7), ["unload-module", "7"]);
        assert_eq!(mute_args(2568, true), ["set-sink-input-mute", "2568", "1"]);
        assert_eq!(mute_args(2568, false), ["set-sink-input-mute", "2568", "0"]);
        assert_eq!(gsr_source(), "device:noshot_rec.monitor");
    }

    #[test]
    fn config_names_map_to_sources() {
        assert_eq!(
            resolve_source("default_output", "spk", "mic").as_deref(),
            Some("spk.monitor")
        );
        assert_eq!(
            resolve_source("default_input", "spk", "mic").as_deref(),
            Some("mic")
        );
        assert_eq!(
            resolve_source("device:foo.monitor", "spk", "mic").as_deref(),
            Some("foo.monitor")
        );
        assert_eq!(resolve_source("bar", "spk", "mic").as_deref(), Some("bar"));
        assert_eq!(resolve_source("app:firefox", "spk", "mic"), None);
        assert_eq!(resolve_source("app-inverse:x", "spk", "mic"), None);
        assert_eq!(
            resolve_source("default_output|default_input", "spk", "mic"),
            None
        );
        assert!(plain_name("alsa_input.usb-X.analog-stereo"));
        assert!(!plain_name("my mic") && !plain_name("it's") && !plain_name(""));
    }

    #[test]
    fn modules_are_parsed_and_leftovers_found() {
        let mods = parse_modules(MODULES);
        assert_eq!(mods.len(), 7);
        assert_eq!(
            mods[1],
            Module {
                id: 536870915,
                name: "module-stream-restore".into(),
                args: String::new()
            }
        );
        // loopbacks first, the sink last; other sinks and loopbacks are not ours
        assert_eq!(leftovers(&mods), [536870917, 536870918, 536870916]);
        assert!(leftovers(&parse_modules("")).is_empty());
        assert!(leftovers(&mods[..2]).is_empty());
    }

    const INPUTS: &str = "\
Sink Input #1093
\tDriver: PipeWire
\tOwner Module: n/a
\tClient: 110
\tSink: 2078
\tMute: no
\tProperties:
\t\tmedia.name = \"Mute: yes\"
Sink Input #2568
\tDriver: PipeWire
\tOwner Module: 536870917
\tClient: n/a
\tSink: 2561
\tMute: yes
Sink Input #2572
\tOwner Module: 536870918
\tMute: no
";

    #[test]
    fn sink_inputs_are_parsed_with_their_owner() {
        let inputs = parse_sink_inputs(INPUTS);
        assert_eq!(
            inputs,
            [
                SinkInput {
                    id: 1093,
                    owner: None,
                    muted: false
                },
                SinkInput {
                    id: 2568,
                    owner: Some(536870917),
                    muted: true
                },
                SinkInput {
                    id: 2572,
                    owner: Some(536870918),
                    muted: false
                },
            ]
        );
        assert!(parse_sink_inputs("").is_empty());
        assert!(parse_sink_inputs("Source Output #3\n\tMute: yes\n").is_empty());
    }

    /// Against the real PipeWire: set the routing up, mute and unmute through
    /// the function the strip uses, check the defaults stayed and everything
    /// is unloaded again.  cargo test routing_real -- --ignored
    #[test]
    #[ignore]
    fn routing_real() {
        let defaults = || {
            (
                pactl_str(&["get-default-sink"]).unwrap(),
                pactl_str(&["get-default-source"]).unwrap(),
            )
        };
        let before = defaults();
        let route = setup("default_input", "default_output", true, false).unwrap();
        assert!(route.live && route.sink_module != 0);
        assert_eq!(defaults(), before, "the default sink or source changed");
        let listed = parse_modules(&pactl_str(&["list", "short", "modules"]).unwrap());
        assert_eq!(leftovers(&listed).len(), 3);
        assert!(!is_muted(&route, Which::Mic).unwrap());
        assert!(is_muted(&route, Which::Desktop).unwrap());
        set_mute(&route, Which::Mic, true).unwrap();
        set_mute(&route, Which::Desktop, false).unwrap();
        assert!(is_muted(&route, Which::Mic).unwrap());
        assert!(!is_muted(&route, Which::Desktop).unwrap());
        teardown(Some(&route));
        let listed = parse_modules(&pactl_str(&["list", "short", "modules"]).unwrap());
        assert!(leftovers(&listed).is_empty());
        assert_eq!(defaults(), before);
    }

    #[test]
    fn module_ids() {
        assert_eq!(parse_module_id("536870916\n").unwrap(), 536870916);
        assert!(parse_module_id("Failure: Module initialization failed").is_err());
    }
}
