//! The selection editor: what the pointer and keys do to the selection, and
//! where the size label and the action bar go. Pure logic in logical
//! compositor coordinates; wayland.rs feeds it events and paints the result.

use std::rc::Rc;

use crate::draw::{self, Stroke, Tool};
use crate::image::Rect;
use crate::paint::Font;

/// Font size of the label and the buttons, in logical px.
pub const TEXT_PX: f32 = 13.0;
/// The size label is exactly as tall as the toolbar next to it.
pub const LABEL_H: f64 = TOOLBAR_H;
/// Height of tooltips.
const TIP_H: f64 = 24.0;
const LABEL_PAD_X: f64 = 8.0;
pub const BUTTON_H: f64 = 30.0;
const BUTTON_PAD_X: f64 = 14.0;
pub const BAR_PAD: f64 = 4.0;
const BUTTON_GAP: f64 = 2.0;
const BAR_H: f64 = BUTTON_H + 2.0 * BAR_PAD;
/// Space between the selection and the label or bar.
const GAP: f64 = 8.0;
/// How close to a monitor edge the label and bar may sit.
const MARGIN: f64 = 6.0;
pub const HANDLE_R: f64 = 5.0;
/// How far from a handle a press still grabs it.
const HANDLE_HIT: f64 = 10.0;
/// A press and release closer than this (logical px) is a click, not a drag.
const CLICK_SLOP: f64 = 3.0;
const DOUBLE_CLICK_MS: u32 = 400;
/// Toolbar buttons are square, this many logical px.
pub const TOOL_SIZE: f64 = 28.0;
const TOOL_PAD: f64 = 3.0;
/// Height of the toolbar (and of the size label).
pub const TOOLBAR_H: f64 = TOOL_SIZE + 2.0 * TOOL_PAD;
const TOOL_GROUP_GAP: f64 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Whatever the command line asked for: copy and save unless told otherwise.
    Default,
    Copy,
    Save,
    /// Upload and reverse image search.
    Search,
    /// Read the text in the capture (OCR) and copy it.
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Pending,
    Done(Rect, Action),
    Cancelled,
}

/// What the editor is for: a screenshot (drawing, copy, save, search, text) or
/// picking the region of a screen recording (selection only, `Record · Cancel`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Screenshot,
    Record,
}

/// The action bar's buttons for `mode`; `None` is Cancel. In record mode the
/// first button's action (`Action::Default`) is "start recording".
pub fn buttons(mode: Mode) -> &'static [(&'static str, Option<Action>)] {
    match mode {
        Mode::Screenshot => &BUTTONS,
        Mode::Record => &RECORD_BUTTONS,
    }
}

const RECORD_BUTTONS: [(&str, Option<Action>); 2] =
    [("Record", Some(Action::Default)), ("Cancel", None)];

pub const BUTTONS: [(&str, Option<Action>); 5] = [
    ("Copy", Some(Action::Copy)),
    ("Save", Some(Action::Save)),
    ("Search", Some(Action::Search)),
    ("Text", Some(Action::Text)),
    ("Cancel", None),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    NW,
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
}

impl Handle {
    pub const ALL: [Handle; 8] = [
        Handle::NW,
        Handle::N,
        Handle::NE,
        Handle::E,
        Handle::SE,
        Handle::S,
        Handle::SW,
        Handle::W,
    ];

    pub fn point(self, r: Rect) -> (f64, f64) {
        let (l, t, rt, b) = (r.x as f64, r.y as f64, r.right() as f64, r.bottom() as f64);
        let (cx, cy) = ((l + rt) / 2.0, (t + b) / 2.0);
        match self {
            Handle::NW => (l, t),
            Handle::N => (cx, t),
            Handle::NE => (rt, t),
            Handle::E => (rt, cy),
            Handle::SE => (rt, b),
            Handle::S => (cx, b),
            Handle::SW => (l, b),
            Handle::W => (l, cy),
        }
    }

    /// Which edges (left, right, top, bottom) this handle drags.
    fn edges(self) -> (bool, bool, bool, bool) {
        match self {
            Handle::NW => (true, false, true, false),
            Handle::N => (false, false, true, false),
            Handle::NE => (false, true, true, false),
            Handle::E => (false, true, false, false),
            Handle::SE => (false, true, false, true),
            Handle::S => (false, false, false, true),
            Handle::SW => (true, false, false, true),
            Handle::W => (true, false, false, false),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    Default,
    Crosshair,
    Move,
    Grabbing,
    Resize(Handle),
    Pointer,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Enter,
    Escape,
    Copy,
    Save,
    Search,
    Text,
    Left,
    Right,
    Up,
    Down,
    /// Switch to a drawing tool, or back to selecting if it is the active one.
    Tool(Tool),
    /// Pick a palette colour.
    Color(usize),
    Undo,
    Redo,
    /// A typed character; only sent while `Editor::typing`.
    Char(char),
    Backspace,
}

impl Key {
    /// Nudging and typing repeat while held; Enter, Escape, Copy and Save must not.
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Key::Left | Key::Right | Key::Up | Key::Down | Key::Char(_) | Key::Backspace
        )
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
}

/// A box in logical coordinates; unlike `Rect`, not snapped to whole pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectF {
    fn contains(&self, (x, y): (f64, f64)) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    fn overlaps(&self, o: &RectF) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }

    fn outer(&self) -> Rect {
        let x = self.x.floor() as i32;
        let y = self.y.floor() as i32;
        Rect::new(
            x,
            y,
            (self.x + self.w).ceil() as i32 - x,
            (self.y + self.h).ceil() as i32 - y,
        )
    }
}

pub struct Monitor {
    pub rect: Rect,
    /// physical pixels per logical pixel
    pub scale: f64,
}

/// Something on the toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Tool(Tool),
    /// index into `draw::PALETTE`
    Color(usize),
    Undo,
    Redo,
}

impl Item {
    /// The toolbar, left to right; `None` is a gap between groups.
    const ROW: [Option<Item>; 17] = [
        Some(Item::Tool(Tool::Pen)),
        Some(Item::Tool(Tool::Arrow)),
        Some(Item::Tool(Tool::Rect)),
        Some(Item::Tool(Tool::Ellipse)),
        Some(Item::Tool(Tool::Triangle)),
        Some(Item::Tool(Tool::Text)),
        Some(Item::Tool(Tool::Marker)),
        Some(Item::Tool(Tool::Pixelate)),
        None,
        Some(Item::Color(0)),
        Some(Item::Color(1)),
        Some(Item::Color(2)),
        Some(Item::Color(3)),
        Some(Item::Color(4)),
        None,
        Some(Item::Undo),
        Some(Item::Redo),
    ];

    /// The tooltip: what it is and its key.
    pub fn tip(self) -> String {
        match self {
            Item::Tool(t) => format!("{}   {}", t.name(), t.key()),
            Item::Color(i) => format!("{}   {}", draw::COLOR_NAMES[i], i + 1),
            Item::Undo => "Undo   Ctrl+Z".into(),
            Item::Redo => "Redo   Ctrl+Shift+Z".into(),
        }
    }

    fn key(self) -> Key {
        match self {
            Item::Tool(t) => Key::Tool(t),
            Item::Color(i) => Key::Color(i),
            Item::Undo => Key::Undo,
            Item::Redo => Key::Redo,
        }
    }
}

/// The drawing toolbar, right after the size label.
#[derive(Debug, PartialEq)]
pub struct Toolbar {
    pub rect: RectF,
    pub items: Vec<(RectF, Item)>,
    pub tool: Option<Tool>,
    pub color: usize,
    pub can_undo: bool,
    pub can_redo: bool,
    /// index into `items`
    pub hover: Option<usize>,
    pub pressed: Option<usize>,
    /// the hovered item's name and key
    pub tip: Option<(RectF, String)>,
}

/// Everything there is to paint, in logical coordinates.
#[derive(Debug, PartialEq)]
pub struct Layout {
    pub mode: Mode,
    /// the selection, or the window a click would take when there is none
    pub sel: Option<Rect>,
    pub handles: bool,
    pub label: Option<(RectF, String)>,
    /// the bar and each button in it
    pub bar: Option<(RectF, Vec<RectF>)>,
    pub hover: Option<usize>,
    pub pressed: Option<usize>,
    /// the drawing toolbar, next to the size label
    pub tools: Option<Toolbar>,
    /// finished drawings, and the one being drawn
    pub strokes: Rc<Vec<Stroke>>,
    pub live: Option<Stroke>,
}

