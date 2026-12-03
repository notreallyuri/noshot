//! The record options menu: its values, layout, hit-testing and what clicks
//! and keys do. Pure logic in logical px relative to the menu's surface
//! (the panel plus room for its shadow); `menu_wl.rs` shows it and paints it.

use crate::config::{QUALITIES, Record};
use crate::ui::{Cursor, RectF};

/// Room around the panel for its shadow, logical px.
pub const SHADOW: f64 = 32.0;
pub const PAD: f64 = 16.0;
const TITLE_H: f64 = 20.0;
const TITLE_GAP: f64 = 8.0;
pub const ROW_H: f64 = 28.0;
const ROW_GAP: f64 = 6.0;
/// Between the label column and the controls.
const LABEL_GAP: f64 = 18.0;
/// Between a label and its key.
const HINT_GAP: f64 = 12.0;
/// Inset of the segments inside their track.
pub const TRACK_PAD: f64 = 2.0;
const SEG_PAD: f64 = 11.0;
const SEG_MIN_W: f64 = 36.0;
const SEG_GAP: f64 = 2.0;
pub const BUTTON_H: f64 = 30.0;
const BUTTON_PAD_X: f64 = 14.0;
const BUTTON_MIN_W: f64 = 88.0;
const BUTTON_GAP: f64 = 8.0;
const FOOTER_GAP: f64 = 14.0;

pub const TITLE: &str = "Recording options";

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
    pub const ALL: [Field; 6] = [Field::Audio, Field::Mic, Field::Cursor, Field::Duration, Field::Fps, Field::Quality];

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

    fn is_toggle(self) -> bool {
        matches!(self, Field::Audio | Field::Mic | Field::Cursor)
    }
}

