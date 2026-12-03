//! User settings from `~/.config/nothings/noshot.toml`. Every key is
//! optional; the command line overrides whatever is set here.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

/// Shipped as documentation and printed by `--default-config`.
pub const EXAMPLE: &str = include_str!("../noshot.example.toml");

#[derive(Debug, Deserialize, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub actions: Actions,
    pub save: Save,
    pub notify: Notify,
    pub region: Region,
    pub capture: Capture,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Actions {
    /// What Enter / double-click do in `region`, and what `screen` and `all` do.
    pub default: Vec<Act>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Act {
    Copy,
    Save,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Save {
    pub dir: String,
    pub name_format: String,
    pub mode: SaveMode,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SaveMode {
    /// Write straight into `dir`.
    Auto,
    /// Open the desktop's save dialog, starting in `dir`.
    Ask,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Notify {
    /// After saving, with Open / Show in folder / Delete buttons.
    pub on_save: bool,
    /// After a copy that wasn't also saved.
    pub on_copy: bool,
    pub errors: bool,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Region {
    /// Finish as soon as the drag ends, skipping the editing step.
    pub instant: bool,
    /// Highlight the window under the pointer; a click takes it.
    pub windows: bool,
}

impl Default for Region {
    fn default() -> Self {
        Self { instant: false, windows: true }
    }
}

#[derive(Debug, Deserialize, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Capture {
    pub cursor: bool,
}

impl Default for Actions {
    fn default() -> Self {
        Self { default: vec![Act::Copy, Act::Save] }
    }
}

impl Default for Save {
    fn default() -> Self {
        Self { dir: "~/Pictures/Screenshots".into(), name_format: "%Y-%m-%d_%H-%M-%S".into(), mode: SaveMode::Auto }
    }
}

impl Default for Notify {
    fn default() -> Self {
        Self { on_save: true, on_copy: false, errors: true }
    }
}

/// `$XDG_CONFIG_HOME/nothings/noshot.toml`, next to the rest of the suite.
pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("nothings").join("noshot.toml"))
}

/// Read the config. A missing file means defaults; a broken one is an error,
/// so a typo doesn't silently fall back to behaviour nobody asked for.
pub fn load(path: Option<&Path>) -> Result<Config> {
    let explicit = path.is_some();
    let Some(path) = path.map(Path::to_path_buf).or_else(default_path) else {
        return Ok(Config::default());
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("reading {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !explicit => Ok(Config::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Expand a leading `~/`.
pub fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_matches_defaults() {
        // the shipped example documents the defaults, so it must parse to them
        assert_eq!(toml::from_str::<Config>(EXAMPLE).unwrap(), Config::default());
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let c: Config = toml::from_str("[save]\nmode = \"ask\"\n").unwrap();
        assert_eq!(c.save.mode, SaveMode::Ask);
        assert_eq!(c.save.dir, "~/Pictures/Screenshots");
        assert_eq!(c.actions.default, vec![Act::Copy, Act::Save]);
    }

    #[test]
    fn typos_are_errors() {
        assert!(toml::from_str::<Config>("[save]\nmdoe = \"ask\"\n").is_err());
        assert!(toml::from_str::<Config>("[save]\nmode = \"sometimes\"\n").is_err());
    }
}