impl Layout {
    /// The area this layout paints on, for working out what to redraw.
    pub fn bounds(&self) -> Option<Rect> {
        let pad = (HANDLE_R + 3.0).ceil() as i32;
        let mut parts = Vec::new();
        if let Some(s) = self.sel {
            parts.push(Rect::new(
                s.x - pad,
                s.y - pad,
                s.w + 2 * pad,
                s.h + 2 * pad,
            ));
        }
        if let Some((r, _)) = &self.label {
            parts.push(r.outer());
        }
        if let Some((r, _)) = &self.bar {
            parts.push(r.outer());
        }
        // drawings are clipped to the selection, so `sel` already covers them
        if let Some(tb) = &self.tools {
            parts.push(tb.rect.outer());
            if let Some((r, _)) = &tb.tip {
                parts.push(r.outer());
            }
        }
        parts.into_iter().reduce(|a, b| a.union(&b))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    None,
    New {
        anchor: (f64, f64),
    },
    Move {
        start: (f64, f64),
        orig: Rect,
    },
    Resize {
        handle: Handle,
        start: (f64, f64),
        orig: Rect,
    },
    Button(usize),
    /// pressed on toolbar item `n`
    Item(usize),
    /// drawing with the active tool; the stroke itself is `Editor::live`
    Draw,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Button(usize),
    Item(usize),
    Handle(Handle),
    Inside,
    Outside,
}

pub struct Editor {
    mode: Mode,
    monitors: Vec<Monitor>,
    desktop: Rect,
    /// windows a click can take, topmost first
    windows: Vec<Rect>,
    sel: Option<Rect>,
    drag: Drag,
    pointer: Option<(f64, f64)>,
    /// time of the last press inside the selection, for double-clicks
    last_press: Option<u32>,
    /// finish as soon as a drag ends, the way slurp does
    instant: bool,
    /// the active drawing tool; only ever set while there is a selection
    tool: Option<Tool>,
    /// activated once, when the first selection is made (`region --edit`)
    start_tool: Option<Tool>,
    /// index into `draw::PALETTE`
    color: usize,
    strokes: Rc<Vec<Stroke>>,
    /// undone strokes, for redo; cleared by drawing something new
    undone: Vec<Stroke>,
    live: Option<Stroke>,
    /// the text being typed (Text tool); `Some` means the keyboard is text input
    typing: Option<Stroke>,
    /// Shift is held: boxes being drawn snap to squares
    shift: bool,
    pub outcome: Outcome,
}

fn text_width(font: Option<&Font>, s: &str) -> f64 {
    match font {
        Some(f) => f.measure(s, f.size) as f64,
        None => s.chars().count() as f64 * TEXT_PX as f64 * 0.55,
    }
}

impl Editor {
    /// `windows` are the rectangles a click snaps to, topmost first.
    pub fn new(monitors: Vec<Monitor>, windows: Vec<Rect>, instant: bool) -> Self {
        let desktop = monitors
            .iter()
            .map(|m| m.rect)
            .reduce(|a, b| a.union(&b))
            .unwrap_or(Rect::new(0, 0, 0, 0));
        let windows = windows
            .iter()
            .filter_map(|w| w.intersect(&desktop))
            .collect();
        Self {
            mode: Mode::Screenshot,
            monitors,
            desktop,
            windows,
            sel: None,
            drag: Drag::None,
            pointer: None,
            last_press: None,
            instant,
            tool: None,
            start_tool: None,
            color: draw::DEFAULT_COLOR,
            strokes: Rc::new(Vec::new()),
            undone: Vec::new(),
            live: None,
            typing: None,
            shift: false,
            outcome: Outcome::Pending,
        }
    }

    /// Pick a recording region instead of taking a screenshot: no drawing,
    /// no toolbar, only `Record` and `Cancel` (Enter and a double-click record).
    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// Start in drawing mode: `tool` is activated as soon as the first
    /// selection exists. Leaving the tool (Escape) and selecting again does
    /// not bring it back.
    pub fn with_start_tool(mut self, tool: Option<Tool>) -> Self {
        self.start_tool = tool;
        self
    }

    /// The monitor containing the point, or else the nearest one.
    fn monitor_near(&self, (x, y): (f64, f64)) -> &Monitor {
        let dist = |m: &Monitor| {
            let r = m.rect;
            let dx = (r.x as f64 - x).max(0.0).max(x - r.right() as f64);
            let dy = (r.y as f64 - y).max(0.0).max(y - r.bottom() as f64);
            // the far edges are exclusive: a point on one belongs to the next monitor
            if r.contains(x, y) {
                -1.0
            } else {
                dx * dx + dy * dy
            }
        };
        self.monitors
            .iter()
            .min_by(|a, b| dist(a).total_cmp(&dist(b)))
            .expect("at least one monitor")
    }

    fn window_at(&self, (x, y): (f64, f64)) -> Option<Rect> {
        self.windows.iter().copied().find(|w| w.contains(x, y))
    }

    /// What a click would select now, shown while there is no selection: the
    /// window under the pointer (or under the press, until it becomes a drag).
    fn candidate(&self) -> Option<Rect> {
        if self.sel.is_some() {
            return None;
        }
        match self.drag {
            Drag::None => self.pointer.and_then(|p| self.window_at(p)),
            Drag::New { anchor } => self.window_at(anchor),
            _ => None,
        }
    }

    /// Size the capture will come out at, in physical pixels.
    fn pixel_size(&self, sel: Rect) -> (i64, i64) {
        let scale = self
            .monitors
            .iter()
            .filter(|m| m.rect.intersect(&sel).is_some())
            .map(|m| m.scale)
            .fold(1.0_f64, f64::max);
        (
            (sel.w as f64 * scale).round() as i64,
            (sel.h as f64 * scale).round() as i64,
        )
    }

