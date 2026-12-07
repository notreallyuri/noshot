//! Small software drawing helpers for the overlay: alpha-blended rounded
//! boxes, circles and text, straight onto a B,G,R,A frame.

use std::process::Command;

/// Straight (not premultiplied) R, G, B, A.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub u8, pub u8, pub u8, pub u8);

impl Color {
    pub const WHITE: Color = Color(255, 255, 255, 255);
    pub const BLACK: Color = Color(0, 0, 0, 255);

    /// `#rrggbb` or `#rrggbbaa`.
    pub fn parse(s: &str) -> Result<Color, String> {
        let bad = || format!("invalid colour {s:?}: expected \"#rrggbb\" or \"#rrggbbaa\"");
        let hex = s.trim().strip_prefix('#').ok_or_else(bad)?;
        if !hex.is_ascii() || !(hex.len() == 6 || hex.len() == 8) {
            return Err(bad());
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| bad());
        Ok(Color(
            byte(0)?,
            byte(2)?,
            byte(4)?,
            if hex.len() == 8 { byte(6)? } else { 255 },
        ))
    }

    /// The same colour with its alpha multiplied by `k`.
    pub fn fade(self, k: f32) -> Color {
        Color(
            self.0,
            self.1,
            self.2,
            (self.3 as f32 * k).round().clamp(0.0, 255.0) as u8,
        )
    }

