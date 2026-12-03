//! The live strip: what `noshot record-menu` shows during a recording. Its
//! layout, hit-testing, keyboard focus and what clicks and keys do. Pure logic
//! in logical px relative to the surface (the panel, room around it for the
//! auto-stop list and the key hint, and a margin for shadows); `strip_wl.rs`
//! shows and paints it. The recording is paused while it is open (the caller
//! does that), so the times in it stand still.
//!
//! Left to right: a red dot and the recorded time, Resume, the microphone and
//! desktop-sound toggles, the auto-stop chip, Stop & save, and a close button.
//! The chip's list holds actions (Off / +30s / +1m / +5m), not states.

use super::audio::Which;
use super::menu::{
    CHIP_CHEVRON, CHIP_H, CHIP_ICON, CLOSE, ChipLayout, Dir, Field, HINT_PX, KEYCAP_H, Key,
    LIST_PAD, ListLayout, ROW_H, SHADOW, TipKey, inside, keycap_w, rect,
};
use crate::ui::{Cursor, RectF};

const PAD_X: f64 = 14.0;
const PAD_Y: f64 = 9.0;
/// Height of the row: the toggles' size.
pub const ROW: f64 = 36.0;
pub const BUTTON_H: f64 = 32.0;
pub const DOT: f64 = 8.0;
const DOT_GAP: f64 = 8.0;
const DIVIDER_GAP: f64 = 10.0;
const GAP: f64 = 6.0;
const TOGGLE_GAP: f64 = 2.0;
const BUTTON_PAD: f64 = 12.0;
const BUTTON_ICON_GAP: f64 = 7.0;
pub const PLAY: f64 = 15.0;
/// The red square on Stop & save.
pub const STOP_SQUARE: f64 = 10.0;
pub const TOGGLE_ICON: f64 = 20.0;
const CHIP_PAD_L: f64 = 10.0;
const CHIP_PAD_R: f64 = 8.0;
const CHIP_INNER_GAP: f64 = 6.0;
const LIST_GAP: f64 = 4.0;
const ROW_PAD_L: f64 = 10.0;
const ROW_PAD_R: f64 = 14.0;

// the key hint pill under the panel
const HINT_GAP: f64 = 8.0;
pub const HINT_H: f64 = 26.0;
const HINT_PAD: f64 = 10.0;
const TIP_GAP: f64 = 6.0;

// text sizes besides the base one, logical px
pub const TIME_PX: f64 = 15.0;
pub const SUB_PX: f64 = 10.0;

pub const SUB: &str = "Paused while open";

/// The chip list: label and how many seconds it adds (`None` = turn off).
pub const OPTIONS: [(&str, Option<u32>); 4] = [
    ("Off", None),
    ("+30s", Some(30)),
    ("+1m", Some(60)),
    ("+5m", Some(300)),
];

/// What the strip knows when it opens.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    /// Seconds recorded so far (standing still while it is open).
    pub recorded: f64,
    /// Auto-stop at this many recorded seconds; None = never.
    pub stop_after: Option<f64>,
    pub mic: bool,
    pub desktop: bool,
    /// Whether mic and desktop sound can be switched (noshot's own PipeWire
    /// sources); false when the audio is recorded directly.
    pub live: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Resume,
    Mic,
    Desktop,
    Chip,
    Stop,
    Close,
    /// row `index` of the open list
    Option(usize),
}

/// How the strip ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Enter / the Resume button: carry on recording.
    Resume,
    /// Esc / the close button: back to what it was before (running or paused).
    Restore,
    /// P: close and stay paused.
    StayPaused,
    /// S / Stop & save.
    Stop,
}

/// Something the caller has to do right away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Mute { which: Which, muted: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ButtonLayout {
    pub rect: RectF,
    pub icon: RectF,
    pub text: RectF,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub size: (f64, f64),
    pub panel: RectF,
    pub dot: RectF,
    pub time: RectF,
    pub sub: RectF,
    pub dividers: [RectF; 3],
    pub resume: ButtonLayout,
    pub mic: RectF,
    pub desktop: RectF,
    pub chip: ChipLayout,
    pub stop: ButtonLayout,
    pub close: RectF,
}