    pub fn layout(&self, font: Option<&Font>) -> Layout {
        let candidate = self.candidate();
        let Some(sel) = self.sel.or(candidate) else {
            return Layout {
                mode: self.mode,
                sel: None,
                handles: false,
                label: None,
                bar: None,
                hover: None,
                pressed: None,
                tools: None,
                strokes: self.strokes.clone(),
                live: None,
            };
        };
        let preview = candidate.is_some();
        let (l, t, r, b) = (
            sel.x as f64,
            sel.y as f64,
            sel.right() as f64,
            sel.bottom() as f64,
        );
        let cx = (l + r) / 2.0;
        let idle = !preview && matches!(self.drag, Drag::None | Drag::Button(_) | Drag::Item(_));

        // the action bar: below, else above, else inside along the bottom
        let bar = idle.then(|| {
            let widths: Vec<f64> = buttons(self.mode)
                .iter()
                .map(|(s, _)| text_width(font, s) + 2.0 * BUTTON_PAD_X)
                .collect();
            let w =
                widths.iter().sum::<f64>() + BUTTON_GAP * (widths.len() - 1) as f64 + 2.0 * BAR_PAD;

            let below = self.monitor_near((cx, b - 1.0)).rect;
            let above = self.monitor_near((cx, t)).rect;
            let y = if b + GAP + BAR_H <= below.bottom() as f64 - MARGIN {
                b + GAP
            } else if t - GAP - BAR_H >= above.y as f64 + MARGIN {
                t - GAP - BAR_H
            } else {
                (b - GAP - BAR_H).clamp(
                    below.y as f64 + MARGIN,
                    below.bottom() as f64 - MARGIN - BAR_H,
                )
            };
            let mon = if y >= t { below } else { above };
            let x = (r - w)
                .min(mon.right() as f64 - MARGIN - w)
                .max(mon.x as f64 + MARGIN);

            let bar = RectF { x, y, w, h: BAR_H };
            let mut bx = x + BAR_PAD;
            let buttons = widths
                .iter()
                .map(|&bw| {
                    let rect = RectF {
                        x: bx,
                        y: y + BAR_PAD,
                        w: bw,
                        h: BUTTON_H,
                    };
                    bx += bw + BUTTON_GAP;
                    rect
                })
                .collect::<Vec<_>>();
            (bar, buttons)
        });

        // the size label: above the top-left corner, else just inside it
        let (pw, ph) = self.pixel_size(sel);
        let text = format!("{pw} × {ph}");
        let w = text_width(font, &text) + 2.0 * LABEL_PAD_X;
        let mon = self.monitor_near((l, t)).rect;
        let x = l
            .min(mon.right() as f64 - MARGIN - w)
            .max(mon.x as f64 + MARGIN);
        let mut label = RectF {
            x,
            y: t - GAP - LABEL_H,
            w,
            h: LABEL_H,
        };
        let collides = bar.as_ref().is_some_and(|(b, _)| b.overlaps(&label));
        if label.y < mon.y as f64 + MARGIN || collides {
            label.x = (l + GAP)
                .min(mon.right() as f64 - MARGIN - w)
                .max(mon.x as f64 + MARGIN);
            label.y = t.max(mon.y as f64) + GAP;
        }

        let hover = match (self.drag, self.pointer) {
            (Drag::None, Some(p)) => bar
                .as_ref()
                .and_then(|(_, bs)| bs.iter().position(|b| b.contains(p))),
            _ => None,
        };
        let pressed = match self.drag {
            Drag::Button(i) => Some(i),
            _ => None,
        };

        // the toolbar sits right after the label, on the same top and bottom edges
        let tools = (idle && self.mode == Mode::Screenshot).then(|| {
            let slots = Item::ROW.len() as f64;
            let gaps = Item::ROW.iter().filter(|i| i.is_none()).count() as f64;
            let w = (slots - gaps) * TOOL_SIZE + gaps * TOOL_GROUP_GAP + 2.0 * TOOL_PAD;
            let h = TOOLBAR_H;
            let x = (label.x + label.w + 4.0)
                .min(mon.right() as f64 - MARGIN - w)
                .max(mon.x as f64 + MARGIN);
            let mut y = label.y;
            // on a narrow selection it can run into the action bar: go past the bar
            if let Some((bar, _)) = &bar
                && bar.overlaps(&RectF { x, y, w, h })
            {
                y = if bar.y - 4.0 - h >= mon.y as f64 + MARGIN {
                    bar.y - 4.0 - h
                } else {
                    bar.y + bar.h + 4.0
                };
            }
            let mut ix = x + TOOL_PAD;
            let items: Vec<(RectF, Item)> = Item::ROW
                .iter()
                .filter_map(|slot| match slot {
                    None => {
                        ix += TOOL_GROUP_GAP;
                        None
                    }
                    Some(item) => {
                        let r = RectF {
                            x: ix,
                            y: y + TOOL_PAD,
                            w: TOOL_SIZE,
                            h: TOOL_SIZE,
                        };
                        ix += TOOL_SIZE;
                        Some((r, *item))
                    }
                })
                .collect();
            let hover = match (self.drag, self.pointer) {
                (Drag::None, Some(p)) => items.iter().position(|(r, _)| r.contains(p)),
                (Drag::Item(i), Some(p)) if items[i].0.contains(p) => Some(i),
                _ => None,
            };
            let rect = RectF { x, y, w, h };
            // the tooltip: above the toolbar if there is room, else below it
            let tip = hover.map(|i| {
                let (r, item) = items[i];
                let text = item.tip();
                let tw = text_width(font, &text) + 2.0 * LABEL_PAD_X;
                let tx = (r.x + r.w / 2.0 - tw / 2.0)
                    .min(mon.right() as f64 - MARGIN - tw)
                    .max(mon.x as f64 + MARGIN);
                let above = y - 4.0 - TIP_H;
                let ty = if above >= mon.y as f64 + MARGIN {
                    above
                } else {
                    y + h + 4.0
                };
                (
                    RectF {
                        x: tx,
                        y: ty,
                        w: tw,
                        h: TIP_H,
                    },
                    text,
                )
            });
            Toolbar {
                rect,
                items,
                tool: self.tool,
                color: self.color,
                can_undo: !self.strokes.is_empty(),
                can_redo: !self.undone.is_empty(),
                hover,
                pressed: match self.drag {
                    Drag::Item(i) => Some(i),
                    _ => None,
                },
                tip,
            }
        });

        Layout {
            mode: self.mode,
            sel: Some(sel),
            handles: !preview && !matches!(self.drag, Drag::New { .. } | Drag::Draw),
            label: Some((label, text)),
            bar,
            hover,
            pressed,
            tools,
            strokes: self.strokes.clone(),
            live: self.typing.clone().or_else(|| self.live.clone()),
        }
    }

    fn hit(&self, p: (f64, f64), font: Option<&Font>) -> Hit {
        let Some(sel) = self.sel else {
            return Hit::Outside;
        };
        let layout = self.layout(font);
        if let Some((_, buttons)) = &layout.bar
            && let Some(i) = buttons.iter().position(|b| b.contains(p))
        {
            return Hit::Button(i);
        }
        if let Some(tb) = &layout.tools {
            if let Some(i) = tb.items.iter().position(|(r, _)| r.contains(p)) {
                return Hit::Item(i);
            }
            // the panel around the buttons swallows clicks rather than drawing
            if tb.rect.contains(p) {
                return Hit::Item(usize::MAX);
            }
        }
        // corners first: on a small selection they would otherwise lose to the edges
        let near = |h: Handle| {
            let (hx, hy) = h.point(sel);
            ((hx - p.0).powi(2) + (hy - p.1).powi(2)).sqrt() <= HANDLE_HIT
        };
        for h in [Handle::NW, Handle::NE, Handle::SE, Handle::SW] {
            if near(h) {
                return Hit::Handle(h);
            }
        }
        let (l, t, r, b) = (
            sel.x as f64,
            sel.y as f64,
            sel.right() as f64,
            sel.bottom() as f64,
        );
        let within_x = p.0 >= l && p.0 <= r;
        let within_y = p.1 >= t && p.1 <= b;
        let edge = HANDLE_HIT * 0.6;
        if within_x && (p.1 - t).abs() <= edge {
            return Hit::Handle(Handle::N);
        }
        if within_x && (p.1 - b).abs() <= edge {
            return Hit::Handle(Handle::S);
        }
        if within_y && (p.0 - l).abs() <= edge {
            return Hit::Handle(Handle::W);
        }
        if within_y && (p.0 - r).abs() <= edge {
            return Hit::Handle(Handle::E);
        }
        if sel.contains(p.0, p.1) {
            Hit::Inside
        } else {
            Hit::Outside
        }
    }

    pub fn cursor(&self, font: Option<&Font>) -> Cursor {
        match self.drag {
            Drag::New { .. } => Cursor::Crosshair,
            Drag::Move { .. } => Cursor::Grabbing,
            Drag::Resize { handle, .. } => Cursor::Resize(handle),
            Drag::Button(_) | Drag::Item(_) => Cursor::Pointer,
            Drag::Draw => Cursor::Crosshair,
            Drag::None => match self.pointer.map(|p| self.hit(p, font)) {
                Some(Hit::Button(_)) => Cursor::Pointer,
                Some(Hit::Item(i)) if i != usize::MAX => Cursor::Pointer,
                Some(Hit::Item(_)) => Cursor::Default,
                Some(Hit::Handle(h)) => Cursor::Resize(h),
                Some(Hit::Inside) if self.tool.is_none() => Cursor::Move,
                _ => Cursor::Crosshair,
            },
        }
    }

    fn finish(&mut self, action: Action) {
        self.commit_text();
        if let Some(sel) = self.sel {
            self.outcome = Outcome::Done(sel, action);
        }
    }

    /// Whether typed characters are text rather than shortcuts.
    pub fn typing(&self) -> bool {
        self.typing.is_some()
    }

    /// Keep the text being typed (an empty one is dropped, and is no undo step).
    fn commit_text(&mut self) {
        if let Some(t) = self.typing.take()
            && t.is_meaningful()
        {
            Rc::make_mut(&mut self.strokes).push(t);
            self.undone.clear();
        }
    }

    /// The modifiers changed: Shift snaps boxes being drawn to squares.
    pub fn set_mods(&mut self, mods: Mods) {
        if self.shift == mods.shift {
            return;
        }
        self.shift = mods.shift;
        if let (Drag::Draw, Some(p)) = (self.drag, self.pointer)
            && let Some(stroke) = &mut self.live
        {
            stroke.extend_with(p, self.shift);
        }
    }

