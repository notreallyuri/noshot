//! The record options menu, "the Hub": its values, layout, hit-testing,
//! keyboard focus and what clicks and keys do. Pure logic in logical px
//! relative to the menu's surface (the panel, room below it for the tallest
//! chip list, and a margin for shadows); `menu_wl.rs` shows and paints it.
//!
//! Layout: header ("New recording" and a close button), a body of three
//! columns (icon toggles, the record button, value chips) and a key-hint
//! line. A chip opens a list just below it.

use crate::config::{QUALITIES, Record};
use crate::ui::{Cursor, RectF};

/// Margin around the panel (and below the lists) for shadows, logical px.
pub const SHADOW: f64 = 32.0;
pub const PAD_X: f64 = 16.0;
pub const PAD_Y: f64 = 14.0;
const SECTION_GAP: f64 = 14.0;
pub const HEADER_H: f64 = 24.0;
pub const CLOSE: f64 = 24.0;
pub const TOGGLE: f64 = 36.0;
const TOGGLE_GAP: f64 = 8.0;
const COLUMN_GAP: f64 = 28.0;
pub const RECORD: f64 = 64.0;
const RECORD_GAP: f64 = 8.0;
pub const LABEL_H: f64 = 18.0;
pub const KEYCAP_H: f64 = 18.0;
const KEYCAP_MIN_W: f64 = 18.0;
const KEYCAP_PAD: f64 = 10.0;
const KEYCAP_GAP: f64 = 6.0;
pub const CHIP_H: f64 = 32.0;
const CHIP_GAP: f64 = 8.0;
const CHIP_PAD_L: f64 = 10.0;
const CHIP_PAD_R: f64 = 8.0;
const CHIP_INNER_GAP: f64 = 6.0;
pub const CHIP_ICON: f64 = 15.0;
pub const CHIP_CHEVRON: f64 = 13.0;
pub const HINT_H: f64 = 14.0;

// the chip lists
pub const LIST_PAD: f64 = 6.0;
pub const ROW_H: f64 = 30.0;
const LIST_GAP: f64 = 4.0;
const ROW_PAD_L: f64 = 8.0;
pub const CHECK: f64 = 14.0;
const ROW_TEXT_GAP: f64 = 8.0;
const ROW_PAD_R: f64 = 12.0;

// the footer's name + key for a hovered control
const TIP_GAP: f64 = 6.0;

// text sizes besides the base one (`[style] font_size`), logical px
pub const HEADER_PX: f64 = 12.0;
pub const HINT_PX: f64 = 11.0;
pub const KEY_PX: f64 = 11.0;

pub const TITLE: &str = "New recording";
pub const HINT: &str = "A M C toggle \u{b7} D F Q change \u{b7} Esc cancel";

const DURATIONS: [u32; 5] = [0, 10, 30, 60, 300];
const FPS: [u32; 2] = [30, 60];

/// What the user picked, applied on top of the `[record]` config.
#[derive(Debug, Clone, PartialEq)]
pub struct Choices {
    pub audio: bool,
    pub mic: bool,
    pub cursor: bool,
    /// Auto-stop in seconds, 0 = off.
    pub duration: u32,
    pub fps: u32,
    pub quality: String,
}

impl Choices {
    pub fn from_config(rec: &Record) -> Self {
        Self {
            audio: rec.audio,
            mic: rec.mic,
            cursor: rec.cursor,
            duration: rec.duration,
            fps: rec.fps,
            quality: rec.quality.clone(),
        }
    }

    /// The config with these choices on top.
    pub fn apply(&self, rec: &Record) -> Record {
        Record {
            audio: self.audio,
            mic: self.mic,
            cursor: self.cursor,
            duration: self.duration,
            fps: self.fps,
            quality: self.quality.clone(),
            ..rec.clone()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Audio,
    Mic,
    Cursor,
    Duration,
    Fps,
    Quality,
}

impl Field {
    pub const ALL: [Field; 6] = [
        Field::Audio,
        Field::Mic,
        Field::Cursor,
        Field::Duration,
        Field::Fps,
        Field::Quality,
    ];
    pub const TOGGLES: [Field; 3] = [Field::Audio, Field::Mic, Field::Cursor];
    pub const CHIPS: [Field; 3] = [Field::Duration, Field::Fps, Field::Quality];

    /// Its name, shown in the footer while hovered.
    pub fn label(self) -> &'static str {
        match self {
            Field::Audio => "Desktop audio",
            Field::Mic => "Microphone",
            Field::Cursor => "Cursor",
            Field::Duration => "Auto-stop",
            Field::Fps => "Frame rate",
            Field::Quality => "Quality",
        }
    }

    /// The key that changes it (toggles, or steps through the options).
    pub fn key(self) -> char {
        match self {
            Field::Audio => 'A',
            Field::Mic => 'M',
            Field::Cursor => 'C',
            Field::Duration => 'D',
            Field::Fps => 'F',
            Field::Quality => 'Q',
        }
    }

    fn index(self) -> usize {
        Field::ALL.iter().position(|&f| f == self).unwrap()
    }
}

/// Something that can be clicked or focused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Toggle(Field),
    Chip(Field),
    Record,
    Close,
    /// row `index` of the open chip list
    Option(usize),
}