/// Something that can be clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// option `index` of a field
    Seg(Field, usize),
    Record,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Key {
    Enter,
    Escape,
    /// a letter, any case
    Char(char),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Record(Choices),
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RowLayout {
    pub field: Field,
    pub label: RectF,
    /// the key, right-aligned at the end of the label column
    pub hint: RectF,
    pub track: RectF,
    pub segs: Vec<RectF>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// the whole surface
    pub size: (f64, f64),
    pub panel: RectF,
    pub title: RectF,
    pub rows: Vec<RowLayout>,
    pub cancel: RectF,
    pub record: RectF,
}

pub struct Menu {
    choices: Choices,
    durations: Vec<u32>,
    fps: Vec<u32>,
    layout: Layout,
    pub hover: Option<Target>,
    pub pressed: Option<Target>,
    pub outcome: Option<Outcome>,
}

fn duration_label(secs: u32) -> String {
    match secs {
        0 => "Off".into(),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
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

fn inside(r: &RectF, (x, y): (f64, f64)) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h
}

impl Menu {
    /// `measure` gives the width of a text in logical px.
    pub fn new(choices: Choices, measure: &dyn Fn(&str) -> f64) -> Self {
        let durations = with_value(&DURATIONS, choices.duration);
        let fps = with_value(&FPS, choices.fps);
        let mut menu = Self {
            choices,
            durations,
            fps,
            layout: Layout {
                size: (0.0, 0.0),
                panel: RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 },
                title: RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 },
                rows: Vec::new(),
                cancel: RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 },
                record: RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 },
            },
            hover: None,
            pressed: None,
            outcome: None,
        };
        menu.layout = menu.compute_layout(measure);
        menu
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    #[cfg(test)]
    pub fn choices(&self) -> &Choices {
        &self.choices
    }

    /// The labels of a field's segments.
    pub fn options(&self, field: Field) -> Vec<String> {
        match field {
            f if f.is_toggle() => vec!["Off".into(), "On".into()],
            Field::Duration => self.durations.iter().map(|&d| duration_label(d)).collect(),
            Field::Fps => self.fps.iter().map(|f| f.to_string()).collect(),
            _ => QUALITIES.iter().map(|q| quality_label(q).to_string()).collect(),
        }
    }

    pub fn selected(&self, field: Field) -> usize {
        let c = &self.choices;
        match field {
            Field::Audio => c.audio as usize,
            Field::Mic => c.mic as usize,
            Field::Cursor => c.cursor as usize,
            Field::Duration => self.durations.iter().position(|&d| d == c.duration).unwrap_or(0),
            Field::Fps => self.fps.iter().position(|&f| f == c.fps).unwrap_or(0),
            Field::Quality => QUALITIES.iter().position(|q| *q == c.quality).unwrap_or(2),
        }
    }

    /// Whether option `index` of `field` means "nothing happens": drawn
    /// neutral rather than in the accent colour.
    pub fn is_off(&self, field: Field, index: usize) -> bool {
        (field.is_toggle() || field == Field::Duration) && index == 0
    }

    fn select(&mut self, field: Field, index: usize) {
        let c = &mut self.choices;
        match field {
            Field::Audio => c.audio = index == 1,
            Field::Mic => c.mic = index == 1,
            Field::Cursor => c.cursor = index == 1,
            Field::Duration => c.duration = self.durations[index],
            Field::Fps => c.fps = self.fps[index],
            Field::Quality => c.quality = QUALITIES[index].to_string(),
        }
    }

    /// The key's action: toggle, or step to the next option.
    fn step(&mut self, field: Field) {
        let n = self.options(field).len();
        self.select(field, (self.selected(field) + 1) % n);
    }

    fn compute_layout(&self, measure: &dyn Fn(&str) -> f64) -> Layout {
        let rect = |x, y, w, h| RectF { x, y, w, h };
        let label_w = Field::ALL.iter().map(|f| measure(f.label())).fold(0.0, f64::max);
        let hint_w = Field::ALL.iter().map(|f| measure(&f.key().to_string())).fold(0.0, f64::max);
        let label_col = (label_w + HINT_GAP + hint_w).ceil();

        // every segment in a row is as wide as its widest text
        let seg_w: Vec<f64> = Field::ALL
            .iter()
            .map(|&f| {
                let widest = self.options(f).iter().map(|o| measure(o)).fold(0.0, f64::max);
                (widest + 2.0 * SEG_PAD).ceil().max(SEG_MIN_W)
            })
            .collect();
        let track_w = |i: usize| {
            let n = self.options(Field::ALL[i]).len() as f64;
            n * seg_w[i] + (n - 1.0) * SEG_GAP + 2.0 * TRACK_PAD
        };
        let controls_w = (0..Field::ALL.len()).map(track_w).fold(0.0, f64::max);

        let button_w = |text: &str| (measure(text) + 2.0 * BUTTON_PAD_X).ceil().max(BUTTON_MIN_W);
        let buttons_w = button_w("Cancel") + BUTTON_GAP + button_w("Record");
        let controls_x = label_col + LABEL_GAP;
        let inner_w = (controls_x + controls_w).max(buttons_w);
        let panel_w = (inner_w + 2.0 * PAD).ceil();
        let rows_h = Field::ALL.len() as f64 * ROW_H + (Field::ALL.len() - 1) as f64 * ROW_GAP;
        let panel_h = PAD + TITLE_H + TITLE_GAP + rows_h + FOOTER_GAP + BUTTON_H + PAD;

        let (px, py) = (SHADOW, SHADOW);
        let right = px + panel_w - PAD;
        let mut y = py + PAD;
        let title = rect(px + PAD, y, panel_w - 2.0 * PAD, TITLE_H);
        y += TITLE_H + TITLE_GAP;

        let mut rows = Vec::new();
        for (i, &field) in Field::ALL.iter().enumerate() {
            let n = self.options(field).len();
            let tw = track_w(i);
            let track = rect(px + PAD + controls_x, y, tw, ROW_H);
            let segs = (0..n)
                .map(|k| {
                    rect(
                        track.x + TRACK_PAD + k as f64 * (seg_w[i] + SEG_GAP),
                        y + TRACK_PAD,
                        seg_w[i],
                        ROW_H - 2.0 * TRACK_PAD,
                    )
                })
                .collect();
            rows.push(RowLayout {
                field,
                label: rect(px + PAD, y, label_w.ceil(), ROW_H),
                hint: rect(px + PAD + label_col - hint_w.ceil(), y, hint_w.ceil(), ROW_H),
                track,
                segs,
            });
            y += ROW_H + ROW_GAP;
        }
        y += FOOTER_GAP - ROW_GAP;

        let (rw, cw) = (button_w("Record"), button_w("Cancel"));
        let record = rect(right - rw, y, rw, BUTTON_H);
        let cancel = rect(record.x - BUTTON_GAP - cw, y, cw, BUTTON_H);

        Layout {
            size: (panel_w + 2.0 * SHADOW, panel_h + 2.0 * SHADOW),
            panel: rect(px, py, panel_w, panel_h),
            title,
            rows,
            cancel,
            record,
        }
    }

    pub fn hit(&self, p: (f64, f64)) -> Option<Target> {
        let l = &self.layout;
        if inside(&l.record, p) {
            return Some(Target::Record);
        }
        if inside(&l.cancel, p) {
            return Some(Target::Cancel);
        }
        l.rows.iter().find_map(|row| {
            // a segment's hit area spans the whole row, so the gaps between
            // segments and the track's padding are not dead spots
            let k = row.segs.iter().position(|s| {
                p.0 >= s.x - SEG_GAP / 2.0 && p.0 < s.x + s.w + SEG_GAP / 2.0 && p.1 >= row.track.y && p.1 < row.track.y + row.track.h
            })?;
            Some(Target::Seg(row.field, k))
        })
    }

    pub fn cursor(&self) -> Cursor {
        if self.hover.is_some() { Cursor::Pointer } else { Cursor::Default }
    }

    pub fn motion(&mut self, p: (f64, f64)) {
        self.hover = self.hit(p);
    }

    pub fn leave(&mut self) {
        self.hover = None;
        self.pressed = None;
    }

    pub fn press(&mut self, p: (f64, f64)) {
        self.hover = self.hit(p);
        self.pressed = self.hover;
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

    fn activate(&mut self, target: Target) {
        match target {
            Target::Seg(field, i) => self.select(field, i),
            Target::Record => self.outcome = Some(Outcome::Record(self.choices.clone())),
            Target::Cancel => self.outcome = Some(Outcome::Cancel),
        }
    }

    #[cfg(test)]
    pub fn key(&mut self, key: Key) {
        self.key_with(key, false);
    }

    /// `modified`: Ctrl, Alt or Super is held. Then letters are not ours
    /// (Ctrl+C must not toggle the cursor); Enter and Escape still work.
    pub fn key_with(&mut self, key: Key, modified: bool) {
        match key {
            Key::Char(_) if modified => {}
            Key::Enter => self.activate(Target::Record),
            Key::Escape => self.activate(Target::Cancel),
            Key::Char(c) => {
                if let Some(field) = Field::ALL.into_iter().find(|f| f.key().eq_ignore_ascii_case(&c)) {
                    self.step(field);
                }
            }
        }
    }

    pub fn cancel(&mut self) {
        self.outcome.get_or_insert(Outcome::Cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(s: &str) -> f64 {
        s.chars().count() as f64 * 7.0
    }

    fn menu() -> Menu {
        Menu::new(Choices::from_config(&Record::default()), &measure)
    }

    fn centre(r: &RectF) -> (f64, f64) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    fn click(m: &mut Menu, p: (f64, f64)) {
        m.press(p);
        m.release(p);
    }

    fn click_seg(m: &mut Menu, field: Field, i: usize) {
        let p = seg_centre(m, field, i);
        click(m, p);
    }

    fn seg_centre(m: &Menu, field: Field, i: usize) -> (f64, f64) {
        let row = m.layout().rows.iter().find(|r| r.field == field).unwrap();
        centre(&row.segs[i])
    }

    fn contains(outer: &RectF, r: &RectF) -> bool {
        r.x >= outer.x - 1e-9 && r.y >= outer.y - 1e-9 && r.x + r.w <= outer.x + outer.w + 1e-9 && r.y + r.h <= outer.y + outer.h + 1e-9
    }

    fn overlap(a: &RectF, b: &RectF) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    }

    #[test]
    fn starts_from_the_config() {
        let rec = Record { audio: true, mic: false, cursor: false, duration: 30, fps: 30, quality: "high".into(), ..Record::default() };
        let m = Menu::new(Choices::from_config(&rec), &measure);
        let c = m.choices();
        assert_eq!((c.audio, c.mic, c.cursor, c.duration, c.fps, c.quality.as_str()), (true, false, false, 30, 30, "high"));
        assert_eq!(m.selected(Field::Audio), 1);
        assert_eq!(m.selected(Field::Cursor), 0);
        assert_eq!(m.selected(Field::Duration), 2);
        assert_eq!(m.selected(Field::Fps), 0);
        assert_eq!(m.selected(Field::Quality), 1);
        // defaults
        let d = menu();
        assert_eq!(d.choices(), &Choices::from_config(&Record::default()));
        assert_eq!((d.selected(Field::Fps), d.selected(Field::Quality), d.selected(Field::Duration)), (1, 2, 0));
    }

    #[test]
    fn unusual_config_values_become_choices() {
        let rec = Record { duration: 45, fps: 144, ..Record::default() };
        let m = Menu::new(Choices::from_config(&rec), &measure);
        assert_eq!(m.options(Field::Duration), ["Off", "10s", "30s", "45s", "1m", "5m"]);
        assert_eq!(m.options(Field::Fps), ["30", "60", "144"]);
        assert_eq!(m.choices().duration, 45);
        assert_eq!(m.options(Field::Quality), ["Medium", "High", "Very high", "Ultra"]);
    }

    #[test]
    fn layout_is_inside_the_panel_without_overlaps() {
        let m = menu();
        let l = m.layout();
        assert_eq!(l.panel.x, SHADOW);
        assert_eq!(l.size, (l.panel.w + 2.0 * SHADOW, l.panel.h + 2.0 * SHADOW));
        let mut boxes = vec![l.title, l.cancel, l.record];
        for row in &l.rows {
            boxes.extend([row.label, row.hint, row.track]);
            // label, key and track share a row without touching
            assert!(!overlap(&row.label, &row.hint), "{:?}", row.field);
            assert!(!overlap(&row.hint, &row.track), "{:?}", row.field);
            assert!(!overlap(&row.label, &row.track), "{:?}", row.field);
            for s in &row.segs {
                assert!(contains(&row.track, s));
            }
            for pair in row.segs.windows(2) {
                assert!(!overlap(&pair[0], &pair[1]));
            }
        }
        for b in &boxes {
            assert!(contains(&l.panel, b), "{b:?} not in {:?}", l.panel);
        }
        // nothing but the row contents shares space with anything else
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let same_row = l.rows.iter().any(|r| [r.label, r.hint, r.track].contains(a) && [r.label, r.hint, r.track].contains(b));
                if !same_row {
                    assert!(!overlap(a, b), "{a:?} overlaps {b:?}");
                }
            }
        }
        assert!(l.cancel.x + l.cancel.w < l.record.x);
        // the controls start at one column, after the widest label and key
        let col = l.rows[0].track.x;
        let widest_label_end = l.rows.iter().map(|r| r.hint.x + r.hint.w).fold(0.0, f64::max);
        assert!(col > widest_label_end);
        for row in &l.rows {
            assert!((row.track.x - col).abs() < 1e-9, "{:?}", row.field);
        }
        // the panel is as wide as its widest row, plus the padding
        let rightmost = l.rows.iter().map(|r| r.track.x + r.track.w).fold(0.0, f64::max);
        let buttons_right = l.record.x + l.record.w;
        assert!((l.panel.x + l.panel.w - PAD - rightmost.max(buttons_right)).abs() < 1.0);
        assert!(buttons_right <= l.panel.x + l.panel.w - PAD + 1e-9);
    }

    #[test]
    fn clicking_a_segment_selects_it() {
        let mut m = menu();
        click_seg(&mut m, Field::Duration, 3);
        assert_eq!(m.choices().duration, 60);
        click_seg(&mut m, Field::Fps, 0);
        assert_eq!(m.choices().fps, 30);
        click_seg(&mut m, Field::Quality, 3);
        assert_eq!(m.choices().quality, "ultra");
        click_seg(&mut m, Field::Audio, 1);
        click_seg(&mut m, Field::Mic, 1);
        assert!(m.choices().audio && m.choices().mic);
        click_seg(&mut m, Field::Cursor, 0);
        assert!(!m.choices().cursor);
        // clicking the selected one again keeps it
        click_seg(&mut m, Field::Cursor, 0);
        assert!(!m.choices().cursor);
        assert_eq!(m.outcome, None);
    }

    #[test]
    fn every_segment_is_hit_in_its_own_row() {
        let m = menu();
        for row in &m.layout().rows {
            for (i, s) in row.segs.iter().enumerate() {
                assert_eq!(m.hit(centre(s)), Some(Target::Seg(row.field, i)));
                // the track's padding above/below still counts
                assert_eq!(m.hit((centre(s).0, row.track.y + 0.5)), Some(Target::Seg(row.field, i)));
            }
        }
        assert_eq!(m.hit((1.0, 1.0)), None);
        assert_eq!(m.hit(centre(&m.layout().title)), None);
    }

    #[test]
    fn buttons_finish_on_release_over_the_pressed_one() {
        let mut m = menu();
        let rec = centre(&m.layout().record);
        let can = centre(&m.layout().cancel);
        m.press(rec);
        assert_eq!(m.pressed, Some(Target::Record));
        m.release(can); // slid off
        assert_eq!(m.outcome, None);
        click(&mut m, can);
        assert_eq!(m.outcome, Some(Outcome::Cancel));

        let mut m = menu();
        click_seg(&mut m, Field::Audio, 1);
        let rec = centre(&m.layout().record);
        click(&mut m, rec);
        let Some(Outcome::Record(c)) = &m.outcome else { panic!("{:?}", m.outcome) };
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
        m.key(Key::Enter);
        let Some(Outcome::Record(c)) = m.outcome.clone() else { panic!() };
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
        // Enter and Escape are not letters
        m.key_with(Key::Escape, true);
        assert_eq!(m.outcome, Some(Outcome::Cancel));
    }

    #[test]
    fn hover_and_cursor() {
        let mut m = menu();
        assert_eq!(m.cursor(), Cursor::Default);
        m.motion(seg_centre(&m, Field::Fps, 0));
        assert_eq!(m.hover, Some(Target::Seg(Field::Fps, 0)));
        assert_eq!(m.cursor(), Cursor::Pointer);
        m.motion(centre(&m.layout().title));
        assert_eq!(m.cursor(), Cursor::Default);
        m.motion(centre(&m.layout().cancel));
        assert_eq!(m.cursor(), Cursor::Pointer);
        m.leave();
        assert_eq!(m.hover, None);
    }

    #[test]
    fn choices_apply_over_the_config() {
        let rec = Record { dir: "/x".into(), codec: "hevc".into(), ..Record::default() };
        let c = Choices { audio: true, mic: true, cursor: false, duration: 10, fps: 30, quality: "ultra".into() };
        let r = c.apply(&rec);
        assert!(r.audio && r.mic && !r.cursor);
        assert_eq!((r.duration, r.fps, r.quality.as_str(), r.codec.as_str(), r.dir.as_str()), (10, 30, "ultra", "hevc", "/x"));
    }

    #[test]
    fn duration_labels() {
        assert_eq!(
            [0, 10, 60, 90, 300, 3600].map(duration_label),
            ["Off", "10s", "1m", "90s", "5m", "1h"]
        );
    }
}
