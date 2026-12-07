//! Capturing each monitor with `wlr-screencopy` and converting offered
//! pixel formats (including 10-bit HDR formats) into B,G,R,A.

use smithay_client_toolkit::{
    dispatch2::Dispatch2,
    reexports::{
        client::{
            Connection, Proxy, QueueHandle,
            protocol::{wl_output, wl_shm},
        },
        protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
            self, ZwlrScreencopyFrameV1,
        },
    },
    shm::slot::{Buffer, SlotPool},
};

use super::App;
use crate::image::{Image, Rect};

#[derive(Debug, Clone, Copy)]
pub(super) struct Offer {
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
}

/// Formats we can read, best first. 10-bit ones show up on HDR / deep-colour
/// outputs, where the compositor may not offer an 8-bit buffer at all.
const FORMATS: [wl_shm::Format; 8] = [
    wl_shm::Format::Xrgb8888,
    wl_shm::Format::Argb8888,
    wl_shm::Format::Xbgr8888,
    wl_shm::Format::Abgr8888,
    wl_shm::Format::Xrgb2101010,
    wl_shm::Format::Argb2101010,
    wl_shm::Format::Xbgr2101010,
    wl_shm::Format::Abgr2101010,
];

pub(super) struct Capture {
    pub(super) name: String,
    pub(super) logical: Rect,
    pub(super) transform: wl_output::Transform,
    pub(super) offers: Vec<Offer>,
    pub(super) buffer: Option<(Buffer, Offer)>,
    pub(super) y_invert: bool,
    pub(super) result: Option<Result<Image, String>>,
}

pub(super) fn swaps_dimensions(transform: wl_output::Transform) -> bool {
    matches!(
        transform,
        wl_output::Transform::_90
            | wl_output::Transform::_270
            | wl_output::Transform::Flipped90
            | wl_output::Transform::Flipped270
    )
}

/// Bytes per pixel is 4 for every format in `FORMATS`.
fn convert(src: &[u8], offer: Offer, y_invert: bool, transform: wl_output::Transform) -> Image {
    use wl_output::Transform;
    use wl_shm::Format::*;
    let (sw, sh) = (offer.width as usize, offer.height as usize);
    let (dw, dh) = if swaps_dimensions(transform) {
        (sh, sw)
    } else {
        (sw, sh)
    };
    let mut img = Image::new(dw as u32, dh as u32);
    for sy in 0..sh {
        let raw_y = if y_invert { sh - 1 - sy } else { sy };
        let s = &src[raw_y * offer.stride as usize..][..sw * 4];
        for (sx, sp) in s.as_chunks::<4>().0.iter().enumerate() {
            let (b, g, r) = match offer.format {
                Xrgb8888 | Argb8888 => (sp[0], sp[1], sp[2]),
                Xbgr8888 | Abgr8888 => (sp[2], sp[1], sp[0]),
                Xrgb2101010 | Argb2101010 | Xbgr2101010 | Abgr2101010 => {
                    let v = u32::from_le_bytes([sp[0], sp[1], sp[2], sp[3]]);
                    let (lo, mid, hi) = (
                        (v & 0x3ff) >> 2,
                        ((v >> 10) & 0x3ff) >> 2,
                        ((v >> 20) & 0x3ff) >> 2,
                    );
                    if matches!(offer.format, Xrgb2101010 | Argb2101010) {
                        (lo as u8, mid as u8, hi as u8)
                    } else {
                        (hi as u8, mid as u8, lo as u8)
                    }
                }
                _ => unreachable!("only formats from FORMATS are chosen"),
            };
            let (dx, dy) = match transform {
                Transform::_90 => (sh - 1 - sy, sx),
                Transform::_180 => (sw - 1 - sx, sh - 1 - sy),
                Transform::_270 => (sy, sw - 1 - sx),
                Transform::Flipped => (sw - 1 - sx, sy),
                Transform::Flipped90 => (sy, sx),
                Transform::Flipped180 => (sx, sh - 1 - sy),
                Transform::Flipped270 => (sh - 1 - sy, sw - 1 - sx),
                Transform::Normal | _ => (sx, sy),
            };
            let dst = (dy * dw + dx) * 4;
            img.data[dst..dst + 4].copy_from_slice(&[b, g, r, 255]);
        }
    }
    img
}

/// User data for a screencopy frame: which entry of `App::captures` it fills.
pub(super) struct FrameData(pub(super) usize);

impl FrameData {
    fn start_copy(&self, app: &mut App, frame: &ZwlrScreencopyFrameV1) {
        let cap = &mut app.captures[self.0];
        let Some(offer) = FORMATS
            .iter()
            .find_map(|f| cap.offers.iter().find(|o| o.format == *f).copied())
        else {
            cap.result = Some(Err(format!(
                "no readable pixel format among {:?}",
                cap.offers
            )));
            frame.destroy();
            return;
        };
        let len = offer.stride as usize * offer.height as usize;
        let pool = match &mut app.capture_pool {
            Some(p) => p,
            None => match SlotPool::new(len, &app.shm) {
                Ok(p) => app.capture_pool.insert(p),
                Err(e) => {
                    cap.result = Some(Err(e.to_string()));
                    frame.destroy();
                    return;
                }
            },
        };
        match pool.create_buffer(
            offer.width as i32,
            offer.height as i32,
            offer.stride as i32,
            offer.format,
        ) {
            Ok((buffer, _)) => {
                frame.copy(buffer.wl_buffer());
                cap.buffer = Some((buffer, offer));
            }
            Err(e) => {
                cap.result = Some(Err(e.to_string()));
                frame.destroy();
            }
        }
    }
}

