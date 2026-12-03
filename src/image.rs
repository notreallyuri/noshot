//! Pixel buffers, rectangles in compositor space, and stitching captures
//! from several monitors into one picture.

use anyhow::{Context, Result};

/// A rectangle in global compositor (logical) coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// The rectangle spanned by two corner points, in either order.
    pub fn from_corners(a: (f64, f64), b: (f64, f64)) -> Self {
        let x0 = a.0.min(b.0).floor() as i32;
        let y0 = a.1.min(b.1).floor() as i32;
        let x1 = a.0.max(b.0).ceil() as i32;
        let y1 = a.1.max(b.1).ceil() as i32;
        Self::new(x0, y0, x1 - x0, y1 - y0)
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x as f64
            && y >= self.y as f64
            && x < self.right() as f64
            && y < self.bottom() as f64
    }

    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = Rect::new(
            x,
            y,
            self.right().min(other.right()) - x,
            self.bottom().min(other.bottom()) - y,
        );
        (!r.is_empty()).then_some(r)
    }

    pub fn union(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }
}

/// 8-bit pixels in B, G, R, A byte order — what wl_shm calls ARGB8888 on a
/// little-endian machine, so frames can be shown on screen without converting.
#[derive(Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Image {
    /// A fully transparent image.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            data: vec![0; width as usize * height as usize * 4],
        }
    }

    pub fn stride(&self) -> usize {
        self.width as usize * 4
    }

    pub fn to_png(&self) -> Result<Vec<u8>> {
        let mut rgba = self.data.clone();
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        // screenshots are mostly flat UI: fast compression is nearly as small
        // and many times quicker than the default on a 1440p frame
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().context("writing PNG header")?;
        writer.write_image_data(&rgba).context("encoding PNG")?;
        writer.finish().context("finishing PNG")?;
        Ok(out)
    }
}

/// One monitor's frozen frame and where that monitor sits in the layout.
pub struct Shot {
    pub name: String,
    pub logical: Rect,
    pub image: Image,
}

impl Shot {
    /// Physical pixels per logical pixel on this monitor.
    pub fn scale(&self) -> f64 {
        self.image.width as f64 / self.logical.w.max(1) as f64
    }
}

/// Cut `area` out of the monitors it touches. The result uses the highest
/// pixel density among those monitors; parts of `area` that fall between
/// monitors stay transparent.
pub fn compose(shots: &[Shot], area: Rect) -> Option<Image> {
    let touched: Vec<&Shot> = shots
        .iter()
        .filter(|s| s.logical.intersect(&area).is_some())
        .collect();
    let scale = touched.iter().map(|s| s.scale()).fold(0.0_f64, f64::max);
    if scale <= 0.0 {
        return None;
    }

    let out_w = (area.w as f64 * scale).round().max(1.0) as u32;
    let out_h = (area.h as f64 * scale).round().max(1.0) as u32;
    let mut out = Image::new(out_w, out_h);

    for shot in touched {
        let part = shot.logical.intersect(&area).expect("filtered above");
        let src_scale = shot.scale();

        // destination box for this monitor's part, in output pixels
        let dx0 = ((part.x - area.x) as f64 * scale).round() as i64;
        let dy0 = ((part.y - area.y) as f64 * scale).round() as i64;
        let dx1 = (((part.right() - area.x) as f64 * scale).round() as i64).min(out_w as i64);
        let dy1 = (((part.bottom() - area.y) as f64 * scale).round() as i64).min(out_h as i64);

        let src = &shot.image;
        let src_stride = src.stride();
        let out_stride = out.stride();

        if (src_scale - scale).abs() < 1e-9 {
            // same density: straight row copies
            let sx0 = ((part.x - shot.logical.x) as f64 * scale).round() as i64;
            let sy0 = ((part.y - shot.logical.y) as f64 * scale).round() as i64;
            let w = (dx1 - dx0).min(src.width as i64 - sx0).max(0) as usize;
            for row in 0..(dy1 - dy0) {
                let sy = sy0 + row;
                if sy < 0 || sy >= src.height as i64 {
                    continue;
                }
                let s = sy as usize * src_stride + sx0 as usize * 4;
                let d = (dy0 + row) as usize * out_stride + dx0 as usize * 4;
                out.data[d..d + w * 4].copy_from_slice(&src.data[s..s + w * 4]);
            }
        } else {
            // mixed densities: nearest-neighbour from the coarser monitor
            for dy in dy0..dy1 {
                let gy = area.y as f64 + (dy as f64 + 0.5) / scale;
                let sy = (((gy - shot.logical.y as f64) * src_scale) as i64)
                    .clamp(0, src.height as i64 - 1);
                for dx in dx0..dx1 {
                    let gx = area.x as f64 + (dx as f64 + 0.5) / scale;
                    let sx = (((gx - shot.logical.x as f64) * src_scale) as i64)
                        .clamp(0, src.width as i64 - 1);
                    let s = sy as usize * src_stride + sx as usize * 4;
                    let d = dy as usize * out_stride + dx as usize * 4;
                    out.data[d..d + 4].copy_from_slice(&src.data[s..s + 4]);
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, v: u8) -> Image {
        let mut img = Image::new(w, h);
        for px in img.data.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[v, v, v, 255]);
        }
        img
    }

    #[test]
    fn crops_across_two_monitors() {
        let shots = vec![
            Shot {
                name: "A".into(),
                logical: Rect::new(0, 0, 10, 10),
                image: solid(10, 10, 1),
            },
            Shot {
                name: "B".into(),
                logical: Rect::new(10, 0, 10, 5),
                image: solid(10, 5, 2),
            },
        ];
        let img = compose(&shots, Rect::new(8, 3, 4, 4)).unwrap();
        assert_eq!((img.width, img.height), (4, 4));
        let px = |x: usize, y: usize| img.data[(y * 4 + x) * 4];
        assert_eq!(px(0, 0), 1); // left monitor
        assert_eq!(px(3, 0), 2); // right monitor
        assert_eq!(px(3, 3), 0); // below monitor B: transparent gap
        assert_eq!(img.data[(3 * 4 + 3) * 4 + 3], 0);
    }

    #[test]
    fn upscales_low_density_monitor() {
        let shots = vec![
            Shot {
                name: "hi".into(),
                logical: Rect::new(0, 0, 5, 5),
                image: solid(10, 10, 1),
            },
            Shot {
                name: "lo".into(),
                logical: Rect::new(5, 0, 5, 5),
                image: solid(5, 5, 2),
            },
        ];
        let img = compose(&shots, Rect::new(0, 0, 10, 5)).unwrap();
        assert_eq!((img.width, img.height), (20, 10));
        assert_eq!(img.data[(19) * 4], 2);
    }

    #[test]
    fn rect_from_corners_any_order() {
        assert_eq!(
            Rect::from_corners((5.5, 9.0), (1.2, 2.0)),
            Rect::new(1, 2, 5, 7)
        );
    }
}
