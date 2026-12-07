//! Annotations: the tools, the strokes drawn with them, and how a stroke is
//! rendered onto a pixel buffer. Strokes live in global logical coordinates,
//! so the same list paints the overlay (per monitor, at its scale) and the
//! final image (at its scale) and survives moving the selection.

use crate::image::Rect;
use crate::paint::{Canvas, Clip, Color, Font};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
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

impl Tool {
    /// Its keyboard shortcut.
    pub fn key(self) -> char {
        match self {
            Tool::Pen => 'P',
            Tool::Arrow => 'A',
            Tool::Rect => 'R',
            Tool::Ellipse => 'E',
            Tool::Triangle => 'V',
            Tool::Text => 'T',
            Tool::Step => 'N',
            Tool::Marker => 'M',
            Tool::Pixelate => 'B',
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Tool::Pen => "Pen",
            Tool::Arrow => "Arrow",
            Tool::Rect => "Rectangle",
            Tool::Ellipse => "Ellipse",
            Tool::Triangle => "Triangle",
            Tool::Text => "Text",
            Tool::Step => "Step",
            Tool::Marker => "Marker",
            Tool::Pixelate => "Pixelate",
        }
    }
}

/// Red (the default), yellow, green, blue, white: keys 1 to 5.
pub const PALETTE: [Color; 5] = [
    Color(237, 51, 59, 255),
    Color(255, 214, 10, 255),
    Color(52, 199, 89, 255),
    Color(10, 132, 255, 255),
    Color(255, 255, 255, 255),
];
pub const COLOR_NAMES: [&str; 5] = ["Red", "Yellow", "Green", "Blue", "White"];
pub const DEFAULT_COLOR: usize = 0;
/// Size multipliers stepped with `[` / `]` or the scroll wheel.
pub const SIZES: [f64; 7] = [0.5, 0.75, 1.0, 1.35, 1.8, 2.4, 3.2];
pub const DEFAULT_SIZE: usize = 2;

/// Thicknesses in logical px (at `size == 1.0`).
const PEN_W: f64 = 3.5;
const LINE_W: f64 = 4.0;
const MARKER_W: f64 = 18.0;
const MARKER_ALPHA: u8 = 105;
/// Step badge radius in logical px (at `size == 1.0`).
const STEP_R: f64 = 13.0;
/// Pixelate blocks, in logical px, on a grid anchored at the global origin.
const BLOCK: f64 = 10.0;
/// A box or arrow shorter than this (logical px) is a stray click, not a drawing.
const MIN_SIZE: f64 = 3.0;
/// Pen and marker samples closer than this are dropped.
const MIN_STEP: f64 = 0.75;
/// Text size in logical px; lines are `LINE_SPACING` times that apart.
pub const TEXT_PX: f64 = 22.0;
const LINE_SPACING: f32 = 1.25;
/// Shift-dragging a triangle: height over width (equilateral).
const EQUILATERAL: f64 = 0.866_025_403_784_438_6;

/// One drawing. Pen and marker keep every sample of the drag; arrow,
/// boxes and pixelate keep just the start and the current end; text keeps
/// its top-left anchor, typed `text` and `caret` byte offset; step keeps
/// its centre and 1-based badge `step`.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub tool: Tool,
    /// index into the active palette
    pub color: usize,
    /// tool size multiplier (`SIZES`)
    pub size: f64,
    pub points: Vec<(f64, f64)>,
    /// the typed text (Text tool only, lines split by '\n')
    pub text: String,
    /// byte offset of the caret within `text` (always a UTF-8 char boundary)
    pub caret: usize,
    /// 1-based number (Step tool only)
    pub step: u32,
}

impl Stroke {
    pub fn new(tool: Tool, color: usize, at: (f64, f64)) -> Self {
        Self {
            tool,
            color,
            size: 1.0,
            points: vec![at],
            text: String::new(),
            caret: 0,
            step: 0,
        }
    }

    pub fn with_size(mut self, size: f64) -> Self {
        self.size = size;
        self
    }

    pub fn with_step(mut self, step: u32) -> Self {
        self.step = step;
        self
    }

