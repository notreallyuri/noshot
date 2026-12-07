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
    pub record: Record,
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
        Self {
            instant: false,
            windows: true,
            edit_tool: EditTool::Pen,
            edit: false,
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum EditTool {
    Pen,
    Arrow,
    Rect,
    Ellipse,
    Triangle,
    Text,
    Step,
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
            EditTool::Ellipse => Tool::Ellipse,
            EditTool::Triangle => Tool::Triangle,
            EditTool::Text => Tool::Text,
            EditTool::Step => Tool::Step,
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
        let fields = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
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

/// Screen recording (`record`, driven by gpu-screen-recorder).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Record {
    pub dir: String,
    pub name_format: String,
    pub fps: u32,
    /// One of `CODECS`.
    pub codec: String,
    /// One of `QUALITIES`.
    pub quality: String,
    /// One of `AUDIO_CODECS`.
    pub audio_codec: String,
    pub cursor: bool,
    /// Record the desktop's sound by default.
    pub audio: bool,
    /// Record the microphone by default.
    pub mic: bool,
    pub audio_device: String,
    pub mic_device: String,
    /// Replay buffer length in seconds (`replay`, `--seconds` for one run).
    pub replay_seconds: u32,
    pub replay_storage: ReplayStorage,
    /// Where `replay_storage = "disk"` keeps its buffer; clips are moved into `dir`.
    /// Empty: the same as `dir`. Ignored with `ram`.
    pub replay_buffer_dir: String,
    /// What a plain `record` captures.
    pub target: RecordTarget,
    /// What `replay` captures: "focused", "pick" or a monitor name.
    pub replay_target: String,
    /// Replay-only overrides of the keys of the same name without `replay_`;
    /// unset means the replay buffer uses the normal value (`Record::for_replay`).
    pub replay_fps: Option<u32>,
    pub replay_quality: Option<String>,
    pub replay_codec: Option<String>,
    pub replay_audio_codec: Option<String>,
    pub replay_cursor: Option<bool>,
    pub replay_audio: Option<bool>,
    pub replay_mic: Option<bool>,
    pub replay_audio_device: Option<String>,
    pub replay_mic_device: Option<String>,
    /// Remember the picker's choice and skip the dialog next time.
    pub portal_restore: bool,
    /// The recorder program.
    pub binary: String,
    /// A plain `record` opens the options menu before the picker.
    pub menu: bool,
    /// Stop on its own after this many seconds; 0 means never.
    pub duration: u32,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReplayStorage {
    Ram,
    Disk,
}

impl ReplayStorage {
    /// The value of gsr's `-replay-storage`.
    pub fn as_str(self) -> &'static str {
        match self {
            ReplayStorage::Ram => "ram",
            ReplayStorage::Disk => "disk",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RecordTarget {
    /// The desktop portal's picker: a screen or a window.
    Pick,
    /// The focused monitor, no dialog.
    Focused,
}

pub const CODECS: &[&str] = &[
    "h264",
    "hevc",
    "av1",
    "vp9",
    "hevc_10bit",
    "av1_10bit",
    "hevc_hdr",
    "av1_hdr",
];
pub const QUALITIES: &[&str] = &["medium", "high", "very_high", "ultra"];
pub const AUDIO_CODECS: &[&str] = &["aac", "opus"];

impl Default for Record {
    fn default() -> Self {
        Self {
            dir: "~/Videos/Recordings".into(),
            name_format: "%Y-%m-%d_%H-%M-%S".into(),
            fps: 60,
            codec: "h264".into(),
            quality: "very_high".into(),
            audio_codec: "aac".into(),
            cursor: true,
            audio: false,
            mic: false,
            audio_device: "default_output".into(),
            mic_device: "default_input".into(),
            replay_seconds: 30,
            replay_storage: ReplayStorage::Ram,
            replay_buffer_dir: String::new(),
            target: RecordTarget::Pick,
            replay_target: "focused".into(),
            replay_fps: None,
            replay_quality: None,
            replay_codec: None,
            replay_audio_codec: None,
            replay_cursor: None,
            replay_audio: None,
            replay_mic: None,
            replay_audio_device: None,
            replay_mic_device: None,
            portal_restore: false,
            binary: "gpu-screen-recorder".into(),
            menu: true,
            duration: 0,
        }
    }
}

/// `value` must be one of `allowed`.
pub fn one_of(what: &str, value: &str, allowed: &[&str]) -> Result<()> {
    anyhow::ensure!(
        allowed.contains(&value),
        "{what} must be one of {}, not {value:?}",
        allowed.join(", ")
    );
    Ok(())
}

pub fn check_fps(fps: u32) -> Result<()> {
    anyhow::ensure!(
        (1..=240).contains(&fps),
        "fps must be between 1 and 240, not {fps}"
    );
    Ok(())
}

impl Record {
    /// The settings the replay buffer records with: the normal ones, with every
    /// set `replay_*` override on top. Command-line flags apply after this.
    pub fn for_replay(&self) -> Record {
        let r = self.clone();
        Record {
            fps: r.replay_fps.unwrap_or(r.fps),
            quality: r.replay_quality.clone().unwrap_or(r.quality),
            codec: r.replay_codec.clone().unwrap_or(r.codec),
            audio_codec: r.replay_audio_codec.clone().unwrap_or(r.audio_codec),
            cursor: r.replay_cursor.unwrap_or(r.cursor),
            audio: r.replay_audio.unwrap_or(r.audio),
            mic: r.replay_mic.unwrap_or(r.mic),
            audio_device: r.replay_audio_device.clone().unwrap_or(r.audio_device),
            mic_device: r.replay_mic_device.clone().unwrap_or(r.mic_device),
            ..r
        }
    }

    pub fn validate(&self) -> Result<()> {
        one_of("record.codec", &self.codec, CODECS)?;
        one_of("record.quality", &self.quality, QUALITIES)?;
        one_of("record.audio_codec", &self.audio_codec, AUDIO_CODECS)?;
        check_fps(self.fps).context("record.fps")?;
        if let Some(v) = &self.replay_codec {
            one_of("record.replay_codec", v, CODECS)?;
        }
        if let Some(v) = &self.replay_quality {
            one_of("record.replay_quality", v, QUALITIES)?;
        }
        if let Some(v) = &self.replay_audio_codec {
            one_of("record.replay_audio_codec", v, AUDIO_CODECS)?;
        }
        if let Some(v) = self.replay_fps {
            check_fps(v).context("record.replay_fps")?;
        }
        anyhow::ensure!(
            (2..=86400).contains(&self.replay_seconds),
            "record.replay_seconds must be between 2 and 86400, not {}",
            self.replay_seconds
        );
        let buf = self.replay_buffer_dir.trim();
        anyhow::ensure!(
            buf.is_empty() || buf.starts_with('/') || buf.starts_with("~/"),
            "record.replay_buffer_dir must be empty, an absolute path or start with ~/, not {buf:?}"
        );
        anyhow::ensure!(
            self.duration <= 86400,
            "record.duration must be at most 86400 seconds, not {}",
            self.duration
        );
        anyhow::ensure!(
            !self.replay_target.trim().is_empty(),
            "record.replay_target must be \"focused\", \"pick\" or a monitor name"
        );
        anyhow::ensure!(!self.binary.is_empty(), "record.binary must not be empty");
        Ok(())
    }
}

/// How the overlay looks. Colours are `"#rrggbb"` or `"#rrggbbaa"`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Style {
    /// Colour palette to follow: "" (none), "noctalia", or a palette JSON path.
    /// Explicit colour keys in `[style]` still win.
    pub theme: String,
    /// "dark" or "light": which half of the palette file to use.
    pub theme_mode: String,
    /// Active tool, the default button, pressed states.
    pub accent: Color,
    /// Text and icons drawn on accent-filled buttons.
    pub on_accent: Color,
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
    /// Background opacity of the recording menus' panels (Hub, strip, lists,
    /// hint pill), 0 to 1. Replaces the alpha of `panel` for those surfaces.
    pub menu_opacity: f32,
    /// Corner radius of panels (label, toolbar, bars, menus, tooltips), in logical px.
    pub panel_radius: f32,
    /// Corner radius of items inside panels (buttons, toggles, chips, keycaps), in logical px.
    pub radius: f32,
    /// A fontconfig pattern, passed to `fc-match`.
    pub font: String,
    /// In logical px.
    pub font_size: f32,
    /// Soft drop shadows under panels.
    pub shadow: bool,
    /// Draw the resize circles on the selection's corners and edges.
    pub handles: bool,
    /// The record button of the recording menu.
    pub record: Color,
    /// The 5 annotation colours (keys 1-5).
    pub palette: [Color; 5],
}

impl Default for Style {
    fn default() -> Self {
        Self {
            theme: String::new(),
            theme_mode: "dark".into(),
            accent: Color(10, 132, 255, 255),
            on_accent: Color(245, 245, 247, 255),
            panel: Color(28, 28, 32, 235),
            panel_border: Color(255, 255, 255, 36),
            text: Color(245, 245, 247, 255),
            text_dim: Color(245, 245, 247, 150),
            hover: Color(255, 255, 255, 30),
            selection_border: Color(255, 255, 255, 255),
            dim: 0.4,
            menu_opacity: 0.97,
            panel_radius: 10.0,
            radius: 6.0,
            font: "sans-serif:weight=medium".into(),
            font_size: 13.0,
            shadow: true,
            handles: false,
            record: Color(255, 69, 58, 255),
            palette: crate::draw::PALETTE,
        }
    }
}

impl Style {
    /// The style for the recording menus: `panel` with its alpha replaced by `menu_opacity`.
    pub fn for_menus(&self) -> Style {
        let mut s = self.clone();
        s.panel.3 = (self.menu_opacity * 255.0).round().clamp(0.0, 255.0) as u8;
        s
    }

    fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            matches!(self.theme_mode.as_str(), "dark" | "light"),
            "style.theme_mode must be \"dark\" or \"light\", not {:?}",
            self.theme_mode
        );
        anyhow::ensure!(
            (0.0..=1.0).contains(&self.dim),
            "style.dim must be between 0 and 1, not {}",
            self.dim
        );
        anyhow::ensure!(
            (0.0..=1.0).contains(&self.menu_opacity),
            "style.menu_opacity must be between 0 and 1, not {}",
            self.menu_opacity
        );
        anyhow::ensure!(
            (0.0..=40.0).contains(&self.panel_radius),
            "style.panel_radius must be between 0 and 40, not {}",
            self.panel_radius
        );
        anyhow::ensure!(
            (0.0..=40.0).contains(&self.radius),
            "style.radius must be between 0 and 40, not {}",
            self.radius
        );
        anyhow::ensure!(
            (6.0..=48.0).contains(&self.font_size),
            "style.font_size must be between 6 and 48, not {}",
            self.font_size
        );
        Ok(())
    }
}

/// Colours a palette supplies; `None` leaves the style's colour alone.
#[derive(Debug, Default, PartialEq, Clone, Copy)]
pub struct ThemeColors {
    pub accent: Option<Color>,
    pub on_accent: Option<Color>,
    pub panel: Option<Color>,
    pub panel_border: Option<Color>,
    pub text: Option<Color>,
    pub text_dim: Option<Color>,
    pub hover: Option<Color>,
    pub selection_border: Option<Color>,
    pub record: Option<Color>,
}

#[derive(Debug, PartialEq)]
pub enum ThemeSource {
    /// Community palette with this name (as written in settings.toml).
    Community(String),
    /// A source whose palette is not on disk.
    Other(String),
}

/// Which palette Noctalia is using, from the text of its `settings.toml`.
pub fn noctalia_source(settings: &str) -> Result<ThemeSource> {
    let t: toml::Table = toml::from_str(settings).context("parsing settings.toml")?;
    let theme = t.get("theme").and_then(|v| v.as_table());
    let get = |k: &str| theme.and_then(|t| t.get(k)).and_then(|v| v.as_str());
    let source = get("source").unwrap_or("");
    if source == "community" {
        match get("community_palette").filter(|n| !n.is_empty()) {
            Some(n) => Ok(ThemeSource::Community(n.to_string())),
            None => anyhow::bail!("theme.community_palette is not set"),
        }
    } else {
        Ok(ThemeSource::Other(source.to_string()))
    }
}

/// File name Noctalia stores a community palette under: everything outside
/// `[A-Za-z0-9._-]` is `%XX` encoded.
pub fn palette_file_name(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out.push_str(".json");
    out
}

/// Map a palette JSON (`dark` / `light` object) onto style colours.
pub fn palette_colors(json: &str, mode: &str) -> Result<ThemeColors> {
    let v: serde_json::Value = serde_json::from_str(json).context("parsing palette JSON")?;
    let obj = v
        .get(mode)
        .and_then(|m| m.as_object())
        .with_context(|| format!("palette has no {mode:?} object"))?;
    let get = |k: &str, alpha: Option<u8>| {
        let c = Color::parse(obj.get(k)?.as_str()?).ok()?;
        Some(alpha.map_or(c, |a| Color(c.0, c.1, c.2, a)))
    };
    Ok(ThemeColors {
        accent: get("primary", None),
        on_accent: get("on_primary", None),
        panel: get("surface", None),
        panel_border: get("outline_variant", Some(0x80)),
        text: get("on_surface", None),
        text_dim: get("on_surface_variant", Some(0x96)),
        hover: get("on_surface", Some(0x1e)),
        selection_border: get("secondary", None),
        record: get("error", None),
    })
}

impl Style {
    /// Apply theme colours to every colour the user did not write in `[style]`
    /// (`explicit` holds the keys that were written).
    pub fn apply_theme(&mut self, t: &ThemeColors, explicit: &[String]) {
        let set = |dst: &mut Color, key: &str, v: Option<Color>| {
            if let (Some(c), false) = (v, explicit.iter().any(|k| k == key)) {
                *dst = c;
            }
        };
        set(&mut self.accent, "accent", t.accent);
        set(&mut self.on_accent, "on_accent", t.on_accent);
        set(&mut self.panel, "panel", t.panel);
        set(&mut self.panel_border, "panel_border", t.panel_border);
        set(&mut self.text, "text", t.text);
        set(&mut self.text_dim, "text_dim", t.text_dim);
        set(&mut self.hover, "hover", t.hover);
        set(&mut self.selection_border, "selection_border", t.selection_border);
        set(&mut self.record, "record", t.record);
    }

    /// Read the theme named by `self.theme` (if any) and apply it. Problems are
    /// warned about once and leave the colours as they are.
    pub fn resolve_theme(&mut self, explicit: &[String]) {
        if self.theme.is_empty() {
            return;
        }
        match self.read_theme() {
            Ok(Some(t)) => self.apply_theme(&t, explicit),
            Ok(None) => {}
            Err(e) => eprintln!("noshot: theme ignored: {e:#}"),
        }
    }

    fn read_theme(&self) -> Result<Option<ThemeColors>> {
        let read = |p: &Path| {
            std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))
        };
        let path = if self.theme == "noctalia" {
            let state = std::env::var_os("XDG_STATE_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state"))
                })
                .context("no state directory")?
                .join("noctalia");
            let settings = state.join("settings.toml");
            match noctalia_source(&read(&settings)?)
                .with_context(|| format!("in {}", settings.display()))?
            {
                ThemeSource::Community(n) => state
                    .join("community-palettes")
                    .join(palette_file_name(&n)),
                ThemeSource::Other(s) => {
                    eprintln!(
                        "noshot: Noctalia palette source {s:?} is not on disk; using the default colours"
                    );
                    return Ok(None);
                }
            }
        } else {
            expand(&self.theme)
        };
        let text = read(&path)?;
        palette_colors(&text, &self.theme_mode)
            .with_context(|| format!("in {}", path.display()))
            .map(Some)
    }
}

