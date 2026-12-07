//! The selection editor: what the pointer and keys do to the selection, and
//! where the size label and the action bar go. Pure logic in logical
//! compositor coordinates; wayland.rs feeds it events and paints the result.

mod layout;
#[cfg(test)]
mod tests;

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
    Delete,
    Home,
    End,
    /// Step tool size down (`[`) or up (`]`, scroll wheel).
    SizeDown,
    SizeUp,
}

impl Key {
    /// Nudging and typing repeat while held; Enter, Escape, Copy and Save must not.
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Key::Left
                | Key::Right
                | Key::Up
                | Key::Down
                | Key::Char(_)
                | Key::Backspace
                | Key::Delete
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
    const ROW: [Option<Item>; 18] = [
        Some(Item::Tool(Tool::Pen)),
        Some(Item::Tool(Tool::Arrow)),
        Some(Item::Tool(Tool::Rect)),
        Some(Item::Tool(Tool::Ellipse)),
        Some(Item::Tool(Tool::Triangle)),
        Some(Item::Tool(Tool::Text)),
        Some(Item::Tool(Tool::Step)),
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
    /// active size multiplier pill when different from 1x
    pub size_pill: Option<(RectF, String)>,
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
    /// dragging the pending text anchor to reposition it
    MoveText {
        start: (f64, f64),
        orig: (f64, f64),
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Button(usize),
    Item(usize),
    LiveText,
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
    /// index into `draw::SIZES`
    size_idx: usize,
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
            size_idx: draw::DEFAULT_SIZE,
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

    /// Current tool size multiplier (`draw::SIZES`).
    pub fn size(&self) -> f64 {
        draw::SIZES[self.size_idx]
    }

    /// Step the tool size multiplier up (`delta > 0`) or down (`delta < 0`),
    /// clamped to `draw::SIZES`. Updates any in-progress stroke or text.
    pub fn step_size(&mut self, delta: i32) {
        if self.mode != Mode::Screenshot || self.tool.is_none() || delta == 0 {
            return;
        }
        let max = draw::SIZES.len() as isize - 1;
        self.size_idx = (self.size_idx as isize + delta as isize).clamp(0, max) as usize;
        let size = self.size();
        if let Some(t) = &mut self.typing {
            t.size = size;
        }
        if let Some(s) = &mut self.live {
            s.size = size;
        }
    }

    fn next_step(&self) -> u32 {
        self.strokes
            .iter()
            .filter(|s| s.tool == Tool::Step)
            .map(|s| s.step)
            .max()
            .unwrap_or(0)
            + 1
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
        // the toolbar may recolour the text, and dragging the text moves it; anything else ends it
        if !matches!(hit, Hit::Item(_) | Hit::LiveText) {
            self.commit_text();
        }
        match hit {
            Hit::Button(i) => self.drag = Drag::Button(i),
            Hit::Item(i) => self.drag = Drag::Item(i),
            Hit::LiveText => {
                self.last_press = None;
                let orig = self.typing.as_ref().expect("LiveText implies typing").points[0];
                self.drag = Drag::MoveText { start: p, orig };
            }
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
                self.typing = Some(Stroke::new(Tool::Text, self.color, p).with_size(self.size()));
            }
            Hit::Inside | Hit::Outside if self.tool == Some(Tool::Step) => {
                self.last_press = None;
                self.live = Some(
                    Stroke::new(Tool::Step, self.color, p)
                        .with_size(self.size())
                        .with_step(self.next_step()),
                );
                self.drag = Drag::Draw;
            }
            Hit::Inside | Hit::Outside if self.tool.is_some() => {
                self.last_press = None;
                self.live = self
                    .tool
                    .map(|t| Stroke::new(t, self.color, p).with_size(self.size()));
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
            Drag::MoveText { start, orig } => {
                if let Some(t) = &mut self.typing {
                    t.points[0] = (orig.0 + p.0 - start.0, orig.1 + p.1 - start.1);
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
            Drag::Move { .. } | Drag::Resize { .. } | Drag::MoveText { .. } | Drag::None => {}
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
                    | Key::Delete
                    | Key::Home
                    | Key::End
                    | Key::SizeDown
                    | Key::SizeUp
            )
        {
            return;
        }
        // while typing, only these keys are not text
        if self.typing.is_some() {
            match key {
                Key::Char(c) => self.typing.as_mut().unwrap().insert_char(c),
                Key::Backspace if mods.ctrl => self.typing.as_mut().unwrap().delete_word_back(),
                Key::Backspace => self.typing.as_mut().unwrap().backspace(),
                Key::Delete => self.typing.as_mut().unwrap().delete_forward(),
                Key::Left => self.typing.as_mut().unwrap().move_left(mods.ctrl),
                Key::Right => self.typing.as_mut().unwrap().move_right(mods.ctrl),
                Key::Up => self.typing.as_mut().unwrap().move_vertical(false),
                Key::Down => self.typing.as_mut().unwrap().move_vertical(true),
                Key::Home => self.typing.as_mut().unwrap().move_home(),
                Key::End => self.typing.as_mut().unwrap().move_end(),
                // Shift+Enter is a new line, Enter and Escape keep the text
                Key::Enter if mods.shift => self.typing.as_mut().unwrap().insert_char('\n'),
                Key::Enter | Key::Escape => self.commit_text(),
                // Ctrl+Z drops the text being typed; nothing else is undone
                Key::Undo => self.typing = None,
                Key::SizeDown => self.step_size(-1),
                Key::SizeUp => self.step_size(1),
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
            Key::Char(_) | Key::Backspace | Key::Delete | Key::Home | Key::End => {}
            Key::SizeDown => self.step_size(-1),
            Key::SizeUp => self.step_size(1),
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
