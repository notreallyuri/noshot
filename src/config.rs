//! User settings from `~/.config/nothings/noshot.toml`. Every key is
//! optional; the command line overrides whatever is set here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::paint::Color;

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
    pub search: Search,
    pub ocr: Ocr,
    pub style: Style,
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
    /// Tool that `region --edit` starts with.
    pub edit_tool: EditTool,
    /// Always start `region` in drawing mode, as with --edit.
    pub edit: bool,
}

impl Default for Region {
    fn default() -> Self {
        Self { instant: false, windows: true, edit_tool: EditTool::Pen, edit: false }
    }
}

#[derive(Debug, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum EditTool {
    Pen,
    Arrow,
    Rect,
    Marker,
    Pixelate,
}

impl EditTool {
    pub fn tool(self) -> crate::draw::Tool {
        use crate::draw::Tool;
        match self {
            EditTool::Pen => Tool::Pen,
            EditTool::Arrow => Tool::Arrow,
            EditTool::Rect => Tool::Rect,
            EditTool::Marker => Tool::Marker,
            EditTool::Pixelate => Tool::Pixelate,
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Capture {
    pub cursor: bool,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Search {
    /// Image hosts to try in order; the first to answer with a URL wins.
    pub hosts: Vec<Host>,
    /// The search engine's URL; the image URL is appended, percent-encoded.
    pub lens_url: String,
    /// Browser command (may carry arguments); empty means xdg-open.
    pub browser: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub url: String,
    /// Name of the form field carrying the file.
    pub field: String,
    /// Extra form fields sent along.
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

impl Default for Search {
    fn default() -> Self {
        let fields = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Self {
            hosts: vec![
                Host {
                    url: "https://litterbox.catbox.moe/resources/internals/api.php".into(),
                    field: "fileToUpload".into(),
                    fields: fields(&[("reqtype", "fileupload"), ("time", "24h")]),
                },
                Host {
                    url: "https://catbox.moe/user/api.php".into(),
                    field: "fileToUpload".into(),
                    fields: fields(&[("reqtype", "fileupload")]),
                },
            ],
            lens_url: "https://lens.google.com/uploadbyurl?url=".into(),
            browser: String::new(),
        }
    }
}

/// Text recognition (the Text action).
#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Ocr {
    /// Where the OCR models are kept; empty means `$XDG_CACHE_HOME/noshot`
    /// (`~/.cache/noshot`). They are downloaded there on first use.
    pub models_dir: String,
}

/// How the overlay looks. Colours are `"#rrggbb"` or `"#rrggbbaa"`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Style {
    /// Active tool, the default button, pressed states.
    pub accent: Color,
    /// Background of the label, toolbar, action bar and tooltips.
    pub panel: Color,
    /// Thin line just inside a panel's edge.
    pub panel_border: Color,
    pub text: Color,
    /// Secondary text and disabled icons.
    pub text_dim: Color,
    /// Highlight of the button under the pointer.
    pub hover: Color,
    /// Outline of the selection.
    pub selection_border: Color,
    /// How dark everything outside the selection gets, 0 (not at all) to 1 (black).
    pub dim: f32,
    /// Corner radius of panels, in logical px.
    pub radius: f32,
    /// A fontconfig pattern, passed to `fc-match`.
    pub font: String,
    /// In logical px.
    pub font_size: f32,
    /// Soft drop shadows under panels.
    pub shadow: bool,
    /// Draw the resize circles on the selection's corners and edges.
    pub handles: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            accent: Color(10, 132, 255, 255),
            panel: Color(28, 28, 32, 235),
            panel_border: Color(255, 255, 255, 36),
            text: Color(245, 245, 247, 255),
            text_dim: Color(245, 245, 247, 150),
            hover: Color(255, 255, 255, 30),
            selection_border: Color(255, 255, 255, 255),
            dim: 0.4,
            radius: 10.0,
            font: "sans-serif:weight=medium".into(),
            font_size: 13.0,
            shadow: true,
            handles: false,
        }
    }
}

impl Style {
    fn validate(&self) -> Result<()> {
        anyhow::ensure!((0.0..=1.0).contains(&self.dim), "style.dim must be between 0 and 1, not {}", self.dim);
        anyhow::ensure!((0.0..=40.0).contains(&self.radius), "style.radius must be between 0 and 40, not {}", self.radius);
        anyhow::ensure!(
            (6.0..=48.0).contains(&self.font_size),
            "style.font_size must be between 6 and 48, not {}",
            self.font_size
        );
        Ok(())
    }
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
        Ok(text) => {
            let cfg: Config = toml::from_str(&text).with_context(|| format!("reading {}", path.display()))?;
            cfg.style.validate().with_context(|| format!("reading {}", path.display()))?;
            Ok(cfg)
        }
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
    fn style_overrides_and_errors() {
        let c: Config = toml::from_str("[style]\naccent = \"#ff0000\"\nshadow = false\n").unwrap();
        assert_eq!(c.style.accent, Color(255, 0, 0, 255));
        assert!(!c.style.shadow);
        assert_eq!(c.style.radius, Style::default().radius);
        let e = toml::from_str::<Config>("[style]\naccent = \"red\"\n").unwrap_err().to_string();
        assert!(e.contains("#rrggbb"), "{e}");
        assert!(Style { dim: 2.0, ..Style::default() }.validate().is_err());
        assert!(Style::default().validate().is_ok());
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