    pub fn press(&mut self, p: (f64, f64), time: u32, font: Option<&Font>) {
        self.pointer = Some(p);
        let hit = self.hit(p, font);
        // the toolbar may recolour the text; anything else ends it
        if !matches!(hit, Hit::Item(_)) {
            self.commit_text();
        }
        match hit {
            Hit::Button(i) => self.drag = Drag::Button(i),
            Hit::Item(i) => self.drag = Drag::Item(i),
            Hit::Handle(handle) => {
                self.drag = Drag::Resize {
                    handle,
                    start: p,
                    orig: self.sel.expect("a handle implies a selection"),
                }
            }
            // with a tool active a press inside draws, and so does one outside
            // (the stroke is simply clipped to the selection); a new selection
            // needs Escape first
            // a click with the Text tool starts a text there
            Hit::Inside | Hit::Outside if self.tool == Some(Tool::Text) => {
                self.last_press = None;
                self.typing = Some(Stroke::new(Tool::Text, self.color, p));
            }
            Hit::Inside | Hit::Outside if self.tool.is_some() => {
                self.last_press = None;
                self.live = self.tool.map(|t| Stroke::new(t, self.color, p));
                self.drag = Drag::Draw;
            }
            Hit::Inside => {
                if self
                    .last_press
                    .is_some_and(|t| time.wrapping_sub(t) <= DOUBLE_CLICK_MS)
                {
                    self.finish(Action::Default);
                    return;
                }
                self.last_press = Some(time);
                self.drag = Drag::Move {
                    start: p,
                    orig: self.sel.expect("inside implies a selection"),
                };
            }
            Hit::Outside => {
                self.last_press = None;
                self.sel = None;
                self.drag = Drag::New { anchor: p };
            }
        }
    }

    pub fn motion(&mut self, p: (f64, f64)) {
        self.pointer = Some(p);
        match self.drag {
            Drag::New { anchor } => {
                let r = Rect::from_corners(anchor, p);
                self.sel = (r.w as f64 > CLICK_SLOP || r.h as f64 > CLICK_SLOP).then_some(r);
            }
            Drag::Move { start, orig } => {
                let dx = (p.0 - start.0).round() as i32;
                let dy = (p.1 - start.1).round() as i32;
                self.sel =
                    Some(self.keep_on_desktop(Rect::new(orig.x + dx, orig.y + dy, orig.w, orig.h)));
            }
            Drag::Resize {
                handle,
                start,
                orig,
            } => {
                let dx = (p.0 - start.0).round() as i32;
                let dy = (p.1 - start.1).round() as i32;
                let (ml, mr, mt, mb) = handle.edges();
                let mut l = orig.x + if ml { dx } else { 0 };
                let mut r = orig.right() + if mr { dx } else { 0 };
                let mut t = orig.y + if mt { dy } else { 0 };
                let mut b = orig.bottom() + if mb { dy } else { 0 };
                // dragging an edge past the opposite one flips the selection over
                if l > r {
                    std::mem::swap(&mut l, &mut r);
                }
                if t > b {
                    std::mem::swap(&mut t, &mut b);
                }
                self.sel = Some(Rect::new(l, t, (r - l).max(1), (b - t).max(1)));
            }
            Drag::Draw => {
                if let Some(stroke) = &mut self.live {
                    stroke.extend_with(p, self.shift);
                }
            }
            Drag::Button(_) | Drag::Item(_) | Drag::None => {}
        }
    }

    pub fn release(&mut self, p: (f64, f64), font: Option<&Font>) {
        self.pointer = Some(p);
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        match drag {
            Drag::New { anchor } => {
                let r = Rect::from_corners(anchor, p);
                if r.w as f64 <= CLICK_SLOP && r.h as f64 <= CLICK_SLOP {
                    // a click: the window under it, else the whole monitor
                    self.sel = self.window_at(anchor).or_else(|| {
                        self.monitors
                            .iter()
                            .find(|m| m.rect.contains(anchor.0, anchor.1))
                            .map(|m| m.rect)
                    });
                } else {
                    self.sel = Some(r);
                }
                if self.sel.is_some() && self.tool.is_none() && self.mode == Mode::Screenshot {
                    self.tool = self.start_tool.take();
                }
                if self.instant {
                    self.finish(Action::Default);
                }
            }
            Drag::Button(i) => {
                if self.hit(p, font) == Hit::Button(i) {
                    match buttons(self.mode)[i].1 {
                        Some(action) => self.finish(action),
                        None => self.outcome = Outcome::Cancelled,
                    }
                }
            }
            Drag::Item(i) => {
                let item = self
                    .layout(font)
                    .tools
                    .and_then(|tb| tb.items.get(i).copied());
                if let Some((_, item)) = item
                    && self.hit(p, font) == Hit::Item(i)
                {
                    self.key(item.key(), Mods::default());
                }
            }
            Drag::Draw => {
                if let Some(mut stroke) = self.live.take() {
                    stroke.extend_with(p, self.shift);
                    if stroke.is_meaningful() {
                        Rc::make_mut(&mut self.strokes).push(stroke);
                        self.undone.clear();
                    }
                }
            }
            Drag::Move { .. } | Drag::Resize { .. } | Drag::None => {}
        }
    }

    /// The finished drawings, oldest first.
    pub fn strokes(&self) -> Vec<Stroke> {
        self.strokes.as_ref().clone()
    }

    pub fn cancel(&mut self) {
        self.outcome = Outcome::Cancelled;
    }

    pub fn key(&mut self, key: Key, mods: Mods) {
        // picking a recording region: selection, Enter and Escape only
        if self.mode == Mode::Record
            && matches!(
                key,
                Key::Tool(_)
                    | Key::Color(_)
                    | Key::Undo
                    | Key::Redo
                    | Key::Copy
                    | Key::Save
                    | Key::Search
                    | Key::Text
                    | Key::Char(_)
                    | Key::Backspace
            )
        {
            return;
        }
        // while typing, only these keys are not text
        if self.typing.is_some() {
            match key {
                Key::Char(c) => self.typing.as_mut().unwrap().text.push(c),
                Key::Backspace => {
                    self.typing.as_mut().unwrap().text.pop();
                }
                // Shift+Enter is a new line, Enter and Escape keep the text
                Key::Enter if mods.shift => self.typing.as_mut().unwrap().text.push('\n'),
                Key::Enter | Key::Escape => self.commit_text(),
                // Ctrl+Z drops the text being typed; nothing else is undone
                Key::Undo => self.typing = None,
                Key::Color(i) if i < draw::PALETTE.len() => {
                    self.color = i;
                    self.typing.as_mut().unwrap().color = i;
                }
                Key::Tool(_) | Key::Copy | Key::Save | Key::Search | Key::Text => {
                    self.commit_text();
                    self.key(key, mods);
                }
                _ => {}
            }
            return;
        }
        match key {
            Key::Char(_) | Key::Backspace => {}
            Key::Escape => {
                if self.drag == Drag::Draw {
                    self.drag = Drag::None;
                    self.live = None;
                } else if self.tool.is_some() {
                    self.tool = None;
                } else {
                    self.cancel();
                }
            }
            Key::Tool(t) => {
                // tools need a selection to draw in, and a free pointer
                if self.sel.is_some() && self.drag == Drag::None {
                    self.tool = if self.tool == Some(t) { None } else { Some(t) };
                }
            }
            Key::Color(i) => {
                if self.sel.is_some() && i < draw::PALETTE.len() {
                    self.color = i;
                }
            }
            Key::Undo => {
                if self.drag == Drag::None
                    && let Some(s) = Rc::make_mut(&mut self.strokes).pop()
                {
                    self.undone.push(s);
                }
            }
            Key::Redo => {
                if self.drag == Drag::None
                    && let Some(s) = self.undone.pop()
                {
                    Rc::make_mut(&mut self.strokes).push(s);
                }
            }
            Key::Enter => self.finish(Action::Default),
            Key::Copy => self.finish(Action::Copy),
            Key::Save => self.finish(Action::Save),
            Key::Search => self.finish(Action::Search),
            Key::Text => self.finish(Action::Text),
            Key::Left | Key::Right | Key::Up | Key::Down => {
                let Some(s) = self.sel else { return };
                if self.drag != Drag::None {
                    return;
                }
                let step = if mods.ctrl { 10 } else { 1 };
                let (dx, dy) = match key {
                    Key::Left => (-step, 0),
                    Key::Right => (step, 0),
                    Key::Up => (0, -step),
                    _ => (0, step),
                };
                self.sel = Some(if mods.shift {
                    // Shift resizes from the bottom-right corner
                    Rect::new(s.x, s.y, (s.w + dx).max(1), (s.h + dy).max(1))
                } else {
                    self.keep_on_desktop(Rect::new(s.x + dx, s.y + dy, s.w, s.h))
                });
            }
        }
    }

    /// A held key firing again: like `key`, but only for keys that repeat and
    /// only while the editor is still running.
    pub fn repeat_key(&mut self, key: Key, mods: Mods) {
        if key.repeats() && self.outcome == Outcome::Pending {
            self.key(key, mods);
        }
    }