impl Default for Actions {
    fn default() -> Self {
        Self {
            default: vec![Act::Copy, Act::Save],
        }
    }
}

impl Default for Save {
    fn default() -> Self {
        Self {
            dir: "~/Pictures/Screenshots".into(),
            name_format: "%Y-%m-%d_%H-%M-%S".into(),
            mode: SaveMode::Auto,
        }
    }
}

impl Default for Notify {
    fn default() -> Self {
        Self {
            on_save: true,
            on_copy: false,
            errors: true,
        }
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
            let mut cfg: Config =
                toml::from_str(&text).with_context(|| format!("reading {}", path.display()))?;
            cfg.record
                .validate()
                .with_context(|| format!("reading {}", path.display()))?;
            cfg.style
                .validate()
                .with_context(|| format!("reading {}", path.display()))?;
            let explicit: Vec<String> = toml::from_str::<toml::Table>(&text)
                .ok()
                .and_then(|t| match t.get("style") {
                    Some(toml::Value::Table(s)) => Some(s.keys().cloned().collect()),
                    _ => None,
                })
                .unwrap_or_default();
            cfg.style.resolve_theme(&explicit);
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

    const PAL: &str = r##"{"version":2,"dark":{"primary":"#9B8BC1","on_primary":"#15131B","secondary":"#7866A3","error":"#B87A87","surface":"#15131B","on_surface":"#BFB3DB","on_surface_variant":"#CCCCCC","outline_variant":"#463D5C","extra":1},"light":{"primary":"#112233"}}"##;

    #[test]
    fn theme_mapping_and_alpha() {
        let t = palette_colors(PAL, "dark").unwrap();
        assert_eq!(t.accent, Some(Color(0x9B, 0x8B, 0xC1, 255)));
        assert_eq!(t.on_accent, Some(Color(0x15, 0x13, 0x1B, 255)));
        assert_eq!(t.panel, Some(Color(0x15, 0x13, 0x1B, 255)));
        assert_eq!(t.panel_border, Some(Color(0x46, 0x3D, 0x5C, 0x80)));
        assert_eq!(t.text, Some(Color(0xBF, 0xB3, 0xDB, 255)));
        assert_eq!(t.text_dim, Some(Color(0xCC, 0xCC, 0xCC, 0x96)));
        assert_eq!(t.hover, Some(Color(0xBF, 0xB3, 0xDB, 0x1e)));
        assert_eq!(t.selection_border, Some(Color(0x78, 0x66, 0xA3, 255)));
        assert_eq!(t.record, Some(Color(0xB8, 0x7A, 0x87, 255)));
    }

    #[test]
    fn theme_light_missing_keys_and_bad_json() {
        let t = palette_colors(PAL, "light").unwrap();
        assert_eq!(t.accent, Some(Color(0x11, 0x22, 0x33, 255)));
        assert_eq!(t.panel, None);
        let mut s = Style::default();
        s.apply_theme(&t, &[]);
        assert_eq!(s.panel, Style::default().panel);
        assert!(palette_colors("{nope", "dark").is_err());
        assert!(palette_colors(r#"{"dark":{}}"#, "light").is_err());
    }

    #[test]
    fn theme_explicit_beats_theme() {
        let t = palette_colors(PAL, "dark").unwrap();
        let mut s = Style {
            accent: Color(1, 2, 3, 255),
            ..Style::default()
        };
        s.apply_theme(&t, &["accent".to_string()]);
        assert_eq!(s.accent, Color(1, 2, 3, 255));
        assert_eq!(s.panel, Color(0x15, 0x13, 0x1B, 255));
    }

    #[test]
    fn on_accent_explicit_beats_theme_and_default_unchanged() {
        let t = palette_colors(PAL, "dark").unwrap();
        let mut s = Style {
            on_accent: Color(9, 9, 9, 255),
            ..Style::default()
        };
        s.apply_theme(&t, &["on_accent".to_string()]);
        assert_eq!(s.on_accent, Color(9, 9, 9, 255));
        let mut s = Style::default();
        s.apply_theme(&t, &[]);
        assert_eq!(s.on_accent, Color(0x15, 0x13, 0x1B, 255));
        assert_eq!(Style::default().on_accent, Style::default().text);
    }

    #[test]
    fn noctalia_settings_and_names() {
        let c = "[theme]\nsource = \"community\"\ncommunity_palette = \"Catppuccin Frappe Mauve\"\n";
        assert_eq!(
            noctalia_source(c).unwrap(),
            ThemeSource::Community("Catppuccin Frappe Mauve".into())
        );
        assert_eq!(
            palette_file_name("Catppuccin Frappe Mauve"),
            "Catppuccin%20Frappe%20Mauve.json"
        );
        assert_eq!(palette_file_name("a%b_c.d-é"), "a%25b_c.d-%C3%A9.json");
        assert_eq!(
            noctalia_source("[theme]\nsource = \"builtin\"\n").unwrap(),
            ThemeSource::Other("builtin".into())
        );
        assert!(noctalia_source("[theme\n").is_err());
    }

    #[test]
    fn theme_mode_validated() {
        let s = Style {
            theme_mode: "grey".into(),
            ..Style::default()
        };
        assert!(s.validate().is_err());
    }

    #[test]
    fn example_matches_defaults() {
        // the shipped example documents the defaults, so it must parse to them
        assert_eq!(
            toml::from_str::<Config>(EXAMPLE).unwrap(),
            Config::default()
        );
    }

    #[test]
    fn style_overrides_and_errors() {
        let c: Config = toml::from_str("[style]\naccent = \"#ff0000\"\nshadow = false\n").unwrap();
        assert_eq!(c.style.accent, Color(255, 0, 0, 255));
        assert!(!c.style.shadow);
        assert_eq!(c.style.radius, Style::default().radius);
        assert_eq!(c.style.panel_radius, Style::default().panel_radius);
        let e = toml::from_str::<Config>("[style]\naccent = \"red\"\n")
            .unwrap_err()
            .to_string();
        assert!(e.contains("#rrggbb"), "{e}");
        assert!(
            Style {
                dim: 2.0,
                ..Style::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Style {
                menu_opacity: 1.5,
                ..Style::default()
            }
            .validate()
            .is_err()
        );
        assert!(Style::default().validate().is_ok());
        assert_eq!(Style::default().for_menus().panel, Color(28, 28, 32, 247));
        assert_eq!(
            Style {
                menu_opacity: 0.5,
                ..Style::default()
            }
            .for_menus()
            .panel
            .3,
            128
        );
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let c: Config = toml::from_str("[save]\nmode = \"ask\"\n").unwrap();
        assert_eq!(c.save.mode, SaveMode::Ask);
        assert_eq!(c.save.dir, "~/Pictures/Screenshots");
        assert_eq!(c.actions.default, vec![Act::Copy, Act::Save]);
    }

    #[test]
    fn replay_buffer_dir_validation() {
        let with = |d: &str| Record {
            replay_buffer_dir: d.into(),
            ..Record::default()
        };
        for ok in ["", "/tmp/rb", "~/rb"] {
            assert!(with(ok).validate().is_ok(), "{ok}");
        }
        assert!(with("rb").validate().is_err());
        assert!(with("./rb").validate().is_err());
    }

    #[test]
    fn replay_overrides_inherit_or_override() {
        let base = Record::default();
        assert_eq!(base.for_replay(), base);
        let c: Config = toml::from_str(
            "[record]\nfps = 30\nreplay_fps = 15\nreplay_quality = \"medium\"\nreplay_codec = \"hevc\"\nreplay_audio_codec = \"opus\"\nreplay_cursor = false\nreplay_audio = true\nreplay_mic = true\nreplay_audio_device = \"a\"\nreplay_mic_device = \"m\"\n",
        )
        .unwrap();
        assert!(c.record.validate().is_ok());
        let r = c.record.for_replay();
        assert_eq!((r.fps, r.quality.as_str(), r.codec.as_str()), (15, "medium", "hevc"));
        assert_eq!(r.audio_codec, "opus");
        assert!(!r.cursor && r.audio && r.mic);
        assert_eq!((r.audio_device.as_str(), r.mic_device.as_str()), ("a", "m"));
        // the normal settings are untouched, and unset keys inherit
        assert_eq!(c.record.fps, 30);
        let c: Config = toml::from_str("[record]\nfps = 30\nreplay_audio = true\n").unwrap();
        let r = c.record.for_replay();
        assert_eq!((r.fps, r.quality.as_str(), r.cursor, r.audio), (30, "very_high", true, true));
    }

    #[test]
    fn replay_overrides_are_validated() {
        for bad in [
            "replay_fps = 0",
            "replay_fps = 999",
            "replay_quality = \"x\"",
            "replay_codec = \"x\"",
            "replay_audio_codec = \"x\"",
        ] {
            let c: Config = toml::from_str(&format!("[record]\n{bad}\n")).unwrap();
            assert!(c.record.validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn record_partial_table() {
        let c: Config =
            toml::from_str("[record]\nfps = 30\ntarget = \"focused\"\naudio = true\n").unwrap();
        assert_eq!(c.record.fps, 30);
        assert_eq!(c.record.target, RecordTarget::Focused);
        assert!(c.record.audio);
        assert_eq!(c.record.codec, "h264");
        assert_eq!(c.record.dir, "~/Videos/Recordings");
        assert!(c.record.validate().is_ok());
        assert!(
            Record {
                codec: "gif".into(),
                ..Record::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Record {
                fps: 0,
                ..Record::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Record {
                duration: 86401,
                ..Record::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Record {
                duration: 30,
                ..Record::default()
            }
            .validate()
            .is_ok()
        );
        assert!(toml::from_str::<Config>("[record]\ntarget = \"window\"\n").is_err());
        assert!(toml::from_str::<Config>("[record]\nfpss = 1\n").is_err());
    }

    #[test]
    fn typos_are_errors() {
        assert!(toml::from_str::<Config>("[save]\nmdoe = \"ask\"\n").is_err());
        assert!(toml::from_str::<Config>("[save]\nmode = \"sometimes\"\n").is_err());
    }

    #[test]
    fn custom_palette_and_step_tool_parse_and_validate() {
        let c: Config = toml::from_str(
            r##"
[region]
edit_tool = "step"

[style]
palette = ["#112233", "#445566", "#778899", "#aabbcc", "#ddeeff80"]
"##,
        )
        .unwrap();
        assert_eq!(c.region.edit_tool.tool(), crate::draw::Tool::Step);
        assert_eq!(c.style.palette[0], Color(0x11, 0x22, 0x33, 255));
        assert_eq!(c.style.palette[4], Color(0xdd, 0xee, 0xff, 0x80));

        assert!(
            toml::from_str::<Config>("[style]\npalette = [\"#112233\", \"#445566\"]\n").is_err()
        );
        assert!(
            toml::from_str::<Config>(
                "[style]\npalette = [\"bad\", \"#112233\", \"#112233\", \"#112233\", \"#112233\"]\n"
            )
            .is_err()
        );
    }
}