/// The name and key of the hovered / focused control, in a small pill under
/// the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct Tip {
    pub pill: RectF,
    pub name: &'static str,
    pub name_rect: RectF,
    pub key: TipKey,
    pub keycap: RectF,
}

/// `MM:SS`; minutes keep counting past an hour, like the status output.
pub fn clock_text(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// `1:47 left` (`1:02:03 left` from an hour up).
pub fn left_text(remaining: f64) -> String {
    let s = remaining.max(0.0).ceil() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02} left", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02} left", s / 60, s % 60)
    }
}

fn name_of(t: Target) -> Option<(&'static str, TipKey)> {
    Some(match t {
        Target::Resume => ("Resume", TipKey::Enter),
        Target::Mic => ("Microphone", TipKey::Char('M')),
        Target::Desktop => ("Desktop sound", TipKey::Char('A')),
        Target::Chip => ("Auto-stop", TipKey::Char('D')),
        Target::Stop => ("Stop & save", TipKey::Char('S')),
        Target::Close => ("Close", TipKey::Esc),
        Target::Option(_) => return None,
    })
}

fn tip_index(t: Target) -> usize {
    match t {
        Target::Resume => 0,
        Target::Mic => 1,
        Target::Desktop => 2,
        Target::Chip => 3,
        Target::Stop => 4,
        Target::Close | Target::Option(_) => 5,
    }
}

pub struct Strip {
    recorded: f64,
    stop_after: Option<f64>,
    mic: bool,
    desktop: bool,
    live: bool,
    layout: Layout,
    list: ListLayout,
    /// width of each control's hint name and key, by `tip_index`
    tip_w: [(f64, f64); 6],
    pub hover: Option<Target>,
    pub pressed: Option<Target>,
    /// the keyboard focus ring; None until the first navigation key
    pub focus: Option<Target>,
    pub open: bool,
    pub list_sel: usize,
    pub outcome: Option<Outcome>,
    actions: Vec<Action>,
}