/// Tab order.
const FOCUS_ORDER: [Target; 8] = [
    Target::Toggle(Field::Audio),
    Target::Toggle(Field::Mic),
    Target::Toggle(Field::Cursor),
    Target::Record,
    Target::Chip(Field::Duration),
    Target::Chip(Field::Fps),
    Target::Chip(Field::Quality),
    Target::Close,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// Where an arrow key moves the focus ring from `t`.
fn neighbour(t: Target, dir: Dir) -> Option<Target> {
    use Dir::*;
    use Field::*;
    use Target::*;
    Some(match (t, dir) {
        (Toggle(Audio), Down) => Toggle(Mic),
        (Toggle(Mic), Down) => Toggle(Cursor),
        (Toggle(Mic), Up) => Toggle(Audio),
        (Toggle(Cursor), Up) => Toggle(Mic),
        (Toggle(_), Right) => Record,
        (Record, Left) => Toggle(Mic),
        (Record, Right) => Chip(Fps),
        (Record, Up) => Close,
        (Chip(Duration), Down) => Chip(Fps),
        (Chip(Fps), Down) => Chip(Quality),
        (Chip(Fps), Up) => Chip(Duration),
        (Chip(Quality), Up) => Chip(Fps),
        (Chip(Duration), Up) => Close,
        (Chip(_), Left) => Record,
        (Close, Down) => Chip(Duration),
        (Close, Left) => Record,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Key {
    Enter,
    Escape,
    Space,
    Tab,
    /// Shift+Tab
    BackTab,
    Arrow(Dir),
    /// a letter, any case
    Char(char),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Record(Choices),
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChipLayout {
    pub field: Field,
    pub rect: RectF,
    pub icon: RectF,
    pub text: RectF,
    pub chevron: RectF,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// the whole surface
    pub size: (f64, f64),
    pub panel: RectF,
    pub header: RectF,
    pub close: RectF,
    pub toggles: Vec<(Field, RectF)>,
    /// the record button's bounding box (a circle)
    pub record: RectF,
    pub record_label: RectF,
    pub keycap: RectF,
    pub chips: Vec<ChipLayout>,
    pub hint: RectF,
}

/// An open chip list.
#[derive(Debug, Clone, PartialEq)]
pub struct ListLayout {
    pub field: Field,
    pub panel: RectF,
    pub rows: Vec<RectF>,
}

/// The key shown beside a control's name in the footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipKey {
    Char(char),
    Enter,
    Esc,
}

/// What replaces the footer's key hints while a control is hovered or
/// focused: its name and key, in the hint's row.
#[derive(Debug, Clone, PartialEq)]
pub struct Tip {
    pub name: &'static str,
    pub name_rect: RectF,
    pub key: TipKey,
    pub keycap: RectF,
}

pub struct Menu {
    choices: Choices,
    durations: Vec<u32>,
    fps: Vec<u32>,
    layout: Layout,
    /// widest option text per field, for the lists
    option_w: [f64; 6],
    /// width of each field's footer name and key; then the record button, the close button
    tip_w: [(f64, f64); 8],
    pub hover: Option<Target>,
    pub pressed: Option<Target>,
    /// the keyboard focus ring; None until the first navigation key
    pub focus: Option<Target>,
    /// the chip whose list is open, and its highlighted row
    pub open: Option<Field>,
    pub list_sel: usize,
    pub outcome: Option<Outcome>,
}

fn duration_label(secs: u32) -> String {
    match secs {
        0 => "Off".into(),
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s if s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s}s"),
    }
}

fn quality_label(q: &str) -> &'static str {
    match q {
        "medium" => "Medium",
        "high" => "High",
        "very_high" => "Very high",
        "ultra" => "Ultra",
        _ => "?",
    }
}

/// `base` plus `extra` if it is missing, ascending, so a configured 144 fps
/// or 45 s shows up as a choice too.
fn with_value(base: &[u32], extra: u32) -> Vec<u32> {
    let mut v = base.to_vec();
    if !v.contains(&extra) {
        v.push(extra);
        v.sort_unstable();
    }
    v
}

pub(super) fn inside(r: &RectF, (x, y): (f64, f64)) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h
}

pub(super) fn rect(x: f64, y: f64, w: f64, h: f64) -> RectF {
    RectF { x, y, w, h }
}

pub(super) fn keycap_w(measure: &dyn Fn(&str, f64) -> f64, key: &str) -> f64 {
    (measure(key, KEY_PX) + KEYCAP_PAD).ceil().max(KEYCAP_MIN_W)
}

impl Menu {
    /// `base_px` is the text size (`[style] font_size`); `measure` gives the
    /// width of a text at a size, in logical px.
    pub fn new(choices: Choices, base_px: f64, measure: &dyn Fn(&str, f64) -> f64) -> Self {
        let durations = with_value(&DURATIONS, choices.duration);
        let fps = with_value(&FPS, choices.fps);
        let mut menu = Self {
            choices,
            durations,
            fps,
            layout: Layout {
                size: (0.0, 0.0),
                panel: rect(0.0, 0.0, 0.0, 0.0),
                header: rect(0.0, 0.0, 0.0, 0.0),
                close: rect(0.0, 0.0, 0.0, 0.0),
                toggles: Vec::new(),
                record: rect(0.0, 0.0, 0.0, 0.0),
                record_label: rect(0.0, 0.0, 0.0, 0.0),
                keycap: rect(0.0, 0.0, 0.0, 0.0),
                chips: Vec::new(),
                hint: rect(0.0, 0.0, 0.0, 0.0),
            },
            option_w: [0.0; 6],
            tip_w: [(0.0, 0.0); 8],
            hover: None,
            pressed: None,
            focus: None,
            open: None,
            list_sel: 0,
            outcome: None,
        };
        for f in Field::ALL {
            menu.option_w[f.index()] = menu
                .options(f)
                .iter()
                .map(|o| measure(o, base_px))
                .fold(0.0, f64::max);
            menu.tip_w[f.index()] = (
                measure(f.label(), HINT_PX).ceil(),
                keycap_w(measure, &f.key().to_string()),
            );
        }
        menu.tip_w[6] = (
            measure("Record", HINT_PX).ceil(),
            keycap_w(measure, "\u{21b5}"),
        );
        menu.tip_w[7] = (measure("Cancel", HINT_PX).ceil(), keycap_w(measure, "Esc"));
        menu.layout = menu.compute_layout(base_px, measure);
        menu
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    #[cfg(test)]
    pub fn choices(&self) -> &Choices {
        &self.choices
    }

    /// The labels of a chip's options (a toggle has none).
    pub fn options(&self, field: Field) -> Vec<String> {
        match field {
            Field::Duration => self.durations.iter().map(|&d| duration_label(d)).collect(),
            Field::Fps => self.fps.iter().map(|f| format!("{f} fps")).collect(),
            Field::Quality => QUALITIES
                .iter()
                .map(|q| quality_label(q).to_string())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Whether a toggle is on.
    pub fn is_on(&self, field: Field) -> bool {
        match field {
            Field::Audio => self.choices.audio,
            Field::Mic => self.choices.mic,
            Field::Cursor => self.choices.cursor,
            _ => false,
        }
    }

    /// Index of the current option of a chip.
    pub fn selected(&self, field: Field) -> usize {
        let c = &self.choices;
        match field {
            Field::Duration => self
                .durations
                .iter()
                .position(|&d| d == c.duration)
                .unwrap_or(0),
            Field::Fps => self.fps.iter().position(|&f| f == c.fps).unwrap_or(0),
            Field::Quality => QUALITIES.iter().position(|q| *q == c.quality).unwrap_or(2),
            _ => 0,
        }
    }

    /// The text a chip shows.
    pub fn value_label(&self, field: Field) -> String {
        self.options(field).swap_remove(self.selected(field))
    }

    fn select(&mut self, field: Field, index: usize) {
        let c = &mut self.choices;
        match field {
            Field::Duration => c.duration = self.durations[index],
            Field::Fps => c.fps = self.fps[index],
            Field::Quality => c.quality = QUALITIES[index].to_string(),
            _ => {}
        }
    }

    /// The key's action: toggle, or step to the next option.
    fn step(&mut self, field: Field) {
        match field {
            Field::Audio => self.choices.audio = !self.choices.audio,
            Field::Mic => self.choices.mic = !self.choices.mic,
            Field::Cursor => self.choices.cursor = !self.choices.cursor,
            _ => {
                let n = self.options(field).len();
                self.select(field, (self.selected(field) + 1) % n);
            }
        }
    }

    fn compute_layout(&self, base_px: f64, measure: &dyn Fn(&str, f64) -> f64) -> Layout {
        // columns
        let chip_value_w = Field::CHIPS
            .iter()
            .map(|f| self.option_w[f.index()])
            .fold(0.0, f64::max);
        let chip_w = (CHIP_PAD_L
            + CHIP_ICON
            + CHIP_INNER_GAP
            + chip_value_w
            + CHIP_INNER_GAP
            + CHIP_CHEVRON
            + CHIP_PAD_R)
            .ceil();
        let label_w = measure("Record", base_px).ceil();
        let cap_w = keycap_w(measure, "\u{21b5}");
        let label_row_w = label_w + KEYCAP_GAP + cap_w;
        let centre_w = RECORD.max(label_row_w);

        let toggles_h = 3.0 * TOGGLE + 2.0 * TOGGLE_GAP;
        let chips_h = 3.0 * CHIP_H + 2.0 * CHIP_GAP;
        let centre_h = RECORD + RECORD_GAP + LABEL_H;
        let body_h = toggles_h.max(chips_h).max(centre_h);
        let body_w = TOGGLE + COLUMN_GAP + centre_w + COLUMN_GAP + chip_w;

        let header_w = measure(TITLE, HEADER_PX).ceil() + CLOSE;
        let hint_w = measure(HINT, HINT_PX).ceil();
        let panel_w = (body_w.max(hint_w).max(header_w) + 2.0 * PAD_X).ceil();
        let panel_h = PAD_Y + HEADER_H + SECTION_GAP + body_h + SECTION_GAP + HINT_H + PAD_Y;

        let (px, py) = (SHADOW, SHADOW);
        let right = px + panel_w - PAD_X;
        let mut y = py + PAD_Y;
        let header = rect(px + PAD_X, y, measure(TITLE, HEADER_PX).ceil(), HEADER_H);
        let close = rect(right - CLOSE, y, CLOSE, CLOSE);
        y += HEADER_H + SECTION_GAP;
        let body_y = y;
        let body_x = px + (panel_w - body_w) / 2.0;

        let col_y = |h: f64| body_y + (body_h - h) / 2.0;
        let toggles = Field::TOGGLES
            .iter()
            .enumerate()
            .map(|(i, &f)| {
                (
                    f,
                    rect(
                        body_x,
                        col_y(toggles_h) + i as f64 * (TOGGLE + TOGGLE_GAP),
                        TOGGLE,
                        TOGGLE,
                    ),
                )
            })
            .collect();

        let centre_x = body_x + TOGGLE + COLUMN_GAP;
        let centre_mid = centre_x + centre_w / 2.0;
        let cy0 = col_y(centre_h);
        let record = rect(centre_mid - RECORD / 2.0, cy0, RECORD, RECORD);
        let label_y = cy0 + RECORD + RECORD_GAP;
        let label_x = centre_mid - label_row_w / 2.0;
        let record_label = rect(label_x, label_y, label_w, LABEL_H);
        let keycap = rect(label_x + label_w + KEYCAP_GAP, label_y, cap_w, KEYCAP_H);

        let chips_x = centre_x + centre_w + COLUMN_GAP;
        let chips = Field::CHIPS
            .iter()
            .enumerate()
            .map(|(i, &field)| {
                let r = rect(
                    chips_x,
                    col_y(chips_h) + i as f64 * (CHIP_H + CHIP_GAP),
                    chip_w,
                    CHIP_H,
                );
                let icon = rect(
                    r.x + CHIP_PAD_L,
                    r.y + (CHIP_H - CHIP_ICON) / 2.0,
                    CHIP_ICON,
                    CHIP_ICON,
                );
                let chevron = rect(
                    r.x + r.w - CHIP_PAD_R - CHIP_CHEVRON,
                    r.y + (CHIP_H - CHIP_CHEVRON) / 2.0,
                    CHIP_CHEVRON,
                    CHIP_CHEVRON,
                );
                let tx = icon.x + CHIP_ICON + CHIP_INNER_GAP;
                let text = rect(tx, r.y, chevron.x - CHIP_INNER_GAP - tx, CHIP_H);
                ChipLayout {
                    field,
                    rect: r,
                    icon,
                    text,
                    chevron,
                }
            })
            .collect();
        y = body_y + body_h + SECTION_GAP;
        let hint = rect(px + PAD_X, y, hint_w, HINT_H);

        let mut layout = Layout {
            size: (panel_w + 2.0 * SHADOW, panel_h + 2.0 * SHADOW),
            panel: rect(px, py, panel_w, panel_h),
            header,
            close,
            toggles,
            record,
            record_label,
            keycap,
            chips,
            hint,
        };
        // room below for the tallest list, so it never needs a bigger surface
        let lowest = Field::CHIPS
            .iter()
            .map(|&f| self.list_in(&layout, f).panel)
            .map(|p| p.y + p.h)
            .fold(0.0, f64::max);
        layout.size.1 = layout.size.1.max(lowest + SHADOW);
        layout
    }

    fn list_in(&self, layout: &Layout, field: Field) -> ListLayout {
        let chip = layout
            .chips
            .iter()
            .find(|c| c.field == field)
            .expect("a chip")
            .rect;
        let n = self.options(field).len() as f64;
        let need = LIST_PAD * 2.0
            + ROW_PAD_L
            + CHECK
            + ROW_TEXT_GAP
            + self.option_w[field.index()].ceil()
            + ROW_PAD_R;
        let w = chip.w.max(need);
        let panel = rect(
            chip.x,
            chip.y + chip.h + LIST_GAP,
            w,
            2.0 * LIST_PAD + n * ROW_H,
        );
        let rows = (0..n as usize)
            .map(|i| {
                rect(
                    panel.x + LIST_PAD,
                    panel.y + LIST_PAD + i as f64 * ROW_H,
                    w - 2.0 * LIST_PAD,
                    ROW_H,
                )
            })
            .collect();
        ListLayout { field, panel, rows }
    }

    /// The open list's geometry.
    pub fn list(&self) -> Option<ListLayout> {
        self.open.map(|f| self.list_in(&self.layout, f))
    }

    /// The name and key that replace the footer hint: for the hovered control,
    /// else the keyboard-focused one (not while a chip list is open).
    pub fn tip(&self) -> Option<Tip> {
        if self.open.is_some() {
            return None;
        }
        let (name, key, w) = match self.hover.or(self.focus)? {
            Target::Toggle(f) | Target::Chip(f) => {
                (f.label(), TipKey::Char(f.key()), self.tip_w[f.index()])
            }
            Target::Record => ("Record", TipKey::Enter, self.tip_w[6]),
            Target::Close => ("Cancel", TipKey::Esc, self.tip_w[7]),
            Target::Option(_) => return None,
        };
        let h = self.layout.hint;
        Some(Tip {
            name,
            name_rect: rect(h.x, h.y, w.0, h.h),
            key,
            keycap: rect(
                h.x + w.0 + TIP_GAP,
                h.y + (h.h - KEYCAP_H) / 2.0,
                w.1,
                KEYCAP_H,
            ),
        })
    }

    fn in_list(&self, p: (f64, f64)) -> bool {
        self.list().is_some_and(|l| inside(&l.panel, p))
    }

    pub fn hit(&self, p: (f64, f64)) -> Option<Target> {
        if let Some(list) = self.list()
            && inside(&list.panel, p)
        {
            return list
                .rows
                .iter()
                .position(|r| inside(r, p))
                .map(Target::Option);
        }
        let l = &self.layout;
        let (cx, cy) = (l.record.x + RECORD / 2.0, l.record.y + RECORD / 2.0);
        if (p.0 - cx).hypot(p.1 - cy) <= RECORD / 2.0 {
            return Some(Target::Record);
        }
        if inside(&l.close, p) {
            return Some(Target::Close);
        }
        if let Some((f, _)) = l.toggles.iter().find(|(_, r)| inside(r, p)) {
            return Some(Target::Toggle(*f));
        }
        l.chips
            .iter()
            .find(|c| inside(&c.rect, p))
            .map(|c| Target::Chip(c.field))
    }

    pub fn cursor(&self) -> Cursor {
        if self.hover.is_some() {
            Cursor::Pointer
        } else {
            Cursor::Default
        }
    }

    pub fn motion(&mut self, p: (f64, f64)) {
        self.hover = self.hit(p);
        if let Some(Target::Option(i)) = self.hover {
            self.list_sel = i;
        }
    }

    pub fn leave(&mut self) {
        self.hover = None;
        self.pressed = None;
    }

    pub fn press(&mut self, p: (f64, f64)) {
        self.motion(p);
        self.focus = None;
        self.pressed = self.hover;
        // a click anywhere else closes an open list (and does nothing more)
        if self.open.is_some()
            && !matches!(self.hover, Some(Target::Option(_) | Target::Chip(_)))
            && !self.in_list(p)
        {
            self.open = None;
            self.pressed = None;
            self.hover = self.hit(p);
        }
    }

    /// Letting go on the control that was pressed activates it.
    pub fn release(&mut self, p: (f64, f64)) {
        let target = self.hit(p);
        let pressed = self.pressed.take();
        self.hover = target;
        if let Some(t) = target
            && Some(t) == pressed
        {
            self.activate(t);
        }
    }

    fn open_list(&mut self, field: Field) {
        self.open = Some(field);
        self.list_sel = self.selected(field);
    }

    fn activate(&mut self, target: Target) {
        match target {
            Target::Toggle(f) => self.step(f),
            Target::Chip(f) => {
                if self.open == Some(f) {
                    self.open = None;
                } else {
                    self.open_list(f);
                }
            }
            Target::Option(i) => {
                if let Some(f) = self.open.take() {
                    self.select(f, i);
                }
            }
            Target::Record => self.outcome = Some(Outcome::Record(self.choices.clone())),
            Target::Close => self.outcome = Some(Outcome::Cancel),
        }
    }

    #[cfg(test)]
    pub fn key(&mut self, key: Key) {
        self.key_with(key, false);
    }

    /// `modified`: Ctrl, Alt or Super is held. Then letters are not ours
    /// (Ctrl+C must not toggle the cursor); the other keys still work.
    pub fn key_with(&mut self, key: Key, modified: bool) {
        if let Some(field) = self.open {
            self.list_key(field, key);
            return;
        }
        match key {
            Key::Char(_) if modified => {}
            Key::Enter => match self.focus {
                Some(t) => self.activate(t),
                None => self.activate(Target::Record),
            },
            Key::Space => {
                if let Some(t) = self.focus {
                    self.activate(t);
                }
            }
            Key::Escape => self.activate(Target::Close),
            Key::Tab => self.tab(1),
            Key::BackTab => self.tab(-1),
            Key::Arrow(dir) => {
                self.focus = Some(match self.focus {
                    None => Target::Record,
                    Some(t) => neighbour(t, dir).unwrap_or(t),
                })
            }
            Key::Char(c) => {
                if let Some(field) = Field::ALL
                    .into_iter()
                    .find(|f| f.key().eq_ignore_ascii_case(&c))
                {
                    self.step(field);
                }
            }
        }
    }

    fn tab(&mut self, by: isize) {
        let n = FOCUS_ORDER.len() as isize;
        let i = match self
            .focus
            .and_then(|t| FOCUS_ORDER.iter().position(|&o| o == t))
        {
            Some(i) => (i as isize + by).rem_euclid(n),
            None if by > 0 => 0,
            None => n - 1,
        };
        self.focus = Some(FOCUS_ORDER[i as usize]);
    }

    /// Keys while a list is open: it is modal.
    fn list_key(&mut self, field: Field, key: Key) {
        let n = self.options(field).len();
        match key {
            Key::Escape => self.open = None,
            Key::Arrow(Dir::Up) => self.list_sel = (self.list_sel + n - 1) % n,
            Key::Arrow(Dir::Down) => self.list_sel = (self.list_sel + 1) % n,
            Key::Enter | Key::Space => self.activate(Target::Option(self.list_sel)),
            Key::Tab | Key::BackTab => self.open = None,
            _ => {}
        }
    }

    pub fn cancel(&mut self) {
        self.outcome.get_or_insert(Outcome::Cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(s: &str, px: f64) -> f64 {
        s.chars().count() as f64 * px * 0.55
    }

    fn menu() -> Menu {
        Menu::new(Choices::from_config(&Record::default()), 13.0, &measure)
    }

    fn centre(r: &RectF) -> (f64, f64) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    fn click(m: &mut Menu, p: (f64, f64)) {
        m.press(p);
        m.release(p);
    }

    fn toggle_rect(m: &Menu, f: Field) -> RectF {
        m.layout().toggles.iter().find(|t| t.0 == f).unwrap().1
    }

    fn chip(m: &Menu, f: Field) -> &ChipLayout {
        m.layout().chips.iter().find(|c| c.field == f).unwrap()
    }

    fn contains(outer: &RectF, r: &RectF) -> bool {
        r.x >= outer.x - 1e-9
            && r.y >= outer.y - 1e-9
            && r.x + r.w <= outer.x + outer.w + 1e-9
            && r.y + r.h <= outer.y + outer.h + 1e-9
    }

    fn overlap(a: &RectF, b: &RectF) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    }

    #[test]
    fn starts_from_the_config() {
        let rec = Record {
            audio: true,
            mic: false,
            cursor: false,
            duration: 30,
            fps: 30,
            quality: "high".into(),
            ..Record::default()
        };
        let m = Menu::new(Choices::from_config(&rec), 13.0, &measure);
        let c = m.choices();
        assert_eq!(
            (
                c.audio,
                c.mic,
                c.cursor,
                c.duration,
                c.fps,
                c.quality.as_str()
            ),
            (true, false, false, 30, 30, "high")
        );
        assert!(m.is_on(Field::Audio) && !m.is_on(Field::Mic) && !m.is_on(Field::Cursor));
        assert_eq!(m.selected(Field::Duration), 2);
        assert_eq!(m.selected(Field::Fps), 0);
        assert_eq!(m.selected(Field::Quality), 1);
        assert_eq!(
            (
                m.value_label(Field::Duration),
                m.value_label(Field::Fps),
                m.value_label(Field::Quality)
            ),
            ("30s".into(), "30 fps".into(), "High".into())
        );
        // defaults
        let d = menu();
        assert_eq!(d.choices(), &Choices::from_config(&Record::default()));
        assert_eq!(
            (
                d.value_label(Field::Duration),
                d.value_label(Field::Fps),
                d.value_label(Field::Quality)
            ),
            ("Off".into(), "60 fps".into(), "Very high".into())
        );
        assert_eq!(d.focus, None);
        assert_eq!(d.open, None);
    }

    #[test]
    fn unusual_config_values_become_choices() {
        let rec = Record {
            duration: 45,
            fps: 144,
            ..Record::default()
        };
        let m = Menu::new(Choices::from_config(&rec), 13.0, &measure);
        assert_eq!(
            m.options(Field::Duration),
            ["Off", "10s", "30s", "45s", "1 min", "5 min"]
        );
        assert_eq!(m.options(Field::Fps), ["30 fps", "60 fps", "144 fps"]);
        assert_eq!(m.choices().duration, 45);
        assert_eq!(
            m.options(Field::Quality),
            ["Medium", "High", "Very high", "Ultra"]
        );
    }

    #[test]
    fn layout_is_inside_the_panel_without_overlaps() {
        let m = menu();
        let l = m.layout();
        assert_eq!(l.panel.x, SHADOW);
        assert!(l.size.0 == l.panel.w + 2.0 * SHADOW && l.size.1 >= l.panel.h + 2.0 * SHADOW);
        let mut boxes = vec![
            l.header,
            l.close,
            l.record,
            l.record_label,
            l.keycap,
            l.hint,
        ];
        boxes.extend(l.toggles.iter().map(|t| t.1));
        for c in &l.chips {
            boxes.push(c.rect);
            for inner in [c.icon, c.text, c.chevron] {
                assert!(
                    contains(&c.rect, &inner),
                    "{inner:?} not in chip {:?}",
                    c.rect
                );
            }
            assert!(!overlap(&c.icon, &c.text) && !overlap(&c.text, &c.chevron));
        }
        for b in &boxes {
            assert!(contains(&l.panel, b), "{b:?} not in {:?}", l.panel);
        }
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                assert!(!overlap(a, b), "{a:?} overlaps {b:?}");
            }
        }
        // padding: left and right 16, top 14, bottom 14
        assert_eq!(l.header.x - l.panel.x, PAD_X);
        assert_eq!(l.panel.x + l.panel.w - (l.close.x + l.close.w), PAD_X);
        assert_eq!(l.header.y - l.panel.y, PAD_Y);
        assert_eq!(l.panel.y + l.panel.h - (l.hint.y + l.hint.h), PAD_Y);
    }

    #[test]
    fn columns_are_centred_and_chips_equally_wide() {
        let m = menu();
        let l = m.layout();
        // the body (toggles .. chips) sits centred in the panel
        let left = l.toggles[0].1.x - l.panel.x;
        let right = l.panel.x + l.panel.w - (l.chips[0].rect.x + l.chips[0].rect.w);
        assert!((left - right).abs() < 1e-9, "{left} vs {right}");
        // the record button is centred in its column and the label under it
        let mid = l.record.x + l.record.w / 2.0;
        let label_mid = (l.record_label.x + l.keycap.x + l.keycap.w) / 2.0;
        assert!((mid - label_mid).abs() < 1e-9);
        // the three chips share a width and are 8 apart
        for c in &l.chips {
            assert_eq!(c.rect.w, l.chips[0].rect.w);
            assert_eq!(c.rect.h, CHIP_H);
        }
        assert_eq!(l.chips[1].rect.y - (l.chips[0].rect.y + CHIP_H), 8.0);
        assert_eq!(l.toggles[1].1.y - (l.toggles[0].1.y + TOGGLE), 8.0);
        // every column is centred vertically on the same line
        let col_mid = |top: f64, bottom: f64| (top + bottom) / 2.0;
        let t = col_mid(l.toggles[0].1.y, l.toggles[2].1.y + TOGGLE);
        let c = col_mid(l.chips[0].rect.y, l.chips[2].rect.y + CHIP_H);
        let r = col_mid(l.record.y, l.record_label.y + LABEL_H);
        assert!((t - c).abs() < 1e-9 && (t - r).abs() < 1e-9);
        // columns are at least 28 apart, and the same on both sides of the button
        let (gl, gr) = (
            l.record.x - (l.toggles[0].1.x + TOGGLE),
            l.chips[0].rect.x - (l.record.x + RECORD),
        );
        assert!(gl >= COLUMN_GAP && (gl - gr).abs() < 1e-9, "{gl} {gr}");
    }

    #[test]
    fn surface_has_room_for_every_list() {
        let m = menu();
        for f in Field::CHIPS {
            let list = m.list_in(m.layout(), f);
            assert!(
                list.panel.y + list.panel.h + SHADOW <= m.layout().size.1 + 1e-9,
                "{f:?}"
            );
            assert!(
                list.panel.x + list.panel.w + SHADOW / 2.0 <= m.layout().size.0,
                "{f:?}"
            );
            for r in &list.rows {
                assert!(contains(&list.panel, r));
            }
            for pair in list.rows.windows(2) {
                assert!(!overlap(&pair[0], &pair[1]));
            }
            assert!(list.panel.w >= chip(&m, f).rect.w);
        }
    }

    #[test]
    fn hit_tests() {
        let m = menu();
        let l = m.layout();
        assert_eq!(m.hit(centre(&l.record)), Some(Target::Record));
        // the record button is round: its box corner is not it
        assert_eq!(m.hit((l.record.x + 1.0, l.record.y + 1.0)), None);
        assert_eq!(m.hit(centre(&l.close)), Some(Target::Close));
        for (f, r) in &l.toggles {
            assert_eq!(m.hit(centre(r)), Some(Target::Toggle(*f)));
        }
        for c in &l.chips {
            assert_eq!(m.hit(centre(&c.rect)), Some(Target::Chip(c.field)));
            assert_eq!(m.hit(centre(&c.chevron)), Some(Target::Chip(c.field)));
        }
        assert_eq!(m.hit((1.0, 1.0)), None);
        assert_eq!(m.hit(centre(&l.header)), None);
        assert_eq!(m.hit(centre(&l.hint)), None);
    }

    #[test]
    fn clicking_toggles() {
        let mut m = menu();
        let p = centre(&toggle_rect(&m, Field::Mic));
        click(&mut m, p);
        assert!(m.is_on(Field::Mic));
        click(&mut m, p);
        assert!(!m.is_on(Field::Mic));
        let p = centre(&toggle_rect(&m, Field::Cursor));
        click(&mut m, p);
        assert!(!m.is_on(Field::Cursor));
        assert_eq!(m.outcome, None);
    }

    #[test]
    fn chip_click_opens_a_list_and_a_row_picks() {
        let mut m = menu();
        let p = centre(&chip(&m, Field::Duration).rect);
        click(&mut m, p);
        assert_eq!(m.open, Some(Field::Duration));
        let list = m.list().unwrap();
        assert_eq!(list.rows.len(), 5);
        // below the chip, 4 px away
        assert_eq!(
            list.panel.y,
            chip(&m, Field::Duration).rect.y + CHIP_H + 4.0
        );
        // the highlight starts on the current value
        assert_eq!(m.list_sel, 0);
        click(&mut m, centre(&list.rows[3]));
        assert_eq!(m.open, None);
        assert_eq!(m.choices().duration, 60);
        assert_eq!(m.outcome, None);
    }

    #[test]
    fn list_closes_by_clicking_the_chip_or_elsewhere_without_side_effects() {
        let mut m = menu();
        let p = centre(&chip(&m, Field::Fps).rect);
        click(&mut m, p);
        assert_eq!(m.open, Some(Field::Fps));
        click(&mut m, p);
        assert_eq!(m.open, None);

        // elsewhere: closes, and does not toggle what was under the click
        click(&mut m, p);
        let t = centre(&toggle_rect(&m, Field::Mic));
        click(&mut m, t);
        assert_eq!(m.open, None);
        assert!(!m.is_on(Field::Mic));
        // outside the panel entirely
        click(&mut m, p);
        click(&mut m, (2.0, 2.0));
        assert_eq!(m.open, None);
        // the close button and record button are also just "outside" then
        click(&mut m, p);
        let rec = centre(&m.layout().record);
        click(&mut m, rec);
        assert_eq!((m.open, m.outcome.clone()), (None, None));
        // clicking another chip switches lists
        click(&mut m, p);
        // (a chip under the open list is covered by it, so go to one above)
        let d = centre(&chip(&m, Field::Duration).rect);
        click(&mut m, d);
        assert_eq!(m.open, Some(Field::Duration));
        assert_eq!(m.list_sel, 0);
    }

    #[test]
    fn the_open_list_covers_what_is_below_it() {
        let mut m = menu();
        let p = centre(&chip(&m, Field::Duration).rect);
        click(&mut m, p);
        // the Fps chip is under the list: not hit
        let f = centre(&chip(&m, Field::Fps).rect);
        assert!(matches!(m.hit(f), Some(Target::Option(_))));
        // the list's padding is inside it but no row
        let list = m.list().unwrap();
        assert_eq!(m.hit((list.panel.x + 1.0, list.panel.y + 1.0)), None);
        assert!(m.in_list((list.panel.x + 1.0, list.panel.y + 1.0)));
    }

    #[test]
    fn list_keys() {
        let mut m = menu();
        m.key(Key::Tab);
        for _ in 0..4 {
            m.key(Key::Tab);
        }
        assert_eq!(m.focus, Some(Target::Chip(Field::Duration)));
        m.key(Key::Enter); // opens the focused chip
        assert_eq!(m.open, Some(Field::Duration));
        assert_eq!(m.outcome, None);
        m.key(Key::Arrow(Dir::Down));
        m.key(Key::Arrow(Dir::Down));
        assert_eq!(m.list_sel, 2);
        // letters do nothing while it is open
        m.key(Key::Char('a'));
        assert!(!m.is_on(Field::Audio));
        m.key(Key::Enter);
        assert_eq!((m.open, m.choices().duration), (None, 30));
        assert_eq!(m.outcome, None);
        // up wraps
        m.key(Key::Space);
        assert_eq!(m.list_sel, 2);
        m.key(Key::Arrow(Dir::Up));
        m.key(Key::Arrow(Dir::Up));
        m.key(Key::Arrow(Dir::Up));
        assert_eq!(m.list_sel, 4);
        // Esc closes the list only
        m.key(Key::Escape);
        assert_eq!(
            (m.open, m.outcome.clone(), m.choices().duration),
            (None, None, 30)
        );
        m.key(Key::Escape);
        assert_eq!(m.outcome, Some(Outcome::Cancel));
    }

    #[test]
    fn hovering_a_row_highlights_it() {
        let mut m = menu();
        let p = centre(&chip(&m, Field::Quality).rect);
        click(&mut m, p);
        let list = m.list().unwrap();
        m.motion(centre(&list.rows[3]));
        assert_eq!(m.list_sel, 3);
        assert_eq!(m.hover, Some(Target::Option(3)));
    }

    #[test]
    fn buttons_finish_on_release_over_the_pressed_one() {
        let mut m = menu();
        let rec = centre(&m.layout().record);
        let close = centre(&m.layout().close);
        m.press(rec);
        assert_eq!(m.pressed, Some(Target::Record));
        m.release(close); // slid off
        assert_eq!(m.outcome, None);
        click(&mut m, close);
        assert_eq!(m.outcome, Some(Outcome::Cancel));

        let mut m = menu();
        let a = centre(&toggle_rect(&m, Field::Audio));
        click(&mut m, a);
        let rec = centre(&m.layout().record);
        click(&mut m, rec);
        let Some(Outcome::Record(c)) = &m.outcome else {
            panic!("{:?}", m.outcome)
        };
        assert!(c.audio);
        assert_eq!(c.quality, "very_high");
    }

    #[test]
    fn keys() {
        let mut m = menu();
        m.key(Key::Char('a'));
        m.key(Key::Char('M'));
        m.key(Key::Char('c')); // cursor starts on
        let c = m.choices();
        assert!(c.audio && c.mic && !c.cursor);
        m.key(Key::Char('a'));
        assert!(!m.choices().audio);
        // d steps through 0 10 30 60 300 and wraps
        for want in [10, 30, 60, 300, 0] {
            m.key(Key::Char('d'));
            assert_eq!(m.choices().duration, want);
        }
        m.key(Key::Char('f'));
        assert_eq!(m.choices().fps, 30);
        m.key(Key::Char('f'));
        assert_eq!(m.choices().fps, 60);
        m.key(Key::Char('q'));
        assert_eq!(m.choices().quality, "ultra");
        m.key(Key::Char('q'));
        assert_eq!(m.choices().quality, "medium");
        m.key(Key::Char('z')); // nothing
        assert_eq!(m.outcome, None);
        assert_eq!(m.focus, None);
        m.key(Key::Enter);
        let Some(Outcome::Record(c)) = m.outcome.clone() else {
            panic!()
        };
        assert!(c.mic && !c.cursor && c.fps == 60 && c.quality == "medium");

        let mut m = menu();
        m.key(Key::Escape);
        assert_eq!(m.outcome, Some(Outcome::Cancel));
    }

    #[test]
    fn letters_ignore_ctrl_alt_super() {
        let mut m = menu();
        for c in ['c', 'a', 'm', 'd', 'f', 'q'] {
            m.key_with(Key::Char(c), true);
        }
        assert_eq!(m.choices(), &Choices::from_config(&Record::default()));
        m.key_with(Key::Char('c'), false);
        assert!(!m.choices().cursor);
        // Escape is not a letter
        m.key_with(Key::Escape, true);
        assert_eq!(m.outcome, Some(Outcome::Cancel));
    }

    #[test]
    fn tab_order_wraps_and_the_ring_appears_on_first_use() {
        let mut m = menu();
        assert_eq!(m.focus, None);
        let mut seen = Vec::new();
        for _ in 0..FOCUS_ORDER.len() {
            m.key(Key::Tab);
            seen.push(m.focus.unwrap());
        }
        assert_eq!(seen, FOCUS_ORDER);
        m.key(Key::Tab);
        assert_eq!(m.focus, Some(Target::Toggle(Field::Audio)));
        m.key(Key::BackTab);
        assert_eq!(m.focus, Some(Target::Close));
        m.key(Key::BackTab);
        assert_eq!(m.focus, Some(Target::Chip(Field::Quality)));
        // Shift+Tab first goes to the last control
        let mut m = menu();
        m.key(Key::BackTab);
        assert_eq!(m.focus, Some(Target::Close));
        // a click hides the ring
        let p = centre(&toggle_rect(&m, Field::Mic));
        click(&mut m, p);
        assert_eq!(m.focus, None);
    }

    #[test]
    fn arrows_move_the_ring_between_neighbours() {
        let mut m = menu();
        m.key(Key::Arrow(Dir::Down)); // the first one only shows the ring, on Record
        assert_eq!(m.focus, Some(Target::Record));
        for (dir, want) in [
            (Dir::Left, Target::Toggle(Field::Mic)),
            (Dir::Down, Target::Toggle(Field::Cursor)),
            (Dir::Down, Target::Toggle(Field::Cursor)), // at the end: stays
            (Dir::Up, Target::Toggle(Field::Mic)),
            (Dir::Up, Target::Toggle(Field::Audio)),
            (Dir::Right, Target::Record),
            (Dir::Right, Target::Chip(Field::Fps)),
            (Dir::Down, Target::Chip(Field::Quality)),
            (Dir::Up, Target::Chip(Field::Fps)),
            (Dir::Up, Target::Chip(Field::Duration)),
            (Dir::Up, Target::Close),
            (Dir::Left, Target::Record),
            (Dir::Up, Target::Close),
            (Dir::Down, Target::Chip(Field::Duration)),
            (Dir::Left, Target::Record),
        ] {
            m.key(Key::Arrow(dir));
            assert_eq!(m.focus, Some(want), "{dir:?}");
        }
        // every control is reachable by arrows from Record
        assert_eq!(m.outcome, None);
    }

    #[test]
    fn space_and_enter_activate_the_focused_control() {
        let mut m = menu();
        m.key(Key::Space); // nothing focused: nothing
        assert_eq!(*m.choices(), Choices::from_config(&Record::default()));
        m.key(Key::Tab);
        m.key(Key::Tab); // Mic
        m.key(Key::Space);
        assert!(m.is_on(Field::Mic));
        m.key(Key::Enter); // Enter on a focused toggle toggles it, it does not record
        assert!(!m.is_on(Field::Mic));
        assert_eq!(m.outcome, None);
        m.key(Key::Tab);
        m.key(Key::Tab); // Record
        m.key(Key::Enter);
        assert!(matches!(m.outcome, Some(Outcome::Record(_))));

        // Enter on the focused close button cancels
        let mut m = menu();
        m.key(Key::BackTab);
        m.key(Key::Enter);
        assert_eq!(m.outcome, Some(Outcome::Cancel));
    }

    #[test]
    fn hover_cursor_and_footer_tips() {
        let mut m = menu();
        assert_eq!(m.cursor(), Cursor::Default);
        assert_eq!(m.tip(), None);
        let before = m.layout().clone();
        m.motion(centre(&toggle_rect(&m, Field::Mic)));
        assert_eq!(m.hover, Some(Target::Toggle(Field::Mic)));
        assert_eq!(m.cursor(), Cursor::Pointer);
        let tip = m.tip().unwrap();
        assert_eq!((tip.name, tip.key), ("Microphone", TipKey::Char('M')));
        // in the footer's row, left-aligned with the hint, keycap after the name
        let l = m.layout().clone();
        assert_eq!(l, before, "no layout jump");
        assert_eq!(tip.name_rect.x, l.hint.x);
        assert!(contains(&l.panel, &tip.keycap) && contains(&l.panel, &tip.name_rect));
        assert!(!overlap(&tip.name_rect, &tip.keycap));
        assert!((tip.keycap.y + tip.keycap.h / 2.0 - (l.hint.y + l.hint.h / 2.0)).abs() < 0.01);

        m.motion(centre(&chip(&m, Field::Duration).rect));
        assert_eq!(
            (m.tip().unwrap().name, m.tip().unwrap().key),
            ("Auto-stop", TipKey::Char('D'))
        );
        m.motion(centre(&m.layout().record));
        assert_eq!(
            (m.tip().unwrap().name, m.tip().unwrap().key),
            ("Record", TipKey::Enter)
        );
        assert_eq!(m.cursor(), Cursor::Pointer);
        m.motion(centre(&m.layout().close));
        assert_eq!(
            (m.tip().unwrap().name, m.tip().unwrap().key),
            ("Cancel", TipKey::Esc)
        );
        m.motion(centre(&m.layout().header));
        assert_eq!(m.cursor(), Cursor::Default);
        assert_eq!(m.tip(), None);
        // keyboard focus shows it too, hover wins
        m.key(Key::Tab);
        assert_eq!(m.tip().unwrap().name, "Desktop audio");
        m.motion(centre(&toggle_rect(&m, Field::Cursor)));
        assert_eq!(m.tip().unwrap().name, "Cursor");
        m.leave();
        assert_eq!(m.tip().unwrap().name, "Desktop audio");
        // not while a list is open
        let p = centre(&chip(&m, Field::Fps).rect);
        m.motion(p);
        click(&mut m, p);
        m.motion(centre(&toggle_rect(&m, Field::Audio)));
        assert_eq!(m.tip(), None);
        m.leave();
        assert_eq!(m.hover, None);
    }

    #[test]
    fn choices_apply_over_the_config() {
        let rec = Record {
            dir: "/x".into(),
            codec: "hevc".into(),
            ..Record::default()
        };
        let c = Choices {
            audio: true,
            mic: true,
            cursor: false,
            duration: 10,
            fps: 30,
            quality: "ultra".into(),
        };
        let r = c.apply(&rec);
        assert!(r.audio && r.mic && !r.cursor);
        assert_eq!(
            (
                r.duration,
                r.fps,
                r.quality.as_str(),
                r.codec.as_str(),
                r.dir.as_str()
            ),
            (10, 30, "ultra", "hevc", "/x")
        );
    }

    #[test]
    fn duration_labels() {
        assert_eq!(
            [0, 10, 60, 90, 300, 3600].map(duration_label),
            ["Off", "10s", "1 min", "90s", "5 min", "1 h"]
        );
    }
}
