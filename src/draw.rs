//! Annotations: the tools, the strokes drawn with them, and how a stroke is
//! rendered onto a pixel buffer. Strokes live in global logical coordinates,
//! so the same list paints the overlay (per monitor, at its scale) and the
//! final image (at its scale) and survives moving the selection.

use crate::image::Rect;
use crate::paint::{Canvas, Clip, Color};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Pen,
    Arrow,
    Rect,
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
            Tool::Marker => 'M',
            Tool::Pixelate => 'B',
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Tool::Pen => "Pen",
            Tool::Arrow => "Arrow",
            Tool::Rect => "Rectangle",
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

/// Thicknesses in logical px.
const PEN_W: f64 = 3.5;
const LINE_W: f64 = 4.0;
const MARKER_W: f64 = 18.0;
const MARKER_ALPHA: u8 = 105;
/// Pixelate blocks, in logical px, on a grid anchored at the global origin.
const BLOCK: f64 = 10.0;
/// A box or arrow shorter than this (logical px) is a stray click, not a drawing.
const MIN_SIZE: f64 = 3.0;
/// Pen and marker samples closer than this are dropped.
const MIN_STEP: f64 = 0.75;

/// One drawing. Pen and marker keep every sample of the drag; arrow,
/// rectangle and pixelate keep just the start and the current end.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub tool: Tool,
    /// index into `PALETTE`
    pub color: usize,
    pub points: Vec<(f64, f64)>,
}

impl Stroke {
    pub fn new(tool: Tool, color: usize, at: (f64, f64)) -> Self {
        Self {
            tool,
            color,
            points: vec![at],
        }
    }

    pub fn extend(&mut self, p: (f64, f64)) {
        match self.tool {
            Tool::Pen | Tool::Marker => {
                let last = *self.points.last().expect("never empty");
                if (p.0 - last.0).hypot(p.1 - last.1) >= MIN_STEP {
                    self.points.push(p);
                }
            }
            _ => {
                self.points.truncate(1);
                self.points.push(p);
            }
        }
    }

    /// Whether this is worth keeping once the button is released.
    pub fn is_meaningful(&self) -> bool {
        match self.tool {
            Tool::Pen | Tool::Marker => true, // a click leaves a dot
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
        match self.tool {
            Tool::Pen => PEN_W,
            Tool::Marker => MARKER_W,
            _ => LINE_W,
        }
    }

    fn paint(&self) -> Color {
        let c = PALETTE[self.color.min(PALETTE.len() - 1)];
        if self.tool == Tool::Marker {
            Color(c.0, c.1, c.2, MARKER_ALPHA)
        } else {
            c
        }
    }
}

/// Paint `strokes` onto `canvas`, whose top-left is `origin` in global
/// logical coordinates and which holds `scale` pixels per logical pixel.
/// Nothing is drawn outside `clip` (logical): the selection. Pixelate reads
/// the pixels already on the canvas, so it also pixelates earlier strokes.
pub fn render<'a>(
    canvas: &mut Canvas,
    strokes: impl IntoIterator<Item = &'a Stroke>,
    origin: (f64, f64),
    scale: f64,
    clip: Rect,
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

    for stroke in strokes {
        let pts: Vec<(f32, f32)> = stroke.points.iter().map(|&p| pt(p)).collect();
        let (first, last) = (pts[0], *pts.last().unwrap());
        let w = stroke.width() as f32 * s;
        let color = stroke.paint();
        match stroke.tool {
            Tool::Pen | Tool::Marker => canvas.polyline(&pts, w, color, c),
            Tool::Rect => {
                let ring = [first, (last.0, first.1), last, (first.0, last.1), first];
                canvas.polyline(&ring, w, color, c);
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
                canvas.pixelate(area, (BLOCK * scale) as f32, grid, c);
            }
        }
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
            (100.0, 100.0),
            2.0,
            Rect::new(100, 100, 10, 20),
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
            (0.0, 0.0),
            1.0,
            clip,
        );
        render(
            &mut Canvas {
                data: &mut b,
                width: 30,
                height: 30,
                translucent: false,
            },
            [&s],
            (20.0, 20.0),
            1.0,
            clip,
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
        render(&mut c, [&s], (0.0, 0.0), 1.0, Rect::new(0, 0, 100, 40));
        let lit = |x: usize, y: usize| data[(y * 100 + x) * 4] > 128;
        assert!(lit(50, 20) && !lit(50, 14), "thin shaft");
        assert!(lit(82, 16) && lit(82, 24), "wide head");
    }
}