    /// Linear blend towards `o`, `t` in 0..=1 (alpha included).
    pub fn mix(self, o: Color, t: f32) -> Color {
        let m = |a: u8, b: u8| {
            (a as f32 + (b as f32 - a as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Color(
            m(self.0, o.0),
            m(self.1, o.1),
            m(self.2, o.2),
            m(self.3, o.3),
        )
    }

    pub fn opaque(self) -> Color {
        Color(self.0, self.1, self.2, 255)
    }
}

impl<'de> serde::Deserialize<'de> for Color {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = <String as serde::Deserialize>::deserialize(d)?;
        Color::parse(&s).map_err(serde::de::Error::custom)
    }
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
    /// The buffer is premultiplied ARGB that may be partly transparent (a
    /// layer surface with a shadow). Otherwise it is an opaque frame and
    /// every touched pixel ends up fully opaque.
    pub translucent: bool,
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
        // premultiplied "over": the new alpha is a + dst_alpha * (1 - a)
        px[3] = if self.translucent {
            (a * 255.0 + px[3] as f32 * (1.0 - a)).round() as u8
        } else {
            255
        };
    }

    /// Pixel range covering [lo, hi), clipped to `max`.
    fn span(lo: f32, hi: f32, max: usize) -> std::ops::Range<usize> {
        (lo.floor().max(0.0) as usize)..(hi.ceil().max(0.0) as usize).min(max)
    }

    /// Signed distance from the centre of pixel (x, y) to a rounded box
    /// (negative inside).
    #[inline]
    fn sdf(b: Box2, r: f32, x: usize, y: usize) -> f32 {
        let (cx, cy) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
        let (hx, hy) = (b.w / 2.0 - r, b.h / 2.0 - r);
        let qx = (x as f32 + 0.5 - cx).abs() - hx;
        let qy = (y as f32 + 0.5 - cy).abs() - hy;
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
    }

    /// A soft shadow of a rounded box: `blur` px of falloff, shifted down by
    /// `dy`. Only touches the pixels around the box.
    pub fn shadow(&mut self, b: Box2, radius: f32, blur: f32, dy: f32, c: Color) {
        let r = radius.min(b.w / 2.0).min(b.h / 2.0).max(0.0);
        let b = Box2 { y: b.y + dy, ..b };
        for y in Self::span(b.y - blur, b.y + b.h + blur, self.height) {
            for x in Self::span(b.x - blur, b.x + b.w + blur, self.width) {
                let t = (1.0 - (Self::sdf(b, r, x, y) + blur * 0.3) / (blur * 1.3)).clamp(0.0, 1.0);
                self.blend(x, y, c, t * t * (3.0 - 2.0 * t));
            }
        }
    }

    /// An outline `width` thick running just inside the edge of a rounded box.
    pub fn rounded_outline(&mut self, b: Box2, radius: f32, width: f32, c: Color) {
        let r = radius.min(b.w / 2.0).min(b.h / 2.0).max(0.0);
        for y in Self::span(b.y, b.y + b.h, self.height) {
            for x in Self::span(b.x, b.x + b.w, self.width) {
                let d = Self::sdf(b, r, x, y);
                let cov = (0.5 - d).clamp(0.0, 1.0) - (0.5 - d - width).clamp(0.0, 1.0);
                self.blend(x, y, c, cov);
            }
        }
    }

    /// Blend a plain pixel rectangle.
    pub fn fill(&mut self, (x0, y0, x1, y1): Clip, c: Color) {
        for y in y0.min(self.height)..y1.min(self.height) {
            for x in x0.min(self.width)..x1.min(self.width) {
                self.blend(x, y, c, 1.0);
            }
        }
    }

    /// Fill a box with rounded corners, anti-aliased along the edges.
    pub fn rounded_rect(&mut self, b: Box2, radius: f32, c: Color) {
        let r = radius.min(b.w / 2.0).min(b.h / 2.0).max(0.0);
        for y in Self::span(b.y, b.y + b.h, self.height) {
            for x in Self::span(b.x, b.x + b.w, self.width) {
                // signed distance to the rounded box, negative inside (with a
                // radius under half a pixel the interior must not stop at 0)
                let outside = Self::sdf(b, r, x, y);
                // straight edges: coverage from how much of the pixel is inside
                let ex = (b.x + b.w).min(x as f32 + 1.0) - b.x.max(x as f32);
                let ey = (b.y + b.h).min(y as f32 + 1.0) - b.y.max(y as f32);
                let cov = (0.5 - outside).min(ex).min(ey);
                self.blend(x, y, c, cov);
            }
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, radius: f32, c: Color) {
        self.circle_clipped(cx, cy, radius, c, (0, 0, self.width, self.height));
    }

    pub fn circle_clipped(&mut self, cx: f32, cy: f32, radius: f32, c: Color, clip: Clip) {
        let ys = Self::span(cy - radius - 1.0, cy + radius + 1.0, clip.3.min(self.height));
        let xs = Self::span(cx - radius - 1.0, cx + radius + 1.0, clip.2.min(self.width));
        for y in ys.start.max(clip.1)..ys.end {
            for x in xs.start.max(clip.0)..xs.end {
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
        let segments: Vec<_> = if pts.len() == 1 {
            vec![(first, first)]
        } else {
            pts.windows(2).map(|w| (w[0], w[1])).collect()
        };
        for (a, b) in segments {
            let sx = Self::span(a.0.min(b.0) - r - 1.0, a.0.max(b.0) + r + 1.0, xs.end);
            let sy = Self::span(a.1.min(b.1) - r - 1.0, a.1.max(b.1) + r + 1.0, ys.end);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len2 = dx * dx + dy * dy;
            for y in sy.start.max(ys.start)..sy.end {
                for x in sx.start.max(xs.start)..sx.end {
                    let (px, py) = (x as f32 + 0.5 - a.0, y as f32 + 0.5 - a.1);
                    let t = if len2 > 0.0 {
                        ((px * dx + py * dy) / len2).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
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
        let lo = (
            p.iter().map(|q| q.0).fold(f32::MAX, f32::min),
            p.iter().map(|q| q.1).fold(f32::MAX, f32::min),
        );
        let hi = (
            p.iter().map(|q| q.0).fold(f32::MIN, f32::max),
            p.iter().map(|q| q.1).fold(f32::MIN, f32::max),
        );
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
        let clip = (
            clip.0,
            clip.1,
            clip.2.min(self.width),
            clip.3.min(self.height),
        );
        let area = (
            area.0.max(clip.0),
            area.1.max(clip.1),
            area.2.min(clip.2),
            area.3.min(clip.3),
        );
        if area.0 >= area.2 || area.1 >= area.3 || block < 1.0 {
            return;
        }
        let edge = |i: i64, origin: f32| (origin + i as f32 * block).round() as i64;
        let first = |v: usize, origin: f32| ((v as f32 - origin) / block).floor() as i64;
        let last = |v: usize, origin: f32| ((v as f32 - origin) / block).ceil() as i64;
        for by in first(area.1, grid.1)..last(area.3, grid.1) {
            for bx in first(area.0, grid.0)..last(area.2, grid.0) {
                let (x0, x1) = (
                    edge(bx, grid.0).max(clip.0 as i64),
                    edge(bx + 1, grid.0).min(clip.2 as i64),
                );
                let (y0, y1) = (
                    edge(by, grid.1).max(clip.1 as i64),
                    edge(by + 1, grid.1).min(clip.3 as i64),
                );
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
                        self.data[(y as usize * self.width + x as usize) * 4..][..3]
                            .copy_from_slice(&avg);
                    }
                }
            }
        }
    }

    /// Draw `s` with its left edge at `x` and baseline at `baseline`.
    pub fn text(&mut self, font: &Font, s: &str, x: f32, baseline: f32, px: f32, c: Color) {
        let all = (0, 0, self.width, self.height);
        self.text_clipped(font, s, x, baseline, px, c, all);
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_glyph(
        &mut self,
        m: &fontdue::Metrics,
        bitmap: &[u8],
        pen: f32,
        baseline: f32,
        c: Color,
        clip: Clip,
    ) {
        let (cx1, cy1) = (
            clip.2.min(self.width) as i64,
            clip.3.min(self.height) as i64,
        );
        let (cx0, cy0) = (clip.0 as i64, clip.1 as i64);
        let gx = (pen + m.xmin as f32).round() as i64;
        let gy = (baseline - (m.height as i32 + m.ymin) as f32).round() as i64;
        for row in 0..m.height {
            let y = gy + row as i64;
            if y < cy0 || y >= cy1 {
                continue;
            }
            for col in 0..m.width {
                let x = gx + col as i64;
                if x < cx0 || x >= cx1 {
                    continue;
                }
                let cov = bitmap[row * m.width + col] as f32 / 255.0;
                self.blend(x as usize, y as usize, c, cov);
            }
        }
    }

    /// Like `text`, but nothing outside `clip` is touched.
    #[allow(clippy::too_many_arguments)]
    pub fn text_clipped(
        &mut self,
        font: &Font,
        s: &str,
        x: f32,
        baseline: f32,
        px: f32,
        c: Color,
        clip: Clip,
    ) {
        let mut pen = x;
        for ch in s.chars() {
            let (m, bitmap) = font.inner.rasterize(ch, px);
            self.blit_glyph(&m, &bitmap, pen, baseline, c, clip);
            pen += m.advance_width;
        }
    }

    /// Like `text_clipped`, with an 8-neighbour halo of radius `d` drawn beneath
    /// the glyphs. Rasterizes each character once rather than nine times.
    #[allow(clippy::too_many_arguments)]
    pub fn text_halo_clipped(
        &mut self,
        font: &Font,
        s: &str,
        x: f32,
        baseline: f32,
        px: f32,
        c: Color,
        halo: Color,
        d: f32,
        clip: Clip,
    ) {
        let mut glyphs = Vec::with_capacity(s.len());
        let mut pen = x;
        for ch in s.chars() {
            let (m, bitmap) = font.inner.rasterize(ch, px);
            glyphs.push((pen, m, bitmap));
            pen += m.advance_width;
        }
        for (ox, oy) in [
            (-d, 0.0),
            (d, 0.0),
            (0.0, -d),
            (0.0, d),
            (-d, -d),
            (d, -d),
            (-d, d),
            (d, d),
        ] {
            for (pen, m, bitmap) in &glyphs {
                self.blit_glyph(m, bitmap, pen + ox, baseline + oy, halo, clip);
            }
        }
        for (pen, m, bitmap) in &glyphs {
            self.blit_glyph(m, bitmap, *pen, baseline, c, clip);
        }
    }
}

pub struct Font {
    inner: fontdue::Font,
    /// Text size in logical px.
    pub size: f32,
}

impl Font {
    /// The font fontconfig picks for `pattern`. None if there's no usable
    /// font, in which case the overlay simply goes without text.
    pub fn load(pattern: &str, size: f32) -> Option<Font> {
        let out = Command::new("fc-match")
            .args(["-f", "%{file}", pattern])
            .output()
            .ok()?;
        let path = String::from_utf8(out.stdout).ok()?;
        let bytes = std::fs::read(path.trim()).ok()?;
        let inner = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()?;
        Some(Font { inner, size })
    }

    pub fn measure(&self, s: &str, px: f32) -> f32 {
        s.chars()
            .map(|c| self.inner.metrics(c, px).advance_width)
            .sum()
    }

    /// Distance from the top of a line to its baseline at `px`.
    pub fn ascent(&self, px: f32) -> f32 {
        self.inner
            .horizontal_line_metrics(px)
            .map_or(px * 0.8, |m| m.ascent)
    }

    /// Height of capital letters (and digits): what "vertically centred"
    /// should line up with.
    pub fn cap_height(&self, px: f32) -> f32 {
        let h = self.inner.metrics('H', px).height as f32;
        if h > 0.0 { h } else { px * 0.7 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_parsing() {
        assert_eq!(Color::parse("#0a84ff"), Ok(Color(10, 132, 255, 255)));
        assert_eq!(Color::parse("#FFFFFF28"), Ok(Color(255, 255, 255, 40)));
        for bad in [
            "", "0a84ff", "#fff", "#12345", "#gg0000", "#0a84ff1", "#ééé",
        ] {
            let e = Color::parse(bad).unwrap_err();
            assert!(e.contains("#rrggbb"), "{e}");
        }
    }

    #[test]
    fn square_corners_fill_opaque() {
        // radius 0 used to give the whole interior coverage 0.5 (half see-through)
        for r in [0.0, 0.3, 4.0] {
            let mut data = vec![0u8; 20 * 20 * 4];
            let mut c = Canvas {
                data: &mut data,
                width: 20,
                height: 20,
                translucent: true,
            };
            c.rounded_rect(
                Box2 {
                    x: 2.0,
                    y: 2.0,
                    w: 16.0,
                    h: 16.0,
                },
                r,
                Color(10, 20, 30, 255),
            );
            for (x, y) in [(10, 10), (5, 5), (12, 4), (2, 10), (17, 10)] {
                assert_eq!(
                    &data[(y * 20 + x) * 4..][..4],
                    &[30, 20, 10, 255],
                    "radius {r} at {x},{y}"
                );
            }
        }
    }

    #[test]
    fn translucent_canvas_keeps_premultiplied_alpha() {
        let mut data = vec![0u8; 4];
        let mut c = Canvas {
            data: &mut data,
            width: 1,
            height: 1,
            translucent: true,
        };
        c.fill((0, 0, 1, 1), Color(255, 0, 0, 128));
        assert_eq!(data, [0, 0, 128, 128]);
        let mut c = Canvas {
            data: &mut data,
            width: 1,
            height: 1,
            translucent: true,
        };
        c.fill((0, 0, 1, 1), Color(255, 0, 0, 255));
        assert_eq!(data, [0, 0, 255, 255]);
    }

    #[test]
    fn panel_colour_on_cleared_translucent_canvas_is_premultiplied() {
        let mut data = vec![0u8; 4];
        let mut c = Canvas {
            data: &mut data,
            width: 1,
            height: 1,
            translucent: true,
        };
        c.fill((0, 0, 1, 1), Color(28, 28, 32, 0xeb));
        // B, G, R scaled by 235/255, alpha kept: ~92% opaque on screen
        assert_eq!(data, [29, 26, 26, 0xeb]);
        // an opaque layer on top replaces it
        let mut c = Canvas {
            data: &mut data,
            width: 1,
            height: 1,
            translucent: true,
        };
        c.fill((0, 0, 1, 1), Color(28, 28, 32, 255));
        assert_eq!(data, [32, 28, 28, 255]);
    }

    #[test]
    fn shadow_fades_out() {
        let mut data = vec![255u8; 60 * 60 * 4];
        let mut c = Canvas {
            data: &mut data,
            width: 60,
            height: 60,
            translucent: false,
        };
        c.shadow(
            Box2 {
                x: 20.0,
                y: 20.0,
                w: 20.0,
                h: 20.0,
            },
            4.0,
            10.0,
            0.0,
            Color(0, 0, 0, 200),
        );
        let at = |x: usize, y: usize| data[(y * 60 + x) * 4];
        assert!(at(30, 15) < at(30, 8) && at(30, 30) < 100);
        assert_eq!(at(0, 0), 255);
    }

    #[test]
    fn rounded_rect_fills_inside_and_leaves_corner() {
        let mut data = vec![0u8; 20 * 20 * 4];
        let mut c = Canvas {
            data: &mut data,
            width: 20,
            height: 20,
            translucent: false,
        };
        c.rounded_rect(
            Box2 {
                x: 0.0,
                y: 0.0,
                w: 20.0,
                h: 20.0,
            },
            8.0,
            Color(255, 0, 0, 255),
        );
        // centre is solid red (B,G,R,A order)
        assert_eq!(&data[(10 * 20 + 10) * 4..][..3], &[0, 0, 255]);
        // the very corner is outside the rounding
        assert_eq!(&data[..3], &[0, 0, 0]);
    }

    #[test]
    fn polyline_covers_its_path_once() {
        let mut data = vec![0u8; 20 * 20 * 4];
        let mut c = Canvas {
            data: &mut data,
            width: 20,
            height: 20,
            translucent: false,
        };
        // a translucent line doubling back on itself is blended only once
        c.polyline(
            &[(2.0, 10.0), (18.0, 10.0), (2.0, 10.0)],
            4.0,
            Color(255, 0, 0, 128),
            (0, 0, 20, 20),
        );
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
        let mut c = Canvas {
            data: &mut data,
            width: 8,
            height: 4,
            translucent: false,
        };
        c.pixelate((0, 0, 8, 4), 4.0, (0.0, 0.0), (0, 0, 8, 4));
        assert_eq!(data[0], 50);
        assert_eq!(data[7 * 4], 100);
    }
}