    #[cfg(test)]
    pub fn extend(&mut self, p: (f64, f64)) {
        self.extend_with(p, false);
    }

    /// Like `extend`; with `shift` the boxes become squares (circle, equilateral
    /// triangle) keeping the start corner and the drag's direction.
    pub fn extend_with(&mut self, mut p: (f64, f64), shift: bool) {
        if shift && matches!(self.tool, Tool::Rect | Tool::Ellipse | Tool::Triangle) {
            let a = self.points[0];
            let (dx, dy) = (p.0 - a.0, p.1 - a.1);
            let sign = |v: f64| if v < 0.0 { -1.0 } else { 1.0 };
            p = if self.tool == Tool::Triangle {
                (p.0, a.1 + sign(dy) * dx.abs() * EQUILATERAL)
            } else {
                let m = dx.abs().max(dy.abs());
                (a.0 + sign(dx) * m, a.1 + sign(dy) * m)
            };
        }
        match self.tool {
            Tool::Pen | Tool::Marker => {
                let last = *self.points.last().expect("never empty");
                if (p.0 - last.0).hypot(p.1 - last.1) >= MIN_STEP {
                    self.points.push(p);
                }
            }
            Tool::Step => {
                self.points[0] = p;
                self.points.truncate(1);
            }
            Tool::Text => {}
            _ => {
                self.points.truncate(1);
                self.points.push(p);
            }
        }
    }

    /// Whether this is worth keeping once the button is released.
    pub fn is_meaningful(&self) -> bool {
        match self.tool {
            Tool::Pen | Tool::Marker | Tool::Step => true, // a click leaves a dot or badge
            Tool::Text => !self.text.is_empty(),
            _ => {
                let (a, b) = (self.points[0], *self.points.last().unwrap());
                match self.tool {
                    Tool::Arrow => (b.0 - a.0).hypot(b.1 - a.1) >= MIN_SIZE,
                    _ => (b.0 - a.0).abs() >= MIN_SIZE && (b.1 - a.1).abs() >= MIN_SIZE,
                }
            }
        }
    }

    fn width(&self) -> f64 {
        let base = match self.tool {
            Tool::Pen => PEN_W,
            Tool::Marker => MARKER_W,
            _ => LINE_W,
        };
        base * self.size
    }

    fn paint(&self, palette: &[Color; 5]) -> Color {
        let c = palette[self.color.min(palette.len() - 1)];
        if self.tool == Tool::Marker {
            Color(c.0, c.1, c.2, MARKER_ALPHA)
        } else {
            c
        }
    }

