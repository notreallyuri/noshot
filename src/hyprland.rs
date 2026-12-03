//! Asking Hyprland things over its IPC socket, no hyprctl process needed.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

use crate::image::Rect;

fn socket() -> Result<PathBuf> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").context("not running under Hyprland")?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(runtime)
        .join("hypr")
        .join(sig)
        .join(".socket.sock"))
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

#[derive(Deserialize)]
struct WorkspaceRef {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MonitorInfo {
    id: i64,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    scale: f64,
    transform: i32,
    active_workspace: WorkspaceRef,
    special_workspace: WorkspaceRef,
}

impl MonitorInfo {
    fn logical(&self) -> Rect {
        let (w, h) = if self.transform % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        let s = if self.scale > 0.0 { self.scale } else { 1.0 };
        Rect::new(
            self.x,
            self.y,
            (w as f64 / s).round() as i32,
            (h as f64 / s).round() as i32,
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Client {
    mapped: bool,
    hidden: bool,
    at: (i32, i32),
    size: (i32, i32),
    workspace: WorkspaceRef,
    monitor: i64,
    floating: bool,
    pinned: bool,
    fullscreen: i32,
    #[serde(rename = "focusHistoryID")]
    focus_history_id: i64,
}

/// Every monitor's rectangle in logical compositor coordinates.
pub fn monitors() -> Result<Vec<Rect>> {
    let monitors: Vec<MonitorInfo> = serde_json::from_str(&request("j/monitors")?)?;
    Ok(monitors.iter().map(MonitorInfo::logical).collect())
}

/// Every window that can be seen on some monitor, topmost first, clipped to
/// its monitor, in logical compositor coordinates.
pub fn windows() -> Result<Vec<Rect>> {
    let monitors: Vec<MonitorInfo> = serde_json::from_str(&request("j/monitors")?)?;
    let clients: Vec<Client> = serde_json::from_str(&request("j/clients")?)?;
    Ok(visible_windows(&monitors, clients))
}

/// Hyprland reports `visible: true` even for windows on workspaces nobody is
/// looking at, so visibility comes from each monitor's active and special
/// workspace instead. Stacking isn't reported either; this approximates it:
/// a shown special workspace covers the regular one, fullscreen covers tiled
/// and floating, floating (and pinned) covers tiled, and among equals the
/// more recently focused window is on top.
fn visible_windows(monitors: &[MonitorInfo], clients: Vec<Client>) -> Vec<Rect> {
    let mut shown: Vec<((bool, bool, bool, i64), Rect)> = clients
        .into_iter()
        .filter(|c| c.mapped && !c.hidden)
        .filter_map(|c| {
            let m = monitors.iter().find(|m| m.id == c.monitor)?;
            let special = !m.special_workspace.name.is_empty()
                && c.workspace.name == m.special_workspace.name;
            if !(special || c.pinned || c.workspace.name == m.active_workspace.name) {
                return None;
            }
            let rect = Rect::new(c.at.0, c.at.1, c.size.0, c.size.1).intersect(&m.logical())?;
            let on_top = c.floating || c.pinned;
            // `false` sorts first, so each flag says "not this"
            Some((
                (!special, c.fullscreen == 0, !on_top, c.focus_history_id),
                rect,
            ))
        })
        .collect();
    shown.sort_by_key(|(k, _)| *k);
    shown.into_iter().map(|(_, r)| r).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITORS: &str = r#"[
        {"id": 0, "x": 0, "y": 0, "width": 2560, "height": 1440, "scale": 1, "transform": 0,
         "activeWorkspace": {"name": "1"}, "specialWorkspace": {"name": "special:comm"}},
        {"id": 1, "x": 2560, "y": 180, "width": 3840, "height": 2160, "scale": 2, "transform": 0,
         "activeWorkspace": {"name": "4"}, "specialWorkspace": {"name": ""}}
    ]"#;

    fn client(
        ws: &str,
        monitor: i64,
        at: (i32, i32),
        size: (i32, i32),
        floating: bool,
        focus: i64,
    ) -> String {
        format!(
            r#"{{"mapped": true, "hidden": false, "at": [{}, {}], "size": [{}, {}], "workspace": {{"name": "{ws}"}},
                "monitor": {monitor}, "floating": {floating}, "pinned": false, "fullscreen": 0, "focusHistoryID": {focus}}}"#,
            at.0, at.1, size.0, size.1
        )
    }

    #[test]
    fn only_shown_workspaces_in_stacking_order() {
        let clients = [
            client("1", 0, (10, 40), (1200, 1380), false, 3), // tiled
            client("1", 0, (500, 500), (400, 300), true, 4),  // floating, above it
            client("special:comm", 0, (12, 46), (2536, 1382), false, 5), // special covers both
            client("3", 0, (17, 46), (2526, 1382), false, 0), // hidden workspace
            client("4", 1, (2572, 222), (2000, 1026), false, 1), // sticks out of its monitor
        ];
        let monitors: Vec<MonitorInfo> = serde_json::from_str(MONITORS).unwrap();
        let clients: Vec<Client> =
            serde_json::from_str(&format!("[{}]", clients.join(","))).unwrap();
        assert_eq!(
            visible_windows(&monitors, clients),
            vec![
                Rect::new(12, 46, 2536, 1382),
                Rect::new(500, 500, 400, 300),
                Rect::new(2572, 222, 1908, 1026), // focused more recently; another monitor anyway
                Rect::new(10, 40, 1200, 1380),
            ]
        );
    }
}