    fn keep_on_desktop(&self, r: Rect) -> Rect {
        let d = self.desktop;
        let x = r.x.min(d.right() - r.w).max(d.x);
        let y = r.y.min(d.bottom() - r.h).max(d.y);
        Rect::new(x, y, r.w, r.h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> Editor {
        // a 1440p monitor with a 1080p one to its right, like DP-1 and DP-2
        Editor::new(
            vec![
                Monitor {
                    rect: Rect::new(0, 0, 2560, 1440),
                    scale: 1.0,
                },
                Monitor {
                    rect: Rect::new(2560, 180, 1920, 1080),
                    scale: 1.0,
                },
            ],
            Vec::new(),
            false,
        )
    }

    fn drag(e: &mut Editor, from: (f64, f64), to: (f64, f64), time: u32) {
        e.press(from, time, None);
        e.motion(to);
        e.release(to, None);
    }

    #[test]
    fn drag_selects_and_waits() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        assert_eq!(e.sel, Some(Rect::new(100, 100, 200, 100)));
        assert_eq!(e.outcome, Outcome::Pending);
        e.key(Key::Enter, Mods::default());
        assert_eq!(
            e.outcome,
            Outcome::Done(Rect::new(100, 100, 200, 100), Action::Default)
        );
    }

    #[test]
    fn instant_finishes_on_release() {
        let mut e = editor();
        e.instant = true;
        drag(&mut e, (10.0, 10.0), (50.0, 50.0), 0);
        assert!(matches!(e.outcome, Outcome::Done(_, Action::Default)));
    }

    #[test]
    fn click_takes_the_monitor() {
        let mut e = editor();
        drag(&mut e, (3000.0, 500.0), (3001.0, 500.0), 0);
        assert_eq!(e.sel, Some(Rect::new(2560, 180, 1920, 1080)));
    }

    #[test]
    fn move_and_resize() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        drag(&mut e, (200.0, 150.0), (250.0, 170.0), 1000); // grab the middle
        assert_eq!(e.sel, Some(Rect::new(150, 120, 200, 100)));
        drag(&mut e, (350.0, 220.0), (400.0, 260.0), 2000); // the bottom-right corner
        assert_eq!(e.sel, Some(Rect::new(150, 120, 250, 140)));
        drag(&mut e, (150.0, 190.0), (500.0, 190.0), 3000); // left edge past the right one
        assert_eq!(e.sel, Some(Rect::new(400, 120, 100, 140)));
    }

    #[test]
    fn moving_stops_at_the_desktop_edge() {
        let mut e = editor();
        drag(&mut e, (10.0, 10.0), (110.0, 110.0), 0);
        drag(&mut e, (60.0, 60.0), (-500.0, -500.0), 1000);
        assert_eq!(e.sel, Some(Rect::new(0, 0, 100, 100)));
    }

    #[test]
    fn double_click_inside_finishes() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        drag(&mut e, (200.0, 150.0), (200.0, 150.0), 1000);
        drag(&mut e, (200.0, 150.0), (200.0, 150.0), 1200);
        assert!(matches!(e.outcome, Outcome::Done(_, Action::Default)));
    }

    #[test]
    fn bar_goes_below_then_above_then_inside() {
        let mut e = editor();
        e.sel = Some(Rect::new(100, 100, 400, 300));
        let (bar, _) = e.layout(None).bar.unwrap();
        assert!(bar.y >= 400.0, "below: {bar:?}");

        e.sel = Some(Rect::new(100, 1200, 400, 230));
        let (bar, _) = e.layout(None).bar.unwrap();
        assert!(bar.y + bar.h <= 1200.0, "above: {bar:?}");

        e.sel = Some(Rect::new(0, 0, 2560, 1440));
        let (bar, _) = e.layout(None).bar.unwrap();
        assert!(bar.y > 0.0 && bar.y + bar.h < 1440.0, "inside: {bar:?}");
        assert!(bar.x + bar.w <= 2560.0);
    }

    #[test]
    fn label_moves_inside_at_the_top_edge() {
        let mut e = editor();
        e.sel = Some(Rect::new(100, 100, 400, 300));
        let (label, text) = e.layout(None).label.unwrap();
        assert_eq!(text, "400 × 300");
        assert!(label.y + label.h <= 100.0);

        e.sel = Some(Rect::new(100, 0, 400, 300));
        let (label, _) = e.layout(None).label.unwrap();
        assert!(label.y >= 0.0);
    }

    fn recorder() -> Editor {
        editor().with_mode(Mode::Record)
    }

    #[test]
    fn record_mode_bar_is_record_and_cancel_with_no_toolbar() {
        let mut e = recorder();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        let layout = e.layout(None);
        assert_eq!(layout.mode, Mode::Record);
        assert!(layout.tools.is_none());
        let (_, buttons) = layout.bar.unwrap();
        assert_eq!(buttons.len(), 2);
        assert_eq!(
            buttons_of(Mode::Record),
            vec![("Record", true), ("Cancel", false)]
        );
        // the screenshot editor still has its toolbar and five buttons
        let mut s = editor();
        drag(&mut s, (100.0, 100.0), (300.0, 200.0), 0);
        let l = s.layout(None);
        assert!(l.tools.is_some());
        assert_eq!(l.bar.unwrap().1.len(), 5);
    }

    fn buttons_of(mode: Mode) -> Vec<(&'static str, bool)> {
        buttons(mode)
            .iter()
            .map(|(l, a)| (*l, a.is_some()))
            .collect()
    }

    #[test]
    fn record_button_cancel_button_enter_escape_and_double_click() {
        let m = Mods::default();
        let area = Rect::new(100, 100, 200, 100);

        let mut e = recorder();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        let (_, b) = e.layout(None).bar.unwrap();
        let p = (b[0].x + 5.0, b[0].y + 5.0);
        e.press(p, 5000, None);
        e.release(p, None);
        assert_eq!(e.outcome, Outcome::Done(area, Action::Default));

        let mut e = recorder();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        let (_, b) = e.layout(None).bar.unwrap();
        let p = (b[1].x + 5.0, b[1].y + 5.0);
        e.press(p, 5000, None);
        e.release(p, None);
        assert_eq!(e.outcome, Outcome::Cancelled);

        let mut e = recorder();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Enter, m);
        assert_eq!(e.outcome, Outcome::Done(area, Action::Default));

