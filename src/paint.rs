//! Small software drawing helpers for the overlay: alpha-blended rounded
//! boxes, circles and text, straight onto a B,G,R,A frame.

use std::process::Command;

/// Straight (not premultiplied) R, G, B, A.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub u8, pub u8, pub u8, pub u8);

impl Color {
    pub const WHITE: Color = Color(255, 255, 255, 255);
}

/// A rectangle in physical pixels of one canvas.
#[derive(Clone, Copy, Debug)]
pub struct Box2 {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// A pixel rectangle (x0, y0, x1, y1) that drawing is limited to.
pub type Clip = (usize, usize, usize, usize);

pub struct Canvas<'a> {
    pub data: &'a mut [u8],
    pub width: usize,
    pub height: usize,
}

impl Canvas<'_> {
    #[inline]
    fn blend(&mut self, x: usize, y: usize, c: Color, coverage: f32) {
        let a = c.3 as f32 / 255.0 * coverage.clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let px = &mut self.data[(y * self.width + x) * 4..][..4];
        for (dst, src) in px[..3].iter_mut().zip([c.2, c.1, c.0]) {
            *dst = (src as f32 * a + *dst as f32 * (1.0 - a)).round() as u8;
        }
        px[3] = 255;
    }

    /// Pixel range covering [lo, hi), clipped to `max`.
    fn span(lo: f32, hi: f32, max: usize) -> std::ops::Range<usize> {
        (lo.floor().max(0.0) as usize)..(hi.ceil().max(0.0) as usize).min(max)
    }

    /// Fill a box with rounded corners, anti-aliased along the edges.
    pub fn rounded_rect(&mut self, b: Box2, radius: f32, c: Color) {
        let r = radius.min(b.w / 2.0).min(b.h / 2.0).max(0.0);
        let (cx, cy) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
        let (hx, hy) = (b.w / 2.0 - r, b.h / 2.0 - r);
        for y in Self::span(b.y, b.y + b.h, self.height) {
            for x in Self::span(b.x, b.x + b.w, self.width) {
                // signed distance to a rounded box, sampled at the pixel centre
                let qx = ((x as f32 + 0.5 - cx).abs() - hx).max(0.0);
                let qy = ((y as f32 + 0.5 - cy).abs() - hy).max(0.0);
                let outside = (qx * qx + qy * qy).sqrt() - r;
                // straight edges: coverage from how much of the pixel is inside
                let ex = (b.x + b.w).min(x as f32 + 1.0) - b.x.max(x as f32);
                let ey = (b.y + b.h).min(y as f32 + 1.0) - b.y.max(y as f32);
                let cov = (0.5 - outside).min(ex).min(ey);
                self.blend(x, y, c, cov);
            }
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, radius: f32, c: Color) {
        for y in Self::span(cy - radius - 1.0, cy + radius + 1.0, self.height) {
            for x in Self::span(cx - radius - 1.0, cx + radius + 1.0, self.width) {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                self.blend(x, y, c, radius + 0.5 - d);
            }
        }
    }

    /// A line through `pts` with round caps and joins, `width` thick. The
    /// whole line is blended once, so a translucent colour does not get
    /// darker where the line crosses itself.
    pub fn polyline(&mut self, pts: &[(f32, f32)], width: f32, c: Color, clip: Clip) {
        let Some(&first) = pts.first() else { return };
        let r = width / 2.0;
        let (mut lo, mut hi) = (first, first);
        for p in pts {
            lo = (lo.0.min(p.0), lo.1.min(p.1));
            hi = (hi.0.max(p.0), hi.1.max(p.1));
        }
        let xs = Self::span(lo.0 - r - 1.0, hi.0 + r + 1.0, clip.2.min(self.width));
        let ys = Self::span(lo.1 - r - 1.0, hi.1 + r + 1.0, clip.3.min(self.height));
        let (xs, ys) = (xs.start.max(clip.0)..xs.end, ys.start.max(clip.1)..ys.end);
        if xs.is_empty() || ys.is_empty() {
            return;
        }
        let bw = xs.len();
        let mut cov = vec![0.0_f32; bw * ys.len()];
        let segments: Vec<_> =
            if pts.len() == 1 { vec![(first, first)] } else { pts.windows(2).map(|w| (w[0], w[1])).collect() };
        for (a, b) in segments {
            let sx = Self::span(a.0.min(b.0) - r - 1.0, a.0.max(b.0) + r + 1.0, xs.end);
            let sy = Self::span(a.1.min(b.1) - r - 1.0, a.1.max(b.1) + r + 1.0, ys.end);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len2 = dx * dx + dy * dy;
            for y in sy.start.max(ys.start)..sy.end {
                for x in sx.start.max(xs.start)..sx.end {
                    let (px, py) = (x as f32 + 0.5 - a.0, y as f32 + 0.5 - a.1);
                    let t = if len2 > 0.0 { ((px * dx + py * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                    let d = ((px - t * dx).powi(2) + (py - t * dy).powi(2)).sqrt();
                    let v = &mut cov[(y - ys.start) * bw + (x - xs.start)];
                    *v = v.max(r + 0.5 - d);
                }
            }
        }
        for y in ys.clone() {
            for x in xs.clone() {
                self.blend(x, y, c, cov[(y - ys.start) * bw + (x - xs.start)]);
            }
        }
    }

    /// A filled triangle, anti-aliased.
    pub fn triangle(&mut self, p: [(f32, f32); 3], c: Color, clip: Clip) {
        let lo = (p.iter().map(|q| q.0).fold(f32::MAX, f32::min), p.iter().map(|q| q.1).fold(f32::MAX, f32::min));
        let hi = (p.iter().map(|q| q.0).fold(f32::MIN, f32::max), p.iter().map(|q| q.1).fold(f32::MIN, f32::max));
        let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[1].1 - p[0].1) * (p[2].0 - p[0].0);
        if area == 0.0 {
            return;
        }
        let sign = area.signum();
        for y in Self::span(lo.1 - 1.0, hi.1 + 1.0, clip.3.min(self.height)) {
            for x in Self::span(lo.0 - 1.0, hi.0 + 1.0, clip.2.min(self.width)) {
                if x < clip.0 || y < clip.1 {
                    continue;
                }
                let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                // signed distance to the nearest edge line, positive inside
                let mut d = f32::MAX;
                for i in 0..3 {
                    let (a, b) = (p[i], p[(i + 1) % 3]);
                    let (ex, ey) = (b.0 - a.0, b.1 - a.1);
                    let len = (ex * ex + ey * ey).sqrt().max(1e-6);
                    d = d.min(sign * (ex * (cy - a.1) - ey * (cx - a.0)) / len);
                }
                self.blend(x, y, c, d + 0.5);
            }
        }
    }

    /// Replace the pixels of `area` by block averages. Blocks are `block` px
    /// square on a grid starting at `grid`; each is averaged over the part of
    /// it inside `clip` and painted over the part inside `area` too.
    pub fn pixelate(&mut self, area: Clip, block: f32, grid: (f32, f32), clip: Clip) {
        let clip = (clip.0, clip.1, clip.2.min(self.width), clip.3.min(self.height));
        let area = (area.0.max(clip.0), area.1.max(clip.1), area.2.min(clip.2), area.3.min(clip.3));
        if area.0 >= area.2 || area.1 >= area.3 || block < 1.0 {
            return;
        }
        let edge = |i: i64, origin: f32| (origin + i as f32 * block).round() as i64;
        let first = |v: usize, origin: f32| ((v as f32 - origin) / block).floor() as i64;
        let last = |v: usize, origin: f32| ((v as f32 - origin) / block).ceil() as i64;
        for by in first(area.1, grid.1)..last(area.3, grid.1) {
            for bx in first(area.0, grid.0)..last(area.2, grid.0) {
                let (x0, x1) = (edge(bx, grid.0).max(clip.0 as i64), edge(bx + 1, grid.0).min(clip.2 as i64));
                let (y0, y1) = (edge(by, grid.1).max(clip.1 as i64), edge(by + 1, grid.1).min(clip.3 as i64));
                if x0 >= x1 || y0 >= y1 {
                    continue;
                }
                let mut sum = [0u64; 3];
                for y in y0..y1 {
                    for x in x0..x1 {
                        let px = &self.data[(y as usize * self.width + x as usize) * 4..][..3];
                        for (s, v) in sum.iter_mut().zip(px) {
                            *s += *v as u64;
                        }
                    }
                }
                let n = ((x1 - x0) * (y1 - y0)) as u64;
                let avg = sum.map(|s| ((s + n / 2) / n) as u8);
                for y in y0.max(area.1 as i64)..y1.min(area.3 as i64) {
                    for x in x0.max(area.0 as i64)..x1.min(area.2 as i64) {
                        self.data[(y as usize * self.width + x as usize) * 4..][..3].copy_from_slice(&avg);
                    }
                }
            }
        }
    }

    /// Draw `s` with its left edge at `x` and baseline at `baseline`.
    pub fn text(&mut self, font: &Font, s: &str, x: f32, baseline: f32, px: f32, c: Color) {
        let mut pen = x;
        for ch in s.chars() {
            let (m, bitmap) = font.inner.rasterize(ch, px);
            let gx = (pen + m.xmin as f32).round() as i64;
            let gy = (baseline - (m.height as i32 + m.ymin) as f32).round() as i64;
            for row in 0..m.height {
                let y = gy + row as i64;
                if y < 0 || y >= self.height as i64 {
                    continue;
                }
                for col in 0..m.width {
                    let x = gx + col as i64;
                    if x < 0 || x >= self.width as i64 {
                        continue;
                    }
                    let cov = bitmap[row * m.width + col] as f32 / 255.0;
                    self.blend(x as usize, y as usize, c, cov);
                }
            }
            pen += m.advance_width;
        }
    }
}

pub struct Font {
    inner: fontdue::Font,
}

impl Font {
    /// The system's sans-serif, via fontconfig. None if there's no usable
    /// font, in which case the overlay simply goes without text.
    pub fn system() -> Option<Font> {
        let out = Command::new("fc-match").args(["-f", "%{file}", "sans-serif:weight=medium"]).output().ok()?;
        let path = String::from_utf8(out.stdout).ok()?;
        let bytes = std::fs::read(path.trim()).ok()?;
        let inner = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()?;
        Some(Font { inner })
    }

    pub fn measure(&self, s: &str, px: f32) -> f32 {
        s.chars().map(|c| self.inner.metrics(c, px).advance_width).sum()
    }

    /// Distance from the baseline up to the top of capital letters, roughly.
    pub fn ascent(&self, px: f32) -> f32 {
        self.inner.horizontal_line_metrics(px).map(|m| m.ascent).unwrap_or(px * 0.8)
    }

    pub fn descent(&self, px: f32) -> f32 {
        self.inner.horizontal_line_metrics(px).map(|m| -m.descent).unwrap_or(px * 0.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_fills_inside_and_leaves_corner() {
        let mut data = vec![0u8; 20 * 20 * 4];
        let mut c = Canvas { data: &mut data, width: 20, height: 20 };
        c.rounded_rect(Box2 { x: 0.0, y: 0.0, w: 20.0, h: 20.0 }, 8.0, Color(255, 0, 0, 255));
        // centre is solid red (B,G,R,A order)
        assert_eq!(&data[(10 * 20 + 10) * 4..][..3], &[0, 0, 255]);
        // the very corner is outside the rounding
        assert_eq!(&data[..3], &[0, 0, 0]);
    }

    #[test]
    fn polyline_covers_its_path_once() {
        let mut data = vec![0u8; 20 * 20 * 4];
        let mut c = Canvas { data: &mut data, width: 20, height: 20 };
        // a translucent line doubling back on itself is blended only once
        c.polyline(&[(2.0, 10.0), (18.0, 10.0), (2.0, 10.0)], 4.0, Color(255, 0, 0, 128), (0, 0, 20, 20));
        let mid = data[(10 * 20 + 10) * 4 + 2];
        assert!((126..=130).contains(&mid), "{mid}");
        assert_eq!(data[(2 * 20 + 10) * 4 + 2], 0);
    }

    #[test]
    fn pixelate_averages_blocks() {
        let mut data = vec![0u8; 8 * 4 * 4];
        for (i, px) in data.chunks_mut(4).enumerate() {
            px[0] = if i % 8 < 2 { 0 } else { 100 };
        }
        let mut c = Canvas { data: &mut data, width: 8, height: 4 };
        c.pixelate((0, 0, 8, 4), 4.0, (0.0, 0.0), (0, 0, 8, 4));
        assert_eq!(data[0], 50);
        assert_eq!(data[7 * 4], 100);
    }
}