impl Dispatch2<ZwlrScreencopyFrameV1, App> for FrameData {
    fn event(
        &self,
        app: &mut App,
        frame: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        match event {
            Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                if let Ok(format) = format.into_result() {
                    app.captures[self.0].offers.push(Offer {
                        format,
                        width,
                        height,
                        stride,
                    });
                }
                // before v3 there is exactly one offer and no buffer_done
                if frame.version() < 3 {
                    self.start_copy(app, frame);
                }
            }
            Event::BufferDone => self.start_copy(app, frame),
            Event::Flags { flags } => {
                if let Ok(flags) = flags.into_result() {
                    app.captures[self.0].y_invert =
                        flags.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
                }
            }
            Event::Ready { .. } => {
                let App {
                    captures,
                    capture_pool,
                    ..
                } = app;
                let cap = &mut captures[self.0];
                let result = match (cap.buffer.take(), capture_pool.as_mut()) {
                    (Some((buffer, offer)), Some(pool)) => match buffer.canvas(pool) {
                        Some(bytes) => Ok(convert(bytes, offer, cap.y_invert, cap.transform)),
                        None => Err("capture buffer is still in use".to_string()),
                    },
                    _ => Err("frame ready before a buffer was attached".to_string()),
                };
                cap.result = Some(result);
                frame.destroy();
            }
            Event::Failed => {
                app.captures[self.0].result =
                    Some(Err("the compositor refused the capture".to_string()));
                frame.destroy();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wl_output::Transform;

    fn test_buffer() -> (Vec<u8>, Offer) {
        // 3x2 buffer (with stride 16 to ensure stride padding works):
        // row 0: [1, 2, 3]
        // row 1: [4, 5, 6]
        let mut src = vec![0u8; 2 * 16];
        let pixels = [
            (0, 0, 1u8),
            (1, 0, 2),
            (2, 0, 3),
            (0, 1, 4),
            (1, 1, 5),
            (2, 1, 6),
        ];
        for (x, y, id) in pixels {
            let off = y * 16 + x * 4;
            src[off..off + 4].copy_from_slice(&[id, id + 10, id + 20, 0]);
        }
        let offer = Offer {
            format: wl_shm::Format::Xrgb8888,
            width: 3,
            height: 2,
            stride: 16,
        };
        (src, offer)
    }

    fn ids(img: &Image) -> Vec<Vec<u8>> {
        (0..img.height as usize)
            .map(|y| {
                (0..img.width as usize)
                    .map(|x| img.data[(y * img.width as usize + x) * 4])
                    .collect()
            })
            .collect()
    }

    #[test]
    fn convert_handles_all_transforms_and_y_invert() {
        let (src, offer) = test_buffer();

        let img = convert(&src, offer, false, Transform::Normal);
        assert_eq!((img.width, img.height), (3, 2));
        assert_eq!(ids(&img), vec![vec![1, 2, 3], vec![4, 5, 6]]);

        let img = convert(&src, offer, false, Transform::_90);
        assert_eq!((img.width, img.height), (2, 3));
        assert_eq!(ids(&img), vec![vec![4, 1], vec![5, 2], vec![6, 3]]);

        let img = convert(&src, offer, false, Transform::_180);
        assert_eq!((img.width, img.height), (3, 2));
        assert_eq!(ids(&img), vec![vec![6, 5, 4], vec![3, 2, 1]]);

        let img = convert(&src, offer, false, Transform::_270);
        assert_eq!((img.width, img.height), (2, 3));
        assert_eq!(ids(&img), vec![vec![3, 6], vec![2, 5], vec![1, 4]]);

        let img = convert(&src, offer, false, Transform::Flipped);
        assert_eq!((img.width, img.height), (3, 2));
        assert_eq!(ids(&img), vec![vec![3, 2, 1], vec![6, 5, 4]]);

        let img = convert(&src, offer, false, Transform::Flipped90);
        assert_eq!((img.width, img.height), (2, 3));
        assert_eq!(ids(&img), vec![vec![1, 4], vec![2, 5], vec![3, 6]]);

        let img = convert(&src, offer, false, Transform::Flipped180);
        assert_eq!((img.width, img.height), (3, 2));
        assert_eq!(ids(&img), vec![vec![4, 5, 6], vec![1, 2, 3]]);

        let img = convert(&src, offer, false, Transform::Flipped270);
        assert_eq!((img.width, img.height), (2, 3));
        assert_eq!(ids(&img), vec![vec![6, 3], vec![5, 2], vec![4, 1]]);

        // y_invert flips raw rows before applying transform
        let img = convert(&src, offer, true, Transform::Normal);
        assert_eq!(ids(&img), vec![vec![4, 5, 6], vec![1, 2, 3]]);

        let img = convert(&src, offer, true, Transform::_90);
        assert_eq!(ids(&img), vec![vec![1, 4], vec![2, 5], vec![3, 6]]);
    }
}