        let mut e = recorder();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Escape, m);
        assert_eq!(e.outcome, Outcome::Cancelled);

        let mut e = recorder();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.press((200.0, 150.0), 1000, None);
        e.release((200.0, 150.0), None);
        e.press((200.0, 150.0), 1200, None);
        assert_eq!(e.outcome, Outcome::Done(area, Action::Default));
    }

    #[test]
    fn record_mode_ignores_drawing_and_screenshot_keys() {
        let m = Mods::default();
        for key in [
            Key::Tool(Tool::Pen),
            Key::Color(2),
            Key::Undo,
            Key::Redo,
            Key::Copy,
            Key::Save,
            Key::Search,
            Key::Text,
        ] {
            let mut e = recorder().with_start_tool(Some(Tool::Pen));
            drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
            e.key(key, m);
            assert_eq!(e.outcome, Outcome::Pending, "{key:?}");
            assert_eq!(e.tool, None, "{key:?}");
        }
        // a drag inside the selection moves it, it doesn't draw
        let mut e = recorder().with_start_tool(Some(Tool::Pen));
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        drag(&mut e, (200.0, 150.0), (250.0, 170.0), 5000);
        assert_eq!(e.sel, Some(Rect::new(150, 120, 200, 100)));
        assert!(e.strokes().is_empty());
    }

    #[test]
    fn record_mode_keeps_selection_editing_and_window_snapping() {
        let m = Mods::default();
        let mut e = recorder();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Right, Mods { ctrl: true, ..m });
        e.key(Key::Down, Mods { shift: true, ..m });
        assert_eq!(e.sel, Some(Rect::new(110, 100, 200, 101)));
        // a click takes the window under it
        let mut w = Editor::new(
            vec![Monitor {
                rect: Rect::new(0, 0, 1000, 800),
                scale: 1.0,
            }],
            vec![Rect::new(50, 60, 400, 300)],
            false,
        )
        .with_mode(Mode::Record);
        w.motion((100.0, 100.0));
        assert_eq!(w.layout(None).sel, Some(Rect::new(50, 60, 400, 300)));
        w.press((100.0, 100.0), 0, None);
        w.release((100.0, 100.0), None);
        assert_eq!(w.sel, Some(Rect::new(50, 60, 400, 300)));
        assert!(w.layout(None).tools.is_none());
    }

    #[test]
    fn buttons_trigger_on_release() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        let (_, buttons) = e.layout(None).bar.unwrap();
        let save = buttons[1];
        let p = (save.x + 5.0, save.y + 5.0);
        e.press(p, 5000, None);
        assert_eq!(e.outcome, Outcome::Pending);
        e.release(p, None);
        assert_eq!(
            e.outcome,
            Outcome::Done(Rect::new(100, 100, 200, 100), Action::Save)
        );
    }

    #[test]
    fn search_button_and_key() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        let (_, buttons) = e.layout(None).bar.unwrap();
        assert_eq!(buttons.len(), 5);
        let b = buttons[2];
        let p = (b.x + 5.0, b.y + 5.0);
        e.press(p, 5000, None);
        e.release(p, None);
        assert_eq!(
            e.outcome,
            Outcome::Done(Rect::new(100, 100, 200, 100), Action::Search)
        );

        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Search, Mods::default());
        assert_eq!(
            e.outcome,
            Outcome::Done(Rect::new(100, 100, 200, 100), Action::Search)
        );
    }

    #[test]
    fn text_button_and_key() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        let (_, buttons) = e.layout(None).bar.unwrap();
        assert_eq!(buttons.len(), 5);
        let b = buttons[3];
        let p = (b.x + 5.0, b.y + 5.0);
        e.press(p, 5000, None);
        e.release(p, None);
        assert_eq!(
            e.outcome,
            Outcome::Done(Rect::new(100, 100, 200, 100), Action::Text)
        );

        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Text, Mods::default());
        assert_eq!(
            e.outcome,
            Outcome::Done(Rect::new(100, 100, 200, 100), Action::Text)
        );
    }

    #[test]
    fn arrows_nudge_and_shift_resizes() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Right, Mods::default());
        e.key(
            Key::Down,
            Mods {
                ctrl: true,
                shift: false,
            },
        );
        assert_eq!(e.sel, Some(Rect::new(101, 110, 200, 100)));
        e.key(
            Key::Left,
            Mods {
                shift: true,
                ctrl: false,
            },
        );
        assert_eq!(e.sel, Some(Rect::new(101, 110, 199, 100)));
    }

    #[test]
    fn only_arrows_repeat() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        let shift = Mods {
            shift: true,
            ctrl: false,
        };
        e.repeat_key(Key::Right, Mods::default());
        e.repeat_key(Key::Right, shift);
        assert_eq!(e.sel, Some(Rect::new(101, 100, 201, 100)));
        for k in [Key::Enter, Key::Escape, Key::Copy, Key::Save] {
            assert!(!k.repeats());
            e.repeat_key(k, Mods::default());
            assert_eq!(e.outcome, Outcome::Pending);
        }
    }

    #[test]
    fn no_repeat_after_the_editor_finished() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Enter, Mods::default());
        e.repeat_key(Key::Right, Mods::default());
        assert_eq!(e.sel, Some(Rect::new(100, 100, 200, 100)));
    }

    fn with_windows() -> Editor {
        let mut e = editor();
        e.windows = vec![
            Rect::new(500, 500, 400, 300), // floating, on top
            Rect::new(10, 40, 1200, 1380), // tiled, under it
        ];
        e
    }

    #[test]
    fn hover_shows_the_window_a_click_would_take() {
        let mut e = with_windows();
        e.motion((600.0, 600.0));
        let l = e.layout(None);
        assert_eq!(l.sel, Some(Rect::new(500, 500, 400, 300)));
        assert!(!l.handles && l.bar.is_none() && l.label.is_some());
        e.motion((100.0, 100.0));
        assert_eq!(e.layout(None).sel, Some(Rect::new(10, 40, 1200, 1380)));
        e.motion((2000.0, 100.0)); // no window there
        assert_eq!(
            e.layout(None),
            Layout {
                mode: Mode::Screenshot,
                sel: None,
                handles: false,
                label: None,
                bar: None,
                hover: None,
                pressed: None,
                tools: None,
                strokes: e.strokes.clone(),
                live: None
            }
        );
    }

    #[test]
    fn click_takes_the_topmost_window_and_drag_still_selects() {
        let mut e = with_windows();
        drag(&mut e, (600.0, 600.0), (601.0, 601.0), 0);
        assert_eq!(e.sel, Some(Rect::new(500, 500, 400, 300)));
        assert!(e.layout(None).handles && e.layout(None).bar.is_some());

        drag(&mut e, (100.0, 100.0), (101.0, 100.0), 1000); // outside the selection: the window below
        assert_eq!(e.sel, Some(Rect::new(10, 40, 1200, 1380)));

        drag(&mut e, (2000.0, 100.0), (2000.0, 100.0), 2000); // no window: the monitor
        assert_eq!(e.sel, Some(Rect::new(0, 0, 2560, 1440)));

        let mut e = with_windows();
        drag(&mut e, (600.0, 600.0), (700.0, 650.0), 0);
        assert_eq!(e.sel, Some(Rect::new(600, 600, 100, 50)));
    }

    #[test]
    fn instant_click_on_a_window_finishes() {
        let mut e = with_windows();
        e.instant = true;
        drag(&mut e, (600.0, 600.0), (600.0, 600.0), 0);
        assert_eq!(
            e.outcome,
            Outcome::Done(Rect::new(500, 500, 400, 300), Action::Default)
        );
    }

    fn no_mods() -> Mods {
        Mods::default()
    }

    #[test]
    fn tools_need_a_selection_and_toggle() {
        let mut e = editor();
        e.key(Key::Tool(Tool::Pen), no_mods());
        assert_eq!(e.tool, None);
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Tool(Tool::Pen), no_mods());
        assert_eq!(e.tool, Some(Tool::Pen));
        e.key(Key::Tool(Tool::Arrow), no_mods());
        assert_eq!(e.tool, Some(Tool::Arrow));
        e.key(Key::Tool(Tool::Arrow), no_mods());
        assert_eq!(e.tool, None);
        e.key(Key::Tool(Tool::Rect), no_mods());
        e.key(Key::Escape, no_mods());
        assert_eq!((e.tool, e.outcome), (None, Outcome::Pending));
        e.key(Key::Escape, no_mods());
        assert_eq!(e.outcome, Outcome::Cancelled);
    }

    #[test]
    fn start_tool_activates_after_the_first_selection_only() {
        let mut e = editor().with_start_tool(Some(Tool::Pen));
        e.press((100.0, 100.0), 0, None);
        assert_eq!(e.tool, None);
        e.motion((300.0, 200.0));
        assert_eq!(e.tool, None);
        e.release((300.0, 200.0), None);
        assert_eq!(
            (e.tool, e.sel),
            (Some(Tool::Pen), Some(Rect::new(100, 100, 200, 100)))
        );
        // the next drag draws
        drag(&mut e, (150.0, 120.0), (250.0, 180.0), 1000);
        assert_eq!(e.strokes.len(), 1);
        assert_eq!(e.sel, Some(Rect::new(100, 100, 200, 100)));
        // Escape leaves the tool, and a new selection does not bring it back
        e.key(Key::Escape, no_mods());
        assert_eq!((e.tool, e.outcome), (None, Outcome::Pending));
        drag(&mut e, (500.0, 500.0), (700.0, 650.0), 2000);
        assert_eq!((e.tool, e.sel), (None, Some(Rect::new(500, 500, 200, 150))));
        assert_eq!(e.strokes.len(), 1);
        e.key(Key::Escape, no_mods());
        assert_eq!(e.outcome, Outcome::Cancelled);
    }

    #[test]
    fn start_tool_activates_on_a_click_selection() {
        let mut e = editor().with_start_tool(Some(Tool::Arrow));
        drag(&mut e, (3000.0, 500.0), (3001.0, 500.0), 0);
        assert_eq!(
            (e.tool, e.sel),
            (Some(Tool::Arrow), Some(Rect::new(2560, 180, 1920, 1080)))
        );
        // a click on a window
        let mut e = editor().with_start_tool(Some(Tool::Rect));
        e.windows = vec![Rect::new(100, 100, 400, 300)];
        drag(&mut e, (200.0, 200.0), (200.0, 200.0), 0);
        assert_eq!(
            (e.tool, e.sel),
            (Some(Tool::Rect), Some(Rect::new(100, 100, 400, 300)))
        );
    }

    #[test]
    fn no_start_tool_means_no_tool() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        assert_eq!(e.tool, None);
    }

    #[test]
    fn drag_with_a_tool_draws_instead_of_moving() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Tool(Tool::Rect), no_mods());
        drag(&mut e, (150.0, 120.0), (250.0, 180.0), 1000);
        assert_eq!(e.sel, Some(Rect::new(100, 100, 200, 100)));
        assert_eq!(e.strokes.len(), 1);
        assert_eq!(e.strokes[0].points, vec![(150.0, 120.0), (250.0, 180.0)]);
        // the selection can still be resized from a handle
        drag(&mut e, (300.0, 200.0), (400.0, 260.0), 2000);
        assert_eq!(e.sel, Some(Rect::new(100, 100, 300, 160)));
        assert_eq!(e.strokes.len(), 1);
        // and a drag that starts outside draws too
        drag(&mut e, (50.0, 50.0), (150.0, 150.0), 3000);
        assert_eq!(e.strokes.len(), 2);
        assert_eq!(e.sel, Some(Rect::new(100, 100, 300, 160)));
    }

    #[test]
    fn double_click_does_not_finish_while_drawing() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Tool(Tool::Pen), no_mods());
        drag(&mut e, (200.0, 150.0), (200.0, 150.0), 1000);
        drag(&mut e, (200.0, 150.0), (200.0, 150.0), 1100);
        assert_eq!(e.outcome, Outcome::Pending);
        assert_eq!(e.strokes.len(), 2); // two dots
    }

    #[test]
    fn undo_redo_and_new_stroke_clears_redo() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Tool(Tool::Arrow), no_mods());
        e.key(Key::Color(3), no_mods());
        drag(&mut e, (120.0, 120.0), (200.0, 150.0), 1000);
        drag(&mut e, (130.0, 130.0), (250.0, 190.0), 2000);
        assert_eq!(e.strokes[0].color, 3);
        e.key(Key::Undo, no_mods());
        assert_eq!(e.strokes.len(), 1);
        e.key(Key::Redo, no_mods());
        assert_eq!(e.strokes.len(), 2);
        e.key(Key::Undo, no_mods());
        drag(&mut e, (110.0, 110.0), (160.0, 170.0), 3000);
        e.key(Key::Redo, no_mods());
        assert_eq!(e.strokes.len(), 2);
        e.key(Key::Undo, no_mods());
        e.key(Key::Undo, no_mods());
        e.key(Key::Undo, no_mods());
        assert!(e.strokes.is_empty());
    }

    #[test]
    fn strokes_stay_put_when_the_selection_moves() {
        let mut e = editor();
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(Key::Tool(Tool::Pen), no_mods());
        drag(&mut e, (150.0, 120.0), (250.0, 180.0), 1000);
        let before = e.strokes();
        e.key(Key::Right, no_mods());
        assert_eq!(e.strokes(), before);
    }

    #[test]
    fn layout_shows_toolbar_and_strokes() {
        let mut e = editor();
        assert!(e.layout(None).tools.is_none()); // no selection
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        let tb = e.layout(None).tools.unwrap();
        assert_eq!(
            (tb.tool, tb.color, tb.can_undo, tb.can_redo),
            (None, 0, false, false)
        );
        e.key(Key::Tool(Tool::Marker), no_mods());
        e.key(Key::Color(2), no_mods());
        let l = e.layout(None);
        let tb = l.tools.as_ref().unwrap();
        assert_eq!((tb.tool, tb.color), (Some(Tool::Marker), 2));
        let lab = l.label.unwrap().0;
        assert!(tb.rect.x >= lab.x + 1.0);
        // same height, same top and bottom edge
        assert_eq!(lab.h, tb.rect.h);
        assert_eq!(lab.y, tb.rect.y);
        e.press((150.0, 150.0), 0, None);
        e.motion((160.0, 150.0));
        let l = e.layout(None);
        assert!(l.live.is_some() && l.bar.is_none() && l.tools.is_none());
        e.release((160.0, 150.0), None);
        let l = e.layout(None);
        assert!(l.live.is_none() && l.tools.unwrap().can_undo);
    }

    fn item_center(e: &Editor, item: Item) -> (f64, f64) {
        let tb = e.layout(None).tools.unwrap();
        let (r, _) = tb.items.iter().find(|(_, i)| *i == item).copied().unwrap();
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    fn click(e: &mut Editor, item: Item, time: u32) {
        let p = item_center(e, item);
        e.press(p, time, None);
        e.release(p, None);
    }

    fn selected() -> Editor {
        let mut e = editor();
        drag(&mut e, (400.0, 400.0), (900.0, 700.0), 0);
        e
    }

    #[test]
    fn clicking_toolbar_items_acts_like_their_keys() {
        let mut e = selected();
        click(&mut e, Item::Tool(Tool::Rect), 1000);
        assert_eq!(e.tool, Some(Tool::Rect));
        click(&mut e, Item::Tool(Tool::Rect), 2000);
        assert_eq!(e.tool, None);
        click(&mut e, Item::Tool(Tool::Pen), 3000);
        click(&mut e, Item::Color(3), 4000);
        assert_eq!((e.tool, e.color), (Some(Tool::Pen), 3));
        assert_eq!(e.outcome, Outcome::Pending);

        drag(&mut e, (450.0, 450.0), (600.0, 500.0), 5000);
        assert_eq!(e.strokes.len(), 1);
        let tb = e.layout(None).tools.unwrap();
        assert!(tb.can_undo && !tb.can_redo);
        click(&mut e, Item::Undo, 6000);
        let tb = e.layout(None).tools.unwrap();
        assert!(e.strokes.is_empty() && !tb.can_undo && tb.can_redo);
        click(&mut e, Item::Redo, 7000);
        let tb = e.layout(None).tools.unwrap();
        assert!(e.strokes.len() == 1 && tb.can_undo && !tb.can_redo);
    }

    #[test]
    fn pressing_the_toolbar_never_draws() {
        let mut e = selected();
        e.key(Key::Tool(Tool::Pen), no_mods());
        let tb = e.layout(None).tools.unwrap();
        // the pen button, and the padding of the panel around the buttons
        click(&mut e, Item::Tool(Tool::Arrow), 1000);
        assert_eq!(e.tool, Some(Tool::Arrow));
        let pad = (tb.rect.x + 1.0, tb.rect.y + 1.0);
        e.press(pad, 2000, None);
        e.motion((pad.0 + 20.0, pad.1));
        assert!(e.live.is_none());
        e.release((pad.0 + 20.0, pad.1), None);
        assert!(e.strokes.is_empty() && e.tool == Some(Tool::Arrow));
        assert_eq!(e.sel, Some(Rect::new(400, 400, 500, 300)));
    }

    #[test]
    fn releasing_off_the_item_does_nothing() {
        let mut e = selected();
        let p = item_center(&e, Item::Tool(Tool::Pen));
        e.press(p, 1000, None);
        assert_eq!(e.layout(None).tools.unwrap().pressed, Some(0));
        e.motion((p.0, p.1 - 200.0));
        assert_eq!(e.layout(None).tools.unwrap().pressed, Some(0));
        assert_eq!(e.layout(None).tools.unwrap().hover, None);
        e.release((p.0, p.1 - 200.0), None);
        assert_eq!(e.tool, None);
        assert_eq!(e.sel, Some(Rect::new(400, 400, 500, 300)));
    }

    #[test]
    fn hovering_an_item_gives_its_tooltip() {
        let mut e = selected();
        e.motion(item_center(&e, Item::Tool(Tool::Pen)));
        let tb = e.layout(None).tools.unwrap();
        assert_eq!(tb.tip.as_ref().unwrap().1, "Pen   P");
        assert!(tb.tip.as_ref().unwrap().0.y < tb.rect.y);
        e.motion(item_center(&e, Item::Color(0)));
        assert_eq!(e.layout(None).tools.unwrap().tip.unwrap().1, "Red   1");
        e.motion(item_center(&e, Item::Undo));
        assert_eq!(
            e.layout(None).tools.unwrap().tip.unwrap().1,
            "Undo   Ctrl+Z"
        );
        e.motion((10.0, 10.0));
        assert!(e.layout(None).tools.unwrap().tip.is_none());
    }

    fn assert_on_monitor_clear_of_bar(e: &Editor, mon: Rect) {
        let l = e.layout(None);
        let tb = l.tools.unwrap();
        let (bar, _) = l.bar.unwrap();
        let on = |r: &RectF| {
            r.x >= mon.x as f64
                && r.y >= mon.y as f64
                && r.x + r.w <= mon.right() as f64
                && r.y + r.h <= mon.bottom() as f64
        };
        assert!(on(&tb.rect), "toolbar {:?} off {:?}", tb.rect, mon);
        assert!(
            !tb.rect.overlaps(&bar),
            "toolbar {:?} overlaps bar {:?}",
            tb.rect,
            bar
        );
        for (r, _) in &tb.items {
            assert!(tb.rect.contains((r.x + 1.0, r.y + 1.0)));
        }
    }

    #[test]
    fn toolbar_stays_clear_of_the_bar_and_on_the_monitor() {
        // a narrow selection: label, toolbar and bar all want the same strip
        let mut e = editor();
        drag(&mut e, (500.0, 500.0), (560.0, 540.0), 0);
        assert_on_monitor_clear_of_bar(&e, Rect::new(0, 0, 2560, 1440));
        // right edge of the left monitor, and the top of it
        let mut e = editor();
        drag(&mut e, (2400.0, 300.0), (2559.0, 400.0), 0);
        assert_on_monitor_clear_of_bar(&e, Rect::new(0, 0, 2560, 1440));
        let mut e = editor();
        drag(&mut e, (2400.0, 0.0), (2559.0, 100.0), 0);
        assert_on_monitor_clear_of_bar(&e, Rect::new(0, 0, 2560, 1440));
        // the whole monitor (a click): everything inside
        let mut e = editor();
        drag(&mut e, (3000.0, 500.0), (3001.0, 500.0), 0);
        assert_on_monitor_clear_of_bar(&e, Rect::new(2560, 180, 1920, 1080));
        // top-left corner, tiny
        let mut e = editor();
        drag(&mut e, (0.0, 0.0), (20.0, 20.0), 0);
        assert_on_monitor_clear_of_bar(&e, Rect::new(0, 0, 2560, 1440));
    }

    fn typing_editor() -> Editor {
        let mut e = selected();
        e.key(Key::Tool(Tool::Text), no_mods());
        e.press((450.0, 450.0), 0, None);
        e.release((450.0, 450.0), None);
        e
    }

    fn type_str(e: &mut Editor, t: &str) {
        for c in t.chars() {
            e.key(Key::Char(c), no_mods());
        }
    }

    #[test]
    fn toolbar_has_every_tool_in_order() {
        let tools: Vec<_> = Item::ROW
            .iter()
            .filter_map(|i| match i {
                Some(Item::Tool(t)) => Some(*t),
                _ => None,
            })
            .collect();
        assert_eq!(
            tools,
            [
                Tool::Pen,
                Tool::Arrow,
                Tool::Rect,
                Tool::Ellipse,
                Tool::Triangle,
                Tool::Text,
                Tool::Marker,
                Tool::Pixelate
            ]
        );
        let tb = selected().layout(None).tools.unwrap();
        assert_eq!(tb.items.len(), 15);
    }

    #[test]
    fn shift_while_dragging_makes_a_square() {
        let mut e = selected();
        e.key(Key::Tool(Tool::Ellipse), no_mods());
        e.press((450.0, 450.0), 0, None);
        e.set_mods(Mods {
            shift: true,
            ctrl: false,
        });
        e.motion((550.0, 480.0));
        assert_eq!(e.live.as_ref().unwrap().points[1], (550.0, 550.0));
        // letting go of Shift restores the free box without moving the pointer
        e.set_mods(no_mods());
        assert_eq!(e.live.as_ref().unwrap().points[1], (550.0, 480.0));
        e.set_mods(Mods {
            shift: true,
            ctrl: false,
        });
        e.release((430.0, 520.0), None);
        assert_eq!(e.strokes[0].points, vec![(450.0, 450.0), (380.0, 520.0)]);
    }

    #[test]
    fn a_click_with_the_text_tool_starts_typing() {
        let mut e = typing_editor();
        assert!(e.typing());
        assert_eq!(e.layout(None).live.unwrap().points[0], (450.0, 450.0));
        type_str(&mut e, "Hi");
        e.key(Key::Backspace, no_mods());
        type_str(&mut e, "ey");
        e.key(
            Key::Enter,
            Mods {
                shift: true,
                ctrl: false,
            },
        );
        type_str(&mut e, "t1");
        assert_eq!(e.typing.as_ref().unwrap().text, "Hey\nt1");
        assert!(e.strokes.is_empty());
        // Enter keeps the text and does not finish the screenshot
        e.key(Key::Enter, no_mods());
        assert!(!e.typing() && e.outcome == Outcome::Pending);
        assert_eq!(e.strokes.len(), 1);
        assert_eq!(e.strokes[0].text, "Hey\nt1");
        assert_eq!(e.tool, Some(Tool::Text));
    }

    #[test]
    fn shortcuts_are_text_while_typing_and_escape_commits_then_leaves() {
        let mut e = typing_editor();
        // the editor says it is typing, so the front end sends characters
        type_str(&mut e, "pa5");
        e.key(Key::Left, no_mods());
        assert_eq!(e.sel, Some(Rect::new(400, 400, 500, 300)), "no nudge");
        assert_eq!((e.color, e.tool), (0, Some(Tool::Text)));
        e.key(Key::Escape, no_mods());
        assert_eq!(e.strokes.len(), 1);
        assert_eq!(e.tool, Some(Tool::Text));
        e.key(Key::Escape, no_mods());
        assert_eq!((e.tool, e.outcome), (None, Outcome::Pending));
    }

    #[test]
    fn empty_text_is_dropped_and_clicking_elsewhere_commits() {
        let mut e = typing_editor();
        e.key(Key::Enter, no_mods());
        assert!(e.strokes.is_empty() && !e.typing());
        e.press((450.0, 450.0), 0, None);
        e.release((450.0, 450.0), None);
        type_str(&mut e, "one");
        // another click, outside the selection too
        e.press((100.0, 100.0), 0, None);
        e.release((100.0, 100.0), None);
        assert_eq!(e.strokes.len(), 1);
        assert!(e.typing());
        assert_eq!(e.sel, Some(Rect::new(400, 400, 500, 300)));
        e.key(Key::Enter, no_mods());
        assert_eq!(e.strokes.len(), 1, "the second one stayed empty");
        // a text is one undo step
        e.key(Key::Undo, no_mods());
        assert!(e.strokes.is_empty());
    }

    #[test]
    fn ctrl_z_while_typing_drops_the_pending_text_only() {
        let mut e = selected();
        e.key(Key::Tool(Tool::Rect), no_mods());
        drag(&mut e, (450.0, 450.0), (600.0, 600.0), 1000);
        e.key(Key::Tool(Tool::Text), no_mods());
        e.press((450.0, 650.0), 0, None);
        e.release((450.0, 650.0), None);
        type_str(&mut e, "abc");
        e.key(Key::Undo, no_mods());
        assert!(!e.typing());
        assert_eq!(e.strokes.len(), 1, "the rectangle is still there");
        assert!(e.undone.is_empty());
    }

    #[test]
    fn copy_and_tool_switch_commit_the_pending_text() {
        let mut e = typing_editor();
        type_str(&mut e, "hello");
        e.key(Key::Copy, no_mods());
        assert_eq!(
            e.outcome,
            Outcome::Done(Rect::new(400, 400, 500, 300), Action::Copy)
        );
        assert_eq!(e.strokes().len(), 1);
        assert_eq!(e.strokes()[0].text, "hello");

        let mut e = typing_editor();
        type_str(&mut e, "x");
        e.key(Key::Tool(Tool::Pen), no_mods());
        assert!(!e.typing());
        assert_eq!((e.strokes.len(), e.tool), (1, Some(Tool::Pen)));
    }

    #[test]
    fn toolbar_colour_recolours_the_pending_text() {
        let mut e = typing_editor();
        type_str(&mut e, "x");
        click(&mut e, Item::Color(3), 1000);
        assert!(e.typing(), "the toolbar click does not end the text");
        assert_eq!(e.typing.as_ref().unwrap().color, 3);
        e.key(Key::Enter, no_mods());
        assert_eq!(e.strokes[0].color, 3);
    }

    #[test]
    fn typing_keys_repeat() {
        assert!(Key::Char('a').repeats() && Key::Backspace.repeats());
        assert!(!Key::Enter.repeats());
    }
}
