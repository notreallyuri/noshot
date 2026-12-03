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
}
