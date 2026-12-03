//! Asking Hyprland things over its IPC socket, no hyprctl process needed.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

fn socket() -> Result<PathBuf> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").context("not running under Hyprland")?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(runtime).join("hypr").join(sig).join(".socket.sock"))
}

fn request(cmd: &str) -> Result<String> {
    let mut stream = UnixStream::connect(socket()?).context("connecting to the Hyprland socket")?;
    stream.write_all(cmd.as_bytes())?;
    let mut out = String::new();
    stream.read_to_string(&mut out)?;
    Ok(out)
}

#[derive(Deserialize)]
struct Monitor {
    name: String,
    focused: bool,
}

/// Name of the monitor that has focus, e.g. "DP-1".
pub fn focused_monitor() -> Result<String> {
    let monitors: Vec<Monitor> = serde_json::from_str(&request("j/monitors")?)?;
    monitors
        .into_iter()
        .find(|m| m.focused)
        .map(|m| m.name)
        .ok_or_else(|| anyhow!("Hyprland reports no focused monitor"))
}