    fn clamped_caret(&self) -> usize {
        let mut idx = self.caret.min(self.text.len());
        while idx > 0 && !self.text.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    pub fn insert_char(&mut self, c: char) {
        let idx = self.clamped_caret();
        self.text.insert(idx, c);
        self.caret = idx + c.len_utf8();
    }

    pub fn backspace(&mut self) {
        let idx = self.clamped_caret();
        if let Some((prev, _)) = self.text[..idx].char_indices().next_back() {
            self.text.remove(prev);
            self.caret = prev;
        } else {
            self.caret = idx;
        }
    }

    pub fn delete_forward(&mut self) {
        let idx = self.clamped_caret();
        if idx < self.text.len() {
            self.text.remove(idx);
        }
        self.caret = idx;
    }

    pub fn delete_word_back(&mut self) {
        let idx = self.clamped_caret();
        if idx == 0 {
            self.caret = 0;
            return;
        }
        let before = &self.text[..idx];
        if before.ends_with('\n') {
            let prev = idx - 1;
            self.text.remove(prev);
            self.caret = prev;
            return;
        }
        let mut new_pos = idx;
        for (pos, ch) in before.char_indices().rev() {
            if ch == '\n' || !ch.is_whitespace() {
                break;
            }
            new_pos = pos;
        }
        for (pos, ch) in self.text[..new_pos].char_indices().rev() {
            if ch.is_whitespace() {
                break;
            }
            new_pos = pos;
        }
        self.text.drain(new_pos..idx);
        self.caret = new_pos;
    }

    pub fn move_left(&mut self, word: bool) {
        let idx = self.clamped_caret();
        if !word {
            self.caret = self.text[..idx]
                .char_indices()
                .next_back()
                .map_or(0, |(pos, _)| pos);
            return;
        }
        let mut pos = idx;
        for (p, ch) in self.text[..pos].char_indices().rev() {
            if !ch.is_whitespace() {
                break;
            }
            pos = p;
        }
        for (p, ch) in self.text[..pos].char_indices().rev() {
            if ch.is_whitespace() {
                break;
            }
            pos = p;
        }
        self.caret = pos;
    }

    pub fn move_right(&mut self, word: bool) {
        let idx = self.clamped_caret();
        if !word {
            self.caret = self.text[idx..]
                .chars()
                .next()
                .map_or(self.text.len(), |c| idx + c.len_utf8());
            return;
        }
        let rest = &self.text[idx..];
        let non_ws = rest
            .char_indices()
            .find(|(_, ch)| ch.is_whitespace())
            .map_or(rest.len(), |(off, _)| off);
        let after = &rest[non_ws..];
        let ws = after
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map_or(after.len(), |(off, _)| off);
        self.caret = idx + non_ws + ws;
    }

    pub fn move_home(&mut self) {
        let idx = self.clamped_caret();
        self.caret = self.text[..idx].rfind('\n').map_or(0, |i| i + 1);
    }

    pub fn move_end(&mut self) {
        let idx = self.clamped_caret();
        self.caret = self.text[idx..].find('\n').map_or(self.text.len(), |i| idx + i);
    }

    pub fn move_vertical(&mut self, down: bool) {
        let idx = self.clamped_caret();
        let line_starts: Vec<usize> = std::iter::once(0)
            .chain(self.text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let line_idx = line_starts.partition_point(|&s| s <= idx) - 1;
        let col_chars = self.text[line_starts[line_idx]..idx].chars().count();
        if !down {
            if line_idx == 0 {
                self.caret = 0;
                return;
            }
            let start = line_starts[line_idx - 1];
            let end = line_starts[line_idx] - 1;
            let offset = self.text[start..end]
                .char_indices()
                .nth(col_chars)
                .map_or(end - start, |(o, _)| o);
            self.caret = start + offset;
        } else {
            if line_idx + 1 >= line_starts.len() {
                self.caret = self.text.len();
                return;
            }
            let start = line_starts[line_idx + 1];
            let end = line_starts
                .get(line_idx + 2)
                .map_or(self.text.len(), |&s| s - 1);
            let offset = self.text[start..end]
                .char_indices()
                .nth(col_chars)
                .map_or(end - start, |(o, _)| o);
            self.caret = start + offset;
        }
    }

    /// Logical bounding box `(x, y, w, h)` of a `Tool::Text` stroke.
    pub fn text_bounds(&self, font: Option<&Font>) -> (f64, f64, f64, f64) {
        let (x, y) = self.points[0];
        let px = TEXT_PX * self.size;
        let step = px * LINE_SPACING as f64;
        let lines: Vec<&str> = self.text.split('\n').collect();
        let max_w = lines
            .iter()
            .map(|l| match font {
                Some(f) => f.measure(l, px as f32) as f64,
                None => l.chars().count() as f64 * px * 0.55,
            })
            .fold(0.0_f64, f64::max);
        let w = max_w.max(px * 0.8);
        let h = (lines.len() - 1) as f64 * step + px * 1.15;
        (x, y, w, h)
    }
}

/// Paint `strokes` onto `canvas`, whose top-left is `origin` in global
/// logical coordinates and which holds `scale` pixels per logical pixel.
/// Nothing is drawn outside `clip` (logical): the selection. Pixelate reads
/// the pixels already on the canvas, so it also pixelates earlier strokes.
/// `live` is the stroke being drawn, last; a text there gets a caret.
/// Without a `font` text and step numbers are skipped.
#[allow(clippy::too_many_arguments)]
pub fn render<'a>(
    canvas: &mut Canvas,
    strokes: impl IntoIterator<Item = &'a Stroke>,
    live: Option<&'a Stroke>,
    origin: (f64, f64),
    scale: f64,
    clip: Rect,
    font: Option<&Font>,
    palette: &[Color; 5],
) {
    let to_px = |v: i32, o: f64, max: usize| {
        (((v as f64 - o) * scale).round() as i64).clamp(0, max as i64) as usize
    };
    let c: Clip = (
        to_px(clip.x, origin.0, canvas.width),
        to_px(clip.y, origin.1, canvas.height),
        to_px(clip.right(), origin.0, canvas.width),
        to_px(clip.bottom(), origin.1, canvas.height),
    );
    if c.0 >= c.2 || c.1 >= c.3 {
        return;
    }
    let pt = |p: (f64, f64)| {
        (
            ((p.0 - origin.0) * scale) as f32,
            ((p.1 - origin.1) * scale) as f32,
        )
    };
    let s = scale as f32;

    for stroke in strokes.into_iter().chain(live) {
        let is_live = live.is_some_and(|l| std::ptr::eq(l, stroke));
        let pts: Vec<(f32, f32)> = stroke.points.iter().map(|&p| pt(p)).collect();
        let (first, last) = (pts[0], *pts.last().unwrap());
        let w = stroke.width() as f32 * s;
        let color = stroke.paint(palette);
        match stroke.tool {
            Tool::Pen | Tool::Marker => canvas.polyline(&pts, w, color, c),
            Tool::Rect => {
                let ring = [first, (last.0, first.1), last, (first.0, last.1), first];
                canvas.polyline(&ring, w, color, c);
            }
            Tool::Ellipse => {
                let (cx, cy) = ((first.0 + last.0) / 2.0, (first.1 + last.1) / 2.0);
                let (a, b) = (
                    (last.0 - first.0).abs() / 2.0,
                    (last.1 - first.1).abs() / 2.0,
                );
                // Ramanujan's circumference, a segment about every 3 px
                let circ =
                    std::f32::consts::PI * (3.0 * (a + b) - ((3.0 * a + b) * (a + 3.0 * b)).sqrt());
                let n = ((circ / 3.0).ceil() as usize).clamp(32, 1024);
                let ring: Vec<_> = (0..=n)
                    .map(|i| {
                        let t = std::f32::consts::TAU * i as f32 / n as f32;
                        (cx + a * t.cos(), cy + b * t.sin())
                    })
                    .collect();
                canvas.polyline(&ring, w, color, c);
            }
            Tool::Triangle => {
                // the apex sits on the start point's edge, the base on the end point's
                let apex = ((first.0 + last.0) / 2.0, first.1);
                let ring = [apex, last, (first.0, last.1), apex];
                canvas.polyline(&ring, w, color, c);
            }
            Tool::Text => {
                let Some(font) = font.filter(|_| !stroke.text.is_empty() || is_live) else {
                    continue;
                };
                paint_text(canvas, font, stroke, first, s, c, is_live, palette);
            }
            Tool::Step => {
                let r = (STEP_R * stroke.size) as f32 * s;
                canvas.circle_clipped(first.0, first.1, r + 1.5 * s, Color(0, 0, 0, 120), c);
                canvas.circle_clipped(first.0, first.1, r, color, c);
                if let Some(font) = font {
                    let luma = 0.299 * color.0 as f32
                        + 0.587 * color.1 as f32
                        + 0.114 * color.2 as f32;
                    let ink = if luma > 160.0 {
                        Color(20, 20, 24, 255)
                    } else {
                        Color::WHITE
                    };
                    let label = stroke.step.to_string();
                    let tpx = if label.len() > 1 { r * 0.95 } else { r * 1.15 }.max(8.0 * s);
                    let tw = font.measure(&label, tpx);
                    let baseline = (first.1 + font.cap_height(tpx) / 2.0).round();
                    canvas.text_clipped(font, &label, first.0 - tw / 2.0, baseline, tpx, ink, c);
                }
            }
            Tool::Arrow => {
                let (dx, dy) = (last.0 - first.0, last.1 - first.1);
                let len = dx.hypot(dy);
                if len < 0.5 {
                    continue;
                }
                let (ux, uy) = (dx / len, dy / len);
                // the head grows with the line but never swallows a short arrow
                let head = (w * 4.0).max(14.0 * s).min(len * 0.8);
                let half = head * 0.5;
                let base = (last.0 - ux * head, last.1 - uy * head);
                canvas.polyline(
                    &[first, (base.0 + ux * 1.0, base.1 + uy * 1.0)],
                    w,
                    color,
                    c,
                );
                canvas.triangle(
                    [
                        last,
                        (base.0 - uy * half, base.1 + ux * half),
                        (base.0 + uy * half, base.1 - ux * half),
                    ],
                    color,
                    c,
                );
            }
            Tool::Pixelate => {
                let area: Clip = (
                    first.0.min(last.0).floor().max(0.0) as usize,
                    first.1.min(last.1).floor().max(0.0) as usize,
                    first.0.max(last.0).ceil().max(0.0) as usize,
                    first.1.max(last.1).ceil().max(0.0) as usize,
                );
                // the grid is anchored at the global origin, so the overlay and
                // the result pixelate the same blocks
                let grid = ((-origin.0 * scale) as f32, (-origin.1 * scale) as f32);
                canvas.pixelate(area, (BLOCK * stroke.size * scale) as f32, grid, c);
            }
        }
    }
}

/// A text stroke at `anchor` (physical px): a dark halo under the glyphs so it
/// reads on any background, and a caret at `stroke.caret` while `caret`.
#[allow(clippy::too_many_arguments)]
fn paint_text(
    canvas: &mut Canvas,
    font: &Font,
    stroke: &Stroke,
    anchor: (f32, f32),
    scale: f32,
    clip: Clip,
    caret: bool,
    palette: &[Color; 5],
) {
    let px = (TEXT_PX * stroke.size) as f32 * scale;
    let step = px * LINE_SPACING;
    let color = stroke.paint(palette);
    let halo = Color(0, 0, 0, 120);
    let d = scale.round().max(1.0);
    let lines: Vec<&str> = stroke.text.split('\n').collect();
    for (i, line) in lines.iter().enumerate() {
        let base = anchor.1 + i as f32 * step + font.ascent(px);
        canvas.text_halo_clipped(font, line, anchor.0, base, px, color, halo, d, clip);
    }
    if caret {
        let caret_pos = stroke.clamped_caret();
        let (mut line_idx, mut col_byte) = (0usize, 0usize);
        let mut offset = 0usize;
        for (i, line) in lines.iter().enumerate() {
            let end = offset + line.len();
            if caret_pos <= end {
                line_idx = i;
                col_byte = caret_pos - offset;
                break;
            }
            offset = end + 1;
        }
        let x = anchor.0
            + font.measure(&lines[line_idx][..col_byte], px)
            + if col_byte == 0 { 0.5 } else { 1.0 } * scale;
        let top = anchor.1 + line_idx as f32 * step;
        let w = 2.0 * scale;
        let r = w / 2.0;
        let bar = [(x, top + r), (x, top + px - r)];
        canvas.polyline(&bar, w + 2.0 * d, halo, clip);
        canvas.polyline(&bar, w, color, clip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_point_tools_follow_the_pointer() {
        let mut s = Stroke::new(Tool::Arrow, 0, (1.0, 1.0));
        s.extend((5.0, 5.0));
        s.extend((9.0, 2.0));
        assert_eq!(s.points, vec![(1.0, 1.0), (9.0, 2.0)]);
    }

    #[test]
    fn pen_drops_samples_that_barely_moved() {
        let mut s = Stroke::new(Tool::Pen, 0, (1.0, 1.0));
        s.extend((1.2, 1.2));
        s.extend((4.0, 1.0));
        assert_eq!(s.points.len(), 2);
    }

    #[test]
    fn stray_clicks_are_not_shapes() {
        let mut r = Stroke::new(Tool::Rect, 0, (10.0, 10.0));
        r.extend((11.0, 30.0));
        assert!(!r.is_meaningful());
        r.extend((30.0, 30.0));
        assert!(r.is_meaningful());
        assert!(Stroke::new(Tool::Pen, 0, (1.0, 1.0)).is_meaningful());
    }

    fn canvas(w: usize, h: usize) -> Vec<u8> {
        vec![0; w * h * 4]
    }

    #[test]
    fn render_is_clipped_and_scaled() {
        let mut data = canvas(40, 40);
        let mut c = Canvas {
            data: &mut data,
            width: 40,
            height: 40,
            translucent: false,
        };
        // canvas at global (100,100), 2 px per logical px; the clip is the left half
        let mut s = Stroke::new(Tool::Rect, 0, (102.0, 102.0));
        s.extend((118.0, 118.0));
        render(
            &mut c,
            [&s],
            None,
            (100.0, 100.0),
            2.0,
            Rect::new(100, 100, 10, 20),
            None,
            &PALETTE,
        );
        let red = |x: usize, y: usize| data[(y * 40 + x) * 4 + 2];
        assert!(red(4, 20) > 200, "left edge of the box, inside the clip");
        assert_eq!(red(36, 20), 0, "right edge is clipped away");
        assert!(red(10, 4) > 200, "top edge");
    }

    #[test]
    fn pixelate_matches_across_origins() {
        // the same global area pixelated on two canvases with different origins
        let fill = |w: usize, h: usize, ox: i32, oy: i32| {
            let mut d = canvas(w, h);
            for y in 0..h {
                for x in 0..w {
                    d[(y * w + x) * 4] = (((x as i32 + ox) * 7 + (y as i32 + oy) * 13) % 251) as u8;
                }
            }
            d
        };
        let mut a = fill(60, 60, 0, 0);
        let mut b = fill(30, 30, 20, 20);
        let mut s = Stroke::new(Tool::Pixelate, 0, (25.0, 25.0));
        s.extend((45.0, 45.0));
        let clip = Rect::new(20, 20, 30, 30);
        render(
            &mut Canvas {
                data: &mut a,
                width: 60,
                height: 60,
                translucent: false,
            },
            [&s],
            None,
            (0.0, 0.0),
            1.0,
            clip,
            None,
            &PALETTE,
        );
        render(
            &mut Canvas {
                data: &mut b,
                width: 30,
                height: 30,
                translucent: false,
            },
            [&s],
            None,
            (20.0, 20.0),
            1.0,
            clip,
            None,
            &PALETTE,
        );
        for y in 25..45 {
            for x in 25..45 {
                assert_eq!(
                    a[(y * 60 + x) * 4],
                    b[((y - 20) * 30 + (x - 20)) * 4],
                    "at {x},{y}"
                );
            }
        }
    }

    #[test]
    fn arrow_has_a_head() {
        let mut data = canvas(100, 40);
        let mut c = Canvas {
            data: &mut data,
            width: 100,
            height: 40,
            translucent: false,
        };
        let mut s = Stroke::new(Tool::Arrow, 4, (5.0, 20.0));
        s.extend((95.0, 20.0));
        render(
            &mut c,
            [&s],
            None,
            (0.0, 0.0),
            1.0,
            Rect::new(0, 0, 100, 40),
            None,
            &PALETTE,
        );
        let lit = |x: usize, y: usize| data[(y * 100 + x) * 4] > 128;
        assert!(lit(50, 20) && !lit(50, 14), "thin shaft");
        assert!(lit(82, 16) && lit(82, 24), "wide head");
    }

    /// Render one stroke on a 100x100 canvas at scale 1 and give back the blue channel.
    fn draw_one(s: &Stroke, clip: Rect, font: Option<&Font>) -> Vec<u8> {
        let mut data = canvas(100, 100);
        let mut c = Canvas {
            data: &mut data,
            width: 100,
            height: 100,
            translucent: false,
        };
        render(&mut c, [s], None, (0.0, 0.0), 1.0, clip, font, &PALETTE);
        data.chunks(4).map(|p| p[0]).collect()
    }

    #[test]
    fn ellipse_is_inscribed_and_clipped() {
        let mut s = Stroke::new(Tool::Ellipse, 4, (20.0, 20.0));
        s.extend((80.0, 60.0));
        let px = draw_one(&s, Rect::new(0, 0, 100, 100), None);
        let lit = |x: usize, y: usize| px[y * 100 + x] > 128;
        assert!(
            lit(50, 20) && lit(50, 60) && lit(20, 40) && lit(80, 40),
            "extremes"
        );
        assert!(!lit(50, 40), "hollow");
        assert!(!lit(22, 22), "the box corner is outside the ellipse");
        let half = draw_one(&s, Rect::new(0, 0, 50, 100), None);
        assert!(half[40 * 100 + 20] > 128 && half[40 * 100 + 80] == 0);
    }

    #[test]
    fn triangle_apex_follows_the_drag_direction() {
        let mut down = Stroke::new(Tool::Triangle, 4, (20.0, 20.0));
        down.extend((80.0, 80.0));
        let px = draw_one(&down, Rect::new(0, 0, 100, 100), None);
        let lit = |x: usize, y: usize| px[y * 100 + x] > 128;
        assert!(
            lit(50, 20) && lit(30, 80) && lit(70, 80) && lit(50, 80),
            "apex top, base bottom"
        );
        assert!(!lit(22, 20), "no top corners");
        let mut up = Stroke::new(Tool::Triangle, 4, (20.0, 80.0));
        up.extend((80.0, 20.0));
        let px = draw_one(&up, Rect::new(0, 0, 100, 100), None);
        assert!(px[80 * 100 + 50] > 128 && px[20 * 100 + 30] > 128 && px[20 * 100 + 22] > 128);
        assert!(px[80 * 100 + 22] == 0, "apex at the start edge: bottom");
    }

    #[test]
    fn shift_makes_squares_circles_and_equilateral_triangles() {
        for tool in [Tool::Rect, Tool::Ellipse] {
            let mut s = Stroke::new(tool, 0, (50.0, 50.0));
            s.extend_with((20.0, 90.0), true);
            assert_eq!(s.points[1], (10.0, 90.0), "{tool:?}: keeps the signs");
            s.extend_with((70.0, 60.0), true);
            assert_eq!(s.points[1], (70.0, 70.0));
        }
        let mut t = Stroke::new(Tool::Triangle, 0, (50.0, 50.0));
        t.extend_with((90.0, 0.0), true);
        let (_, y) = t.points[1];
        assert!((y - (50.0 - 40.0 * EQUILATERAL)).abs() < 1e-9);
        assert_eq!(t.points[1].0, 90.0);
        let mut free = Stroke::new(Tool::Rect, 0, (50.0, 50.0));
        free.extend_with((20.0, 90.0), false);
        assert_eq!(free.points[1], (20.0, 90.0));
        let mut pen = Stroke::new(Tool::Pen, 0, (50.0, 50.0));
        pen.extend_with((20.0, 90.0), true);
        assert_eq!(pen.points[1], (20.0, 90.0));
    }

    #[test]
    fn text_is_meaningful_when_not_empty() {
        let mut s = Stroke::new(Tool::Text, 0, (5.0, 5.0));
        assert!(!s.is_meaningful());
        s.text.push('a');
        assert!(s.is_meaningful());
    }

    #[test]
    fn text_renders_clipped_with_a_caret() {
        let Some(font) = Font::load("sans", 13.0) else {
            return; // no font on this machine
        };
        let mut s = Stroke::new(Tool::Text, 4, (10.0, 10.0));
        s.text = "HHHH\nHH".into();
        s.caret = s.text.len();
        let mut data = canvas(100, 100);
        let mut c = Canvas {
            data: &mut data,
            width: 100,
            height: 100,
            translucent: false,
        };
        render(
            &mut c,
            [&s],
            None,
            (0.0, 0.0),
            1.0,
            Rect::new(0, 0, 100, 100),
            Some(&font),
            &PALETTE,
        );
        let white = |x: usize, y: usize| data[(y * 100 + x) * 4] == 255;
        assert!(data.chunks(4).any(|p| p[0] == 255), "glyphs painted");
        assert!(
            (35..70).any(|y| (10..40).any(|x| white(x, y))),
            "second line below the first"
        );
        let clipped = draw_one(&s, Rect::new(0, 0, 100, 20), Some(&font));
        assert!(
            clipped[30 * 100..].iter().all(|&v| v == 0),
            "clipped to the selection"
        );
        // a live text shows a caret even where it has no glyphs yet
        let empty = Stroke::new(Tool::Text, 4, (10.0, 10.0));
        let mut data = canvas(100, 100);
        let mut c = Canvas {
            data: &mut data,
            width: 100,
            height: 100,
            translucent: false,
        };
        render(
            &mut c,
            [],
            Some(&empty),
            (0.0, 0.0),
            1.0,
            Rect::new(0, 0, 100, 100),
            Some(&font),
            &PALETTE,
        );
        assert!(data.chunks(4).any(|p| p[0] == 255));
    }

    #[test]
    fn step_renders_clipped_with_contrasting_ink() {
        let mut s = Stroke::new(Tool::Step, 1, (50.0, 50.0)).with_step(1);
        s.extend((70.0, 70.0));
        assert_eq!(s.points, vec![(70.0, 70.0)]);
        assert!(s.is_meaningful());

        // yellow (index 1) has high luma -> dark ink; red (index 0) -> white ink
        let font = Font::load("sans", 13.0);
        let mut data = canvas(100, 100);
        let mut c = Canvas {
            data: &mut data,
            width: 100,
            height: 100,
            translucent: false,
        };
        let s1 = Stroke::new(Tool::Step, 1, (50.0, 50.0)).with_step(1);
        render(
            &mut c,
            [&s1],
            None,
            (0.0, 0.0),
            1.0,
            Rect::new(0, 0, 50, 100),
            font.as_ref(),
            &PALETTE,
        );
        let px = |x: usize, y: usize| {
            let i = (y * 100 + x) * 4;
            (data[i], data[i + 1], data[i + 2], data[i + 3])
        };
        assert_eq!(px(43, 50), (10, 214, 255, 255), "yellow inside clip");
        assert_eq!(px(55, 50), (0, 0, 0, 0), "clipped past right edge");
        if font.is_some() {
            // centre of digit '1' on bright yellow uses dark ink
            let (b, g, r, _) = px(50, 50);
            assert!(r < 200 || g < 200 || b < 100);
        }
    }

    #[test]
    fn size_scales_line_width_and_pixelate() {
        let mut small = Stroke::new(Tool::Rect, 4, (20.0, 20.0)).with_size(0.5);
        small.extend((80.0, 80.0));
        let mut big = Stroke::new(Tool::Rect, 4, (20.0, 20.0)).with_size(2.4);
        big.extend((80.0, 80.0));
        let count_lit = |s: &Stroke| {
            draw_one(s, Rect::new(0, 0, 100, 100), None)
                .into_iter()
                .filter(|&v| v > 128)
                .count()
        };
        assert!(count_lit(&big) > count_lit(&small) * 2);
    }

    #[test]
    fn utf8_text_editing_and_caret_navigation() {
        let mut s = Stroke::new(Tool::Text, 0, (10.0, 10.0));
        for ch in "olá mundo\nçã".chars() {
            s.insert_char(ch);
        }
        assert_eq!(s.text, "olá mundo\nçã");
        assert_eq!(s.caret, s.text.len());

        // up to first line (column 2 -> after "ol")
        s.move_vertical(false);
        s.insert_char('X');
        assert_eq!(s.text, "olXá mundo\nçã");

        // move left by word across "olXá" -> start of line; word right -> "mundo"
        s.move_right(false); // past 'á'
        s.move_left(true);
        assert_eq!(s.caret, 0);
        s.move_right(true);
        assert_eq!(&s.text[s.caret..], "mundo\nçã");

        // Home / End and Delete
        s.move_end();
        assert_eq!(&s.text[s.caret..], "\nçã");
        s.move_home();
        assert_eq!(s.caret, 0);
        s.delete_forward();
        assert_eq!(s.text, "lXá mundo\nçã");

        // Backspace & Ctrl+Backspace
        s.move_end();
        s.delete_word_back();
        assert_eq!(s.text, "lXá \nçã");
        s.backspace();
        assert_eq!(s.text, "lXá\nçã");
        s.move_vertical(true);
        s.move_end();
        s.delete_word_back();
        assert_eq!(s.text, "lXá\n");
        s.delete_word_back();
        assert_eq!(s.text, "lXá");
    }
}