impl Strip {
    /// `base_px` is the text size (`[style] font_size`); `measure` gives the
    /// width of a text at a size, in logical px.
    pub fn new(input: Input, base_px: f64, measure: &dyn Fn(&str, f64) -> f64) -> Self {
        let mut tip_w = [(0.0, 0.0); 6];
        for t in [
            Target::Resume,
            Target::Mic,
            Target::Desktop,
            Target::Chip,
            Target::Stop,
            Target::Close,
        ] {
            let (name, key) = name_of(t).expect("a control");
            let cap = match key {
                TipKey::Char(c) => c.to_string(),
                TipKey::Enter => "\u{21b5}".into(),
                TipKey::Esc => "Esc".into(),
            };
            tip_w[tip_index(t)] = (measure(name, HINT_PX).ceil(), keycap_w(measure, &cap));
        }
        let (layout, list) = compute_layout(&input, base_px, measure);
        Self {
            recorded: input.recorded,
            stop_after: input.stop_after,
            mic: input.mic,
            desktop: input.desktop,
            live: input.live,
            layout,
            list,
            tip_w,
            hover: None,
            pressed: None,
            focus: None,
            open: false,
            list_sel: 0,
            outcome: None,
            actions: Vec::new(),
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The open list's geometry.
    pub fn list(&self) -> Option<&ListLayout> {
        self.open.then_some(&self.list)
    }

    pub fn recorded(&self) -> f64 {
        self.recorded
    }

    pub fn stop_after(&self) -> Option<f64> {
        self.stop_after
    }

    pub fn is_on(&self, which: Which) -> bool {
        match which {
            Which::Mic => self.mic,
            Which::Desktop => self.desktop,
        }
    }

    /// Whether the toggles can be used.
    pub fn live(&self) -> bool {
        self.live
    }

    /// What the chip shows.
    pub fn chip_label(&self) -> String {
        match self.stop_after {
            None => "Off".into(),
            Some(limit) => left_text(limit - self.recorded),
        }
    }

    pub fn option_labels(&self) -> [&'static str; 4] {
        OPTIONS.map(|(label, _)| label)
    }

    /// The actions to carry out now (a mute switched), oldest first.
    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    /// The caller could not do what `which` asked: show what is true.
    pub fn force(&mut self, which: Which, on: bool) {
        match which {
            Which::Mic => self.mic = on,
            Which::Desktop => self.desktop = on,
        }
    }

    fn toggle(&mut self, which: Which) {
        if !self.live {
            return;
        }
        let on = !self.is_on(which);
        self.force(which, on);
        self.actions.push(Action::Mute { which, muted: !on });
    }

    /// Apply list row `i`: Off, or add time to what is left (from now when off).
    fn choose(&mut self, i: usize) {
        self.stop_after = match OPTIONS.get(i) {
            Some((_, Some(add))) => {
                Some(self.stop_after.unwrap_or(self.recorded) + f64::from(*add))
            }
            _ => None,
        };
    }

    fn focus_order(&self) -> Vec<Target> {
        let mut v = vec![Target::Resume];
        if self.live {
            v.extend([Target::Mic, Target::Desktop]);
        }
        v.extend([Target::Chip, Target::Stop, Target::Close]);
        v
    }

    /// The hint under the panel for the hovered control, else the focused
    /// one (not while the list is open).
    pub fn tip(&self) -> Option<Tip> {
        if self.open {
            return None;
        }
        let t = self.hover.or(self.focus)?;
        let (name, key) = name_of(t)?;
        let (nw, kw) = self.tip_w[tip_index(t)];
        let p = self.layout.panel;
        let w = HINT_PAD + nw + TIP_GAP + kw + HINT_PAD;
        let pill = rect(p.x + (p.w - w) / 2.0, p.y + p.h + HINT_GAP, w, HINT_H);
        Some(Tip {
            pill,
            name,
            name_rect: rect(pill.x + HINT_PAD, pill.y, nw, HINT_H),
            key,
            keycap: rect(
                pill.x + HINT_PAD + nw + TIP_GAP,
                pill.y + (HINT_H - KEYCAP_H) / 2.0,
                kw,
                KEYCAP_H,
            ),
        })
    }

    fn in_list(&self, p: (f64, f64)) -> bool {
        self.open && inside(&self.list.panel, p)
    }

    pub fn hit(&self, p: (f64, f64)) -> Option<Target> {
        if self.open && inside(&self.list.panel, p) {
            return self
                .list
                .rows
                .iter()
                .position(|r| inside(r, p))
                .map(Target::Option);
        }
        let l = &self.layout;
        if inside(&l.resume.rect, p) {
            return Some(Target::Resume);
        }
        if self.live && inside(&l.mic, p) {
            return Some(Target::Mic);
        }
        if self.live && inside(&l.desktop, p) {
            return Some(Target::Desktop);
        }
        if inside(&l.chip.rect, p) {
            return Some(Target::Chip);
        }
        if inside(&l.stop.rect, p) {
            return Some(Target::Stop);
        }
        inside(&l.close, p).then_some(Target::Close)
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
        if self.open
            && !matches!(self.hover, Some(Target::Option(_) | Target::Chip))
            && !self.in_list(p)
        {
            self.open = false;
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

    fn open_list(&mut self) {
        self.open = true;
        self.list_sel = 0;
    }

    fn activate(&mut self, target: Target) {
        match target {
            Target::Resume => self.outcome = Some(Outcome::Resume),
            Target::Mic => self.toggle(Which::Mic),
            Target::Desktop => self.toggle(Which::Desktop),
            Target::Chip => {
                if self.open {
                    self.open = false;
                } else {
                    self.open_list();
                }
            }
            Target::Option(i) => {
                if std::mem::take(&mut self.open) {
                    self.choose(i);
                }
            }
            Target::Stop => self.outcome = Some(Outcome::Stop),
            Target::Close => self.outcome = Some(Outcome::Restore),
        }
    }

    #[cfg(test)]
    pub fn key(&mut self, key: Key) {
        self.key_with(key, false);
    }

    /// `modified`: Ctrl, Alt or Super is held. Then letters are not ours;
    /// the other keys still work.
    pub fn key_with(&mut self, key: Key, modified: bool) {
        if self.open {
            self.list_key(key, modified);
            return;
        }
        match key {
            Key::Char(_) if modified => {}
            Key::Enter => match self.focus {
                Some(t) => self.activate(t),
                None => self.activate(Target::Resume),
            },
            Key::Space => {
                if let Some(t) = self.focus {
                    self.activate(t);
                }
            }
            Key::Escape => self.activate(Target::Close),
            Key::Tab => self.tab(1),
            Key::BackTab => self.tab(-1),
            Key::Arrow(dir) => self.arrow(dir),
            Key::Char(c) => match c.to_ascii_lowercase() {
                'm' => self.toggle(Which::Mic),
                'a' => self.toggle(Which::Desktop),
                'd' => self.open_list(),
                'p' => self.outcome = Some(Outcome::StayPaused),
                's' => self.outcome = Some(Outcome::Stop),
                _ => {}
            },
        }
    }

    fn arrow(&mut self, dir: Dir) {
        let order = self.focus_order();
        let by = match dir {
            Dir::Left => -1,
            Dir::Right => 1,
            Dir::Up | Dir::Down => 0,
        };
        self.focus = Some(
            match self.focus.and_then(|t| order.iter().position(|&o| o == t)) {
                None => Target::Resume,
                Some(i) => order[(i as isize + by).clamp(0, order.len() as isize - 1) as usize],
            },
        );
    }

    fn tab(&mut self, by: isize) {
        let order = self.focus_order();
        let n = order.len() as isize;
        let i = match self.focus.and_then(|t| order.iter().position(|&o| o == t)) {
            Some(i) => (i as isize + by).rem_euclid(n),
            None if by > 0 => 0,
            None => n - 1,
        };
        self.focus = Some(order[i as usize]);
    }

    /// Keys while the list is open: it is modal. D steps through it too.
    fn list_key(&mut self, key: Key, modified: bool) {
        let n = OPTIONS.len();
        match key {
            Key::Escape | Key::Tab | Key::BackTab => self.open = false,
            Key::Arrow(Dir::Up) => self.list_sel = (self.list_sel + n - 1) % n,
            Key::Arrow(Dir::Down) => self.list_sel = (self.list_sel + 1) % n,
            Key::Char(c) if !modified && c.eq_ignore_ascii_case(&'d') => {
                self.list_sel = (self.list_sel + 1) % n
            }
            Key::Enter | Key::Space => self.activate(Target::Option(self.list_sel)),
            _ => {}
        }
    }

    /// The compositor closed the surface: leave as Esc would.
    pub fn cancel(&mut self) {
        self.outcome.get_or_insert(Outcome::Restore);
    }
}

fn compute_layout(
    input: &Input,
    base_px: f64,
    measure: &dyn Fn(&str, f64) -> f64,
) -> (Layout, ListLayout) {
    let time_w = measure("88:88", TIME_PX)
        .max(measure(&clock_text(input.recorded), TIME_PX))
        .max(measure(SUB, SUB_PX))
        .ceil();
    let resume_text_w = measure("Resume", base_px).ceil();
    let resume_w = BUTTON_PAD + PLAY + BUTTON_ICON_GAP + resume_text_w + BUTTON_PAD + 2.0;
    let chip_text_w = measure("88:88 left", base_px)
        .max(measure("Off", base_px))
        .max(measure(
            &left_text(input.stop_after.unwrap_or(0.0)),
            base_px,
        ))
        .ceil();
    let chip_w = (CHIP_PAD_L
        + CHIP_ICON
        + CHIP_INNER_GAP
        + chip_text_w
        + CHIP_INNER_GAP
        + CHIP_CHEVRON
        + CHIP_PAD_R)
        .ceil();
    let stop_text_w = measure("Stop & save", base_px).ceil();
    let stop_w = BUTTON_PAD + STOP_SQUARE + BUTTON_ICON_GAP + stop_text_w + BUTTON_PAD + 2.0;

    let option_w = OPTIONS
        .iter()
        .map(|(l, _)| measure(l, base_px))
        .fold(0.0, f64::max);
    let list_need = 2.0 * LIST_PAD + ROW_PAD_L + option_w.ceil() + ROW_PAD_R;
    let list_h = 2.0 * LIST_PAD + OPTIONS.len() as f64 * ROW_H;

    let divider = 2.0 * DIVIDER_GAP + 1.0;
    let panel_w = (PAD_X
        + DOT
        + DOT_GAP
        + time_w
        + divider
        + resume_w
        + divider
        + ROW
        + TOGGLE_GAP
        + ROW
        + GAP
        + chip_w
        + divider
        + stop_w
        + GAP
        + CLOSE
        + PAD_X
        - 2.0)
        .ceil();
    let panel_h = 2.0 * PAD_Y + ROW;

    // the same room above as below, so the panel sits in the middle of the surface
    let below = LIST_GAP + list_h + SHADOW;
    let (ox, oy) = (SHADOW, below);
    let mid = oy + panel_h / 2.0;
    let mut x = ox + PAD_X;

    let dot = rect(x, mid - DOT / 2.0, DOT, DOT);
    x += DOT + DOT_GAP;
    let time = rect(x, mid - 17.0, time_w, 18.0);
    let sub = rect(x, mid + 1.0, time_w, 14.0);
    x += time_w + DIVIDER_GAP;
    let mut dividers = [rect(0.0, 0.0, 0.0, 0.0); 3];
    let mut put_divider = |x: &mut f64, i: usize| {
        dividers[i] = rect(*x, mid - 14.0, 1.0, 28.0);
        *x += 1.0 + DIVIDER_GAP;
    };
    put_divider(&mut x, 0);

    let button = |x: f64, w: f64, icon_w: f64, text_w: f64| {
        let r = rect(x, mid - BUTTON_H / 2.0, w, BUTTON_H);
        let icon = rect(r.x + BUTTON_PAD, mid - icon_w / 2.0, icon_w, icon_w);
        let text = rect(icon.x + icon_w + BUTTON_ICON_GAP, r.y, text_w, BUTTON_H);
        ButtonLayout {
            rect: r,
            icon,
            text,
        }
    };
    let resume = button(x, resume_w, PLAY, resume_text_w);
    x += resume_w + DIVIDER_GAP;
    put_divider(&mut x, 1);

    let mic = rect(x, mid - ROW / 2.0, ROW, ROW);
    x += ROW + TOGGLE_GAP;
    let desktop = rect(x, mid - ROW / 2.0, ROW, ROW);
    x += ROW + GAP;

    let chip_r = rect(x, mid - CHIP_H / 2.0, chip_w, CHIP_H);
    let icon = rect(
        chip_r.x + CHIP_PAD_L,
        chip_r.y + (CHIP_H - CHIP_ICON) / 2.0,
        CHIP_ICON,
        CHIP_ICON,
    );
    let chevron = rect(
        chip_r.x + chip_r.w - CHIP_PAD_R - CHIP_CHEVRON,
        chip_r.y + (CHIP_H - CHIP_CHEVRON) / 2.0,
        CHIP_CHEVRON,
        CHIP_CHEVRON,
    );
    let tx = icon.x + CHIP_ICON + CHIP_INNER_GAP;
    let chip = ChipLayout {
        field: Field::Duration,
        rect: chip_r,
        icon,
        text: rect(tx, chip_r.y, chevron.x - CHIP_INNER_GAP - tx, CHIP_H),
        chevron,
    };
    x += chip_w + DIVIDER_GAP;
    put_divider(&mut x, 2);

    let stop = button(x, stop_w, STOP_SQUARE, stop_text_w);
    x += stop_w + GAP;
    let close = rect(x, mid - CLOSE / 2.0, CLOSE, CLOSE);

    let list_w = chip_r.w.max(list_need);
    let list_panel = rect(
        chip_r.x + chip_r.w - list_w,
        oy + panel_h + LIST_GAP,
        list_w,
        list_h,
    );
    let rows = (0..OPTIONS.len())
        .map(|i| {
            rect(
                list_panel.x + LIST_PAD,
                list_panel.y + LIST_PAD + i as f64 * ROW_H,
                list_w - 2.0 * LIST_PAD,
                ROW_H,
            )
        })
        .collect();
    let list = ListLayout {
        field: Field::Duration,
        panel: list_panel,
        rows,
    };

    let layout = Layout {
        size: (panel_w + 2.0 * SHADOW, panel_h + 2.0 * below),
        panel: rect(ox, oy, panel_w, panel_h),
        dot,
        time,
        sub,
        dividers,
        resume,
        mic,
        desktop,
        chip,
        stop,
        close,
    };
    (layout, list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(s: &str, px: f64) -> f64 {
        s.chars().count() as f64 * px * 0.55
    }

    fn input() -> Input {
        Input {
            recorded: 133.0,
            stop_after: Some(240.0),
            mic: true,
            desktop: false,
            live: true,
        }
    }

    fn strip() -> Strip {
        Strip::new(input(), 13.0, &measure)
    }

    fn centre(r: &RectF) -> (f64, f64) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    fn click(s: &mut Strip, p: (f64, f64)) {
        s.press(p);
        s.release(p);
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
    fn texts() {
        assert_eq!(clock_text(133.9), "02:13");
        assert_eq!(clock_text(-4.0), "00:00");
        assert_eq!(clock_text(3725.0), "62:05");
        assert_eq!(left_text(107.0), "1:47 left");
        assert_eq!(left_text(106.2), "1:47 left");
        assert_eq!(left_text(-3.0), "0:00 left");
        assert_eq!(left_text(3723.0), "1:02:03 left");
        let s = strip();
        assert_eq!(s.chip_label(), "1:47 left");
        assert_eq!(
            Strip::new(
                Input {
                    stop_after: None,
                    ..input()
                },
                13.0,
                &measure
            )
            .chip_label(),
            "Off"
        );
    }

    #[test]
    fn layout_is_one_row_inside_the_panel_without_overlaps() {
        let s = strip();
        let l = s.layout();
        let panel = l.panel;
        assert!(contains(
            &RectF {
                x: 0.0,
                y: 0.0,
                w: l.size.0,
                h: l.size.1
            },
            &panel
        ));
        // centred in the surface both ways
        assert!(
            (panel.x * 2.0 + panel.w - l.size.0).abs() < 1e-6
                && (panel.y * 2.0 + panel.h - l.size.1).abs() < 1e-6
        );
        let parts = [
            l.dot,
            l.time,
            l.sub,
            l.resume.rect,
            l.mic,
            l.desktop,
            l.chip.rect,
            l.stop.rect,
            l.close,
            l.dividers[0],
            l.dividers[1],
            l.dividers[2],
        ];
        for (i, a) in parts.iter().enumerate() {
            assert!(contains(&panel, a), "{i}: {a:?}");
            for b in &parts[i + 1..] {
                assert!(!overlap(a, b), "{a:?} {b:?}");
            }
        }
        // time above sub-line, both left of the first divider
        assert!(l.time.y + l.time.h <= l.sub.y + 1e-9 && l.time.x + l.time.w <= l.dividers[0].x);
        // left to right, as designed
        let xs = [
            l.dot.x,
            l.time.x,
            l.resume.rect.x,
            l.mic.x,
            l.desktop.x,
            l.chip.rect.x,
            l.stop.rect.x,
            l.close.x,
        ];
        assert!(xs.windows(2).all(|w| w[0] < w[1]), "{xs:?}");
        // text boxes sit inside their buttons
        assert!(contains(&l.resume.rect, &l.resume.text) && contains(&l.stop.rect, &l.stop.text));
        assert!(contains(&l.chip.rect, &l.chip.text));
    }

    #[test]
    fn the_list_hangs_under_the_chip_inside_the_surface() {
        let mut s = strip();
        let l = s.layout().clone();
        click(&mut s, centre(&l.chip.rect));
        let list = s.list().unwrap().clone();
        assert!(contains(
            &RectF {
                x: 0.0,
                y: 0.0,
                w: l.size.0,
                h: l.size.1
            },
            &list.panel
        ));
        assert!(list.panel.y >= l.panel.y + l.panel.h);
        assert!((list.panel.x + list.panel.w - (l.chip.rect.x + l.chip.rect.w)).abs() < 1e-6);
        assert_eq!(list.rows.len(), 4);
        for r in &list.rows {
            assert!(contains(&list.panel, r));
        }
    }

    #[test]
    fn enter_resumes_and_esc_restores() {
        let mut s = strip();
        s.key(Key::Enter);
        assert_eq!(s.outcome, Some(Outcome::Resume));
        let mut s = strip();
        s.key(Key::Escape);
        assert_eq!(s.outcome, Some(Outcome::Restore));
        let mut s = strip();
        s.key(Key::Char('p'));
        assert_eq!(s.outcome, Some(Outcome::StayPaused));
        let mut s = strip();
        s.key(Key::Char('S'));
        assert_eq!(s.outcome, Some(Outcome::Stop));
        // the compositor closing it counts as Esc
        let mut s = strip();
        s.cancel();
        assert_eq!(s.outcome, Some(Outcome::Restore));
    }

    #[test]
    fn buttons_click_like_their_keys() {
        for (pick, want) in [
            (0, Outcome::Resume),
            (1, Outcome::Stop),
            (2, Outcome::Restore),
        ] {
            let mut s = strip();
            let l = s.layout().clone();
            let r = [l.resume.rect, l.stop.rect, l.close][pick];
            click(&mut s, centre(&r));
            assert_eq!(s.outcome, Some(want));
        }
        // press on one, release on another: nothing
        let mut s = strip();
        let l = s.layout().clone();
        s.press(centre(&l.resume.rect));
        s.release(centre(&l.stop.rect));
        assert_eq!(s.outcome, None);
    }

    #[test]
    fn mic_and_desktop_toggle_at_once_and_ask_for_the_mute() {
        let mut s = strip();
        assert!(s.is_on(Which::Mic) && !s.is_on(Which::Desktop));
        s.key(Key::Char('m'));
        assert!(!s.is_on(Which::Mic));
        s.key(Key::Char('A'));
        assert!(s.is_on(Which::Desktop));
        assert_eq!(
            s.take_actions(),
            [
                Action::Mute {
                    which: Which::Mic,
                    muted: true
                },
                Action::Mute {
                    which: Which::Desktop,
                    muted: false
                }
            ]
        );
        assert!(s.take_actions().is_empty());
        let l = s.layout().clone();
        click(&mut s, centre(&l.mic));
        assert!(s.is_on(Which::Mic));
        assert_eq!(
            s.take_actions(),
            [Action::Mute {
                which: Which::Mic,
                muted: false
            }]
        );
        // a refused mute is taken back
        s.force(Which::Mic, false);
        assert!(!s.is_on(Which::Mic));
        assert_eq!(s.outcome, None);
    }

    #[test]
    fn toggles_are_dead_without_live_routing() {
        let mut s = Strip::new(
            Input {
                live: false,
                ..input()
            },
            13.0,
            &measure,
        );
        let l = s.layout().clone();
        assert_eq!(s.hit(centre(&l.mic)), None);
        assert_eq!(s.hit(centre(&l.desktop)), None);
        click(&mut s, centre(&l.mic));
        s.key(Key::Char('m'));
        s.key(Key::Char('a'));
        assert!(s.take_actions().is_empty());
        assert!(s.is_on(Which::Mic) && !s.is_on(Which::Desktop));
        // not in the focus ring either
        for _ in 0..10 {
            s.key(Key::Tab);
            assert!(!matches!(s.focus, Some(Target::Mic | Target::Desktop)));
        }
    }

    #[test]
    fn modifier_letters_are_ignored() {
        let mut s = strip();
        for c in ['m', 'a', 'd', 'p', 's'] {
            s.key_with(Key::Char(c), true);
        }
        assert!(s.take_actions().is_empty() && s.outcome.is_none() && !s.open);
        // but Escape still works
        s.key_with(Key::Escape, true);
        assert_eq!(s.outcome, Some(Outcome::Restore));
    }

    #[test]
    fn auto_stop_adds_to_what_is_left_or_starts_from_now() {
        let mut s = strip();
        assert_eq!(s.stop_after(), Some(240.0));
        // D opens the list; Down then Enter picks +1m: 240 + 60
        s.key(Key::Char('d'));
        assert!(s.open);
        s.key(Key::Arrow(Dir::Down));
        s.key(Key::Arrow(Dir::Down));
        s.key(Key::Enter);
        assert!(!s.open);
        assert_eq!(s.stop_after(), Some(300.0));
        assert_eq!(s.chip_label(), "2:47 left");
        // Off, then +30s counts from the recorded time (133)
        s.key(Key::Char('d'));
        s.key(Key::Enter);
        assert_eq!(s.stop_after(), None);
        s.key(Key::Char('d'));
        s.key(Key::Arrow(Dir::Down));
        s.key(Key::Enter);
        assert_eq!(s.stop_after(), Some(163.0));
        assert_eq!(s.chip_label(), "0:30 left");
        // +5m
        let l = s.layout().clone();
        click(&mut s, centre(&l.chip.rect));
        let row = s.list().unwrap().rows[3];
        click(&mut s, centre(&row));
        assert_eq!(s.stop_after(), Some(463.0));
        assert_eq!(s.outcome, None);
    }

    #[test]
    fn d_steps_through_the_open_list_and_esc_only_closes_it() {
        let mut s = strip();
        s.key(Key::Char('d'));
        assert_eq!(s.list_sel, 0);
        s.key(Key::Char('d'));
        s.key(Key::Char('D'));
        assert_eq!(s.list_sel, 2);
        s.key(Key::Char('d'));
        s.key(Key::Char('d'));
        assert_eq!(s.list_sel, 0);
        // other letters do nothing while it is open
        s.key(Key::Char('s'));
        s.key(Key::Char('m'));
        assert!(s.outcome.is_none() && s.take_actions().is_empty());
        s.key(Key::Escape);
        assert!(!s.open && s.outcome.is_none());
        assert_eq!(s.stop_after(), Some(240.0));
    }

    #[test]
    fn clicking_away_closes_the_list_and_does_nothing_else() {
        let mut s = strip();
        let l = s.layout().clone();
        click(&mut s, centre(&l.chip.rect));
        assert!(s.open);
        click(&mut s, centre(&l.stop.rect));
        assert!(!s.open);
        assert_eq!(s.outcome, None);
        // the chip again closes it
        click(&mut s, centre(&l.chip.rect));
        click(&mut s, centre(&l.chip.rect));
        assert!(!s.open);
    }

    #[test]
    fn focus_ring_and_keys() {
        let mut s = strip();
        assert_eq!(s.focus, None);
        s.key(Key::Tab);
        assert_eq!(s.focus, Some(Target::Resume));
        s.key(Key::Arrow(Dir::Right));
        s.key(Key::Arrow(Dir::Right));
        assert_eq!(s.focus, Some(Target::Desktop));
        // Space activates the focused toggle; Enter does too
        s.key(Key::Space);
        assert!(s.is_on(Which::Desktop));
        s.key(Key::Arrow(Dir::Right));
        assert_eq!(s.focus, Some(Target::Chip));
        s.key(Key::Enter);
        assert!(s.open);
        s.key(Key::Escape);
        s.key(Key::Arrow(Dir::Right));
        s.key(Key::Arrow(Dir::Right));
        s.key(Key::Arrow(Dir::Right));
        assert_eq!(s.focus, Some(Target::Close));
        s.key(Key::Tab);
        assert_eq!(s.focus, Some(Target::Resume));
        s.key(Key::BackTab);
        assert_eq!(s.focus, Some(Target::Close));
        // Enter on the focused Stop stops, on nothing focused resumes
        s.key(Key::Arrow(Dir::Left));
        assert_eq!(s.focus, Some(Target::Stop));
        s.key(Key::Enter);
        assert_eq!(s.outcome, Some(Outcome::Stop));
        // a click clears the ring
        let mut s = strip();
        s.key(Key::Tab);
        s.press((0.0, 0.0));
        assert_eq!(s.focus, None);
    }

    #[test]
    fn hover_shows_a_hint_with_the_key() {
        let mut s = strip();
        assert!(s.tip().is_none());
        let l = s.layout().clone();
        s.motion(centre(&l.mic));
        let tip = s.tip().unwrap();
        assert_eq!((tip.name, tip.key), ("Microphone", TipKey::Char('M')));
        assert!(tip.pill.y >= l.panel.y + l.panel.h);
        assert!(contains(
            &RectF {
                x: 0.0,
                y: 0.0,
                w: l.size.0,
                h: l.size.1
            },
            &tip.pill
        ));
        assert!(contains(&tip.pill, &tip.name_rect) && contains(&tip.pill, &tip.keycap));
        s.motion(centre(&l.resume.rect));
        assert_eq!(s.tip().unwrap().key, TipKey::Enter);
        s.motion(centre(&l.close));
        assert_eq!(s.tip().unwrap().key, TipKey::Esc);
        // not while the list is open; the focused control otherwise
        s.leave();
        s.key(Key::Tab);
        assert_eq!(s.tip().unwrap().name, "Resume");
        s.key(Key::Char('d'));
        assert!(s.tip().is_none());
        assert_eq!(s.cursor(), Cursor::Default);
        s.motion(centre(&l.stop.rect));
        assert_eq!(s.cursor(), Cursor::Pointer);
    }
}
