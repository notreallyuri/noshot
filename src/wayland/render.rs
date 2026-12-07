//! Painting the frozen-screen selection overlay and toolbar icons onto a
//! per-monitor pixel buffer.

use crate::config::Style;
use crate::draw::{self, Tool};
use crate::image::Shot;
use crate::paint::{Box2, Canvas, Clip, Color, Font};
use crate::ui::{self, Action, Handle, Item, Layout, RectF};

/// Brightness left outside the selection, out of 256.
pub(super) fn brightness(style: &Style) -> u16 {
    ((1.0 - style.dim) * 256.0).round().clamp(0.0, 256.0) as u16
}

pub(super) fn union_clip(a: Option<Clip>, b: Option<Clip>) -> Option<Clip> {
    match (a, b) {
        (Some(a), Some(b)) => Some((
            a.0.min(b.0),
            a.1.min(b.1),
            a.2.max(b.2),
            a.3.max(b.3),
        )),
        (a, b) => a.or(b),
    }
}

/// Physical pixel rectangle on `shot` covering every pixel `paint_layout`
/// touches (selection, handles, panels, and drop shadows).
pub(super) fn paint_bounds(layout: &Layout, shot: &Shot, style: &Style) -> Option<Clip> {
    let sel = layout.sel?;
    let scale = shot.scale();
    let (ox, oy) = (shot.logical.x as f64, shot.logical.y as f64);
    let (w, h) = (shot.image.width as usize, shot.image.height as usize);
    let to_clip = |fx0: f64, fy0: f64, fx1: f64, fy1: f64| -> Option<Clip> {
        let px0 = (((fx0 - ox) * scale).floor() as i64).clamp(0, w as i64) as usize;
        let py0 = (((fy0 - oy) * scale).floor() as i64).clamp(0, h as i64) as usize;
        let px1 = (((fx1 - ox) * scale).ceil() as i64).clamp(0, w as i64) as usize;
        let py1 = (((fy1 - oy) * scale).ceil() as i64).clamp(0, h as i64) as usize;
        (px0 < px1 && py0 < py1).then_some((px0, py0, px1, py1))
    };

    let sel_pad = if layout.handles && style.handles {
        (ui::HANDLE_R + 7.0).ceil()
    } else {
        2.0
    };
    let mut bounds = to_clip(
        sel.x as f64 - sel_pad,
        sel.y as f64 - sel_pad,
        sel.right() as f64 + sel_pad,
        sel.bottom() as f64 + sel_pad,
    );

    let (sx, st, sb) = if style.shadow {
        (18.0, 14.0, 24.0)
    } else {
        (2.0, 2.0, 2.0)
    };
    let mut add_panel = |r: &RectF| {
        let c = to_clip(r.x - sx, r.y - st, r.x + r.w + sx, r.y + r.h + sb);
        bounds = union_clip(bounds, c);
    };
    if let Some((r, _)) = &layout.label {
        add_panel(r);
    }
    if let Some((r, _)) = &layout.bar {
        add_panel(r);
    }
    if let Some(tb) = &layout.tools {
        add_panel(&tb.rect);
        if let Some((r, _)) = &tb.tip {
            add_panel(r);
        }
        if let Some((r, _)) = &tb.size_pill {
            add_panel(r);
        }
    }
    bounds
}

/// Restore `clip` in `dst` from the pre-dimmed frame `dimmed` before repainting.
pub(super) fn restore_rect(dst: &mut [u8], dimmed: &[u8], stride: usize, clip: Clip) {
    let (x0, x1) = (clip.0 * 4, clip.2 * 4);
    if x0 >= x1 {
        return;
    }
    for y in clip.1..clip.3 {
        let row = y * stride;
        dst[row + x0..row + x1].copy_from_slice(&dimmed[row + x0..row + x1]);
    }
}

/// Paint the editor's layout onto one monitor's (already dimmed) frame.
pub(super) fn paint_layout(
    canvas: &mut Canvas,
    shot: &Shot,
    layout: &Layout,
    font: Option<&Font>,
    style: &Style,
) {
    let scale = shot.scale();
    let (ox, oy) = (shot.logical.x as f64, shot.logical.y as f64);
    let to_box = |r: RectF| Box2 {
        x: ((r.x - ox) * scale) as f32,
        y: ((r.y - oy) * scale) as f32,
        w: (r.w * scale) as f32,
        h: (r.h * scale) as f32,
    };
    let s = scale as f32;

    let Some(sel) = layout.sel else { return };

    if let Some(part) = sel.intersect(&shot.logical) {
        let (w, h) = (canvas.width, canvas.height);
        let stride = w * 4;
        let to_px = |v: i32, origin: i32, max: usize| {
            (((v - origin) as f64 * scale).round() as i64).clamp(0, max as i64) as usize
        };
        let x0 = to_px(part.x, shot.logical.x, w);
        let x1 = to_px(part.right(), shot.logical.x, w);
        let y0 = to_px(part.y, shot.logical.y, h);
        let y1 = to_px(part.bottom(), shot.logical.y, h);

        // the selection at full brightness
        for y in y0..y1 {
            let (a, b) = (y * stride + x0 * 4, y * stride + x1 * 4);
            canvas.data[a..b].copy_from_slice(&shot.image.data[a..b]);
            for px in canvas.data[a..b].as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
        }

        // drawings, clipped to the selection (what is outside it is cropped
        // anyway), under the border so pixelate can't smear it
        draw::render(
            canvas,
            layout.strokes.iter(),
            layout.live.as_ref(),
            (ox, oy),
            scale,
            part,
            font,
            &style.palette,
        );

        // a border just inside each edge of the selection that lies on this
        // monitor, with a dark hairline inside it so it shows on white too
        let t = ((1.5 * scale).round() as usize).max(1);
        let hair = ((scale).round() as usize).max(1);
        let sides = [
            sel.x == part.x,
            sel.y == part.y,
            sel.right() == part.right(),
            sel.bottom() == part.bottom(),
        ];
        let ring = |canvas: &mut Canvas, inset: usize, t: usize, c: Color| {
            let [l, tp, r, b] = sides;
            let (bx0, bx1) = (
                x0 + if l { inset } else { 0 },
                x1.saturating_sub(if r { inset } else { 0 }),
            );
            let (by0, by1) = (
                y0 + if tp { inset } else { 0 },
                y1.saturating_sub(if b { inset } else { 0 }),
            );
            if bx0 >= bx1 || by0 >= by1 {
                return;
            }
            if tp {
                canvas.fill((bx0, by0, bx1, (by0 + t).min(by1)), c);
            }
            if b {
                canvas.fill(
                    (
                        bx0,
                        by1.saturating_sub(t).max(by0 + if tp { t } else { 0 }),
                        bx1,
                        by1,
                    ),
                    c,
                );
            }
            let (ya, yb) = (
                by0 + if tp { t } else { 0 },
                by1.saturating_sub(if b { t } else { 0 }),
            );
            if ya < yb {
                if l {
                    canvas.fill((bx0, ya, (bx0 + t).min(bx1), yb), c);
                }
                if r {
                    canvas.fill(
                        (
                            bx1.saturating_sub(t).max(bx0 + if l { t } else { 0 }),
                            ya,
                            bx1,
                            yb,
                        ),
                        c,
                    );
                }
            }
        };
        ring(canvas, 0, t, style.selection_border);
        ring(canvas, t, hair, Color(0, 0, 0, 70));
    }

    if layout.handles && style.handles {
        let r = ui::HANDLE_R as f32 * s;
        for handle in Handle::ALL {
            let (hx, hy) = handle.point(sel);
            let (cx, cy) = (((hx - ox) * scale) as f32, ((hy - oy) * scale) as f32);
            if style.shadow {
                canvas.circle(cx, cy + s, r + 3.0 * s, Color(0, 0, 0, 40));
            }
            canvas.circle(cx, cy, r + 1.2 * s, Color(0, 0, 0, 110));
            canvas.circle(cx, cy, r, style.selection_border.opaque());
        }
    }

    let big = style.panel_radius * s;
    let small = style.radius * s;
    let tip_radius = big * 0.75;

    let panel = |canvas: &mut Canvas, b: Box2, radius: f32| {
        if style.shadow {
            canvas.shadow(b, radius, 16.0 * s, 5.0 * s, Color(0, 0, 0, 80));
            canvas.shadow(b, radius, 3.5 * s, 1.0 * s, Color(0, 0, 0, 70));
        }
        canvas.rounded_rect(b, radius, style.panel);
        canvas.rounded_outline(b, radius, s, style.panel_border);
    };

    let text_px = font.map_or(style.font_size, |f| f.size) * s;
    let centred_text = |canvas: &mut Canvas, b: Box2, text: &str, c: Color| {
        if let Some(font) = font {
            let tw = font.measure(text, text_px);
            let baseline = b.y + (b.h + font.cap_height(text_px)) / 2.0;
            canvas.text(
                font,
                text,
                b.x + (b.w - tw) / 2.0,
                baseline.round(),
                text_px,
                c,
            );
        }
    };
    let pressed = style.hover.fade(2.2);

    if let Some((rect, text)) = &layout.label {
        let b = to_box(*rect);
        panel(canvas, b, big);
        centred_text(canvas, b, text, style.text);
    }

    if let Some(tb) = &layout.tools {
        panel(canvas, to_box(tb.rect), big);
        for (i, (rect, item)) in tb.items.iter().enumerate() {
            let b = to_box(*rect);
            let active = match item {
                Item::Tool(t) => tb.tool == Some(*t),
                _ => false,
            };
            if tb.pressed == Some(i) {
                canvas.rounded_rect(
                    b,
                    small,
                    if active {
                        style.accent.mix(Color::BLACK, 0.2)
                    } else {
                        pressed
                    },
                );
            } else if active {
                let c = if tb.hover == Some(i) {
                    style.accent.mix(Color::WHITE, 0.12)
                } else {
                    style.accent
                };
                canvas.rounded_rect(b, small, c);
            } else if tb.hover == Some(i) {
                canvas.rounded_rect(b, small, style.hover);
            }
            let enabled = match item {
                Item::Undo => tb.can_undo,
                Item::Redo => tb.can_redo,
                _ => true,
            };
            paint_icon(canvas, *item, b, s, tb.color, enabled, active, style);
        }
        if let Some((rect, text)) = &tb.tip {
            let b = to_box(*rect);
            panel(canvas, b, tip_radius);
            centred_text(canvas, b, text, style.text);
        }
        if let Some((rect, text)) = &tb.size_pill {
            let b = to_box(*rect);
            panel(canvas, b, big);
            centred_text(canvas, b, text, style.text);
        }
    }

    if let Some((bar, buttons)) = &layout.bar {
        panel(canvas, to_box(*bar), big);
        let recording = layout.mode == ui::Mode::Record;
        for (i, (rect, (label, action))) in buttons.iter().zip(ui::buttons(layout.mode)).enumerate()
        {
            let b = to_box(*rect);
            // Copy in the screenshot editor, Record (in the record colour) when picking a region
            let primary = if recording {
                i == 0
            } else {
                *action == Some(Action::Copy)
            };
            let (down, over) = (layout.pressed == Some(i), layout.hover == Some(i));
            if primary {
                let fill = if recording {
                    style.record
                } else {
                    style.accent
                };
                let c = if down {
                    fill.mix(Color::BLACK, 0.2)
                } else if over {
                    fill.mix(Color::WHITE, 0.12)
                } else {
                    fill
                };
                canvas.rounded_rect(b, small, c);
            } else if down {
                canvas.rounded_rect(b, small, pressed);
            } else if over {
                canvas.rounded_rect(b, small, style.hover);
            }
            let ink = if primary {
                style.on_accent
            } else if action.is_some() || over || down {
                style.text
            } else {
                style.text_dim
            };
            centred_text(canvas, b, label, ink);
        }
    }
}

/// A toolbar button's picture, drawn into its box `b` (physical px; `s` is
/// the scale). `color` is the selected palette entry.
#[allow(clippy::too_many_arguments)]
fn paint_icon(
    canvas: &mut Canvas,
    item: Item,
    b: Box2,
    s: f32,
    color: usize,
    enabled: bool,
    active: bool,
    style: &Style,
) {
    let all = (0, 0, canvas.width, canvas.height);
    let (cx, cy) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
    // icon coordinates: logical px from the centre
    let at = |x: f32, y: f32| (cx + x * s, cy + y * s);
    let ink = if enabled && active {
        style.on_accent
    } else if enabled {
        style.text
    } else {
        style.text_dim.fade(0.55)
    };
    let line = 1.8 * s;
    match item {
        Item::Tool(Tool::Pen) => {
            let wave: Vec<_> = (0..=16)
                .map(|i| {
                    let t = i as f32 / 16.0;
                    at(-7.0 + 14.0 * t, -3.5 * (t * std::f32::consts::TAU).sin())
                })
                .collect();
            canvas.polyline(&wave, line, ink, all);
        }
        Item::Tool(Tool::Arrow) => {
            canvas.polyline(&[at(-6.0, 6.0), at(3.0, -3.0)], line, ink, all);
            canvas.triangle([at(7.0, -7.0), at(-0.5, -4.5), at(4.5, 0.5)], ink, all);
        }
        Item::Tool(Tool::Rect) => {
            let ring = [
                at(-7.0, -5.0),
                at(7.0, -5.0),
                at(7.0, 5.0),
                at(-7.0, 5.0),
                at(-7.0, -5.0),
            ];
            canvas.polyline(&ring, line, ink, all);
        }
        Item::Tool(Tool::Ellipse) => {
            let ring: Vec<_> = (0..=28)
                .map(|i| {
                    let t = std::f32::consts::TAU * i as f32 / 28.0;
                    at(7.5 * t.cos(), 5.5 * t.sin())
                })
                .collect();
            canvas.polyline(&ring, line, ink, all);
        }
        Item::Tool(Tool::Triangle) => {
            let ring = [at(0.0, -6.5), at(7.5, 5.5), at(-7.5, 5.5), at(0.0, -6.5)];
            canvas.polyline(&ring, line, ink, all);
        }
        Item::Tool(Tool::Text) => {
            canvas.polyline(&[at(-6.0, -6.0), at(6.0, -6.0)], line * 1.2, ink, all);
            canvas.polyline(&[at(0.0, -6.0), at(0.0, 6.5)], line * 1.2, ink, all);
        }
        Item::Tool(Tool::Step) => {
            let ring: Vec<_> = (0..=24)
                .map(|i| {
                    let t = std::f32::consts::TAU * i as f32 / 24.0;
                    at(6.5 * t.cos(), 6.5 * t.sin())
                })
                .collect();
            canvas.polyline(&ring, line, ink, all);
            canvas.polyline(
                &[at(-1.8, -1.8), at(0.2, -3.5), at(0.2, 3.5)],
                line * 0.85,
                ink,
                all,
            );
            canvas.polyline(&[at(-1.8, 3.5), at(2.2, 3.5)], line * 0.85, ink, all);
        }
        Item::Tool(Tool::Marker) => {
            let c = style.palette[1]; // yellow by default, like a highlighter
            canvas.polyline(
                &[at(-6.0, 3.0), at(6.0, -3.0)],
                6.0 * s,
                Color(c.0, c.1, c.2, if enabled { 150 } else { 60 }),
                all,
            );
        }
        Item::Tool(Tool::Pixelate) => {
            for (row, y) in [-6.0, -2.0, 2.0].into_iter().enumerate() {
                for (col, x) in [-6.0, -2.0, 2.0].into_iter().enumerate() {
                    let a = if (row + col) % 2 == 0 { 230 } else { 90 };
                    let (px, py) = at(x, y);
                    canvas.rounded_rect(
                        Box2 {
                            x: px,
                            y: py,
                            w: 4.0 * s,
                            h: 4.0 * s,
                        },
                        0.0,
                        style.text.fade(a as f32 / 255.0),
                    );
                }
            }
        }
        Item::Color(i) => {
            if i == color {
                canvas.circle(cx, cy, 8.5 * s, style.text);
                canvas.circle(cx, cy, 7.2 * s, style.panel.opaque());
            }
            canvas.circle(cx, cy, 5.5 * s, style.palette[i]);
        }
        Item::Undo | Item::Redo => {
            // three quarters of a circle with a head at its open end
            let dir = if item == Item::Undo { 1.0 } else { -1.0 };
            let arc: Vec<_> = (0..=14)
                .map(|i| {
                    let a = std::f32::consts::PI * (1.25 - 1.25 * i as f32 / 14.0);
                    at(dir * 5.5 * a.cos(), 1.5 - 5.5 * a.sin())
                })
                .collect();
            canvas.polyline(&arc, line, ink, all);
            let (hx, hy) = arc[0];
            let tip = |x: f32, y: f32| (hx + dir * x * s, hy + y * s);
            canvas.triangle([tip(-3.5, -1.5), tip(1.5, -3.5), tip(1.0, 2.0)], ink, all);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{Image, Rect};
    use crate::ui::{Editor, Key, Mods, Monitor};

    #[test]
    fn partial_redraw_matches_full_repaint() {
        let (w, h) = (320u32, 240u32);
        let mut img = Image::new(w, h);
        for y in 0..h as usize {
            for x in 0..w as usize {
                let off = (y * w as usize + x) * 4;
                img.data[off..off + 4].copy_from_slice(&[
                    ((x * 7 + y) % 251) as u8,
                    ((y * 11 + x) % 251) as u8,
                    ((x ^ y) % 251) as u8,
                    255,
                ]);
            }
        }
        let shot = Shot {
            name: "test".into(),
            logical: Rect::new(0, 0, w as i32, h as i32),
            image: img,
        };
        let style = Style {
            handles: true,
            shadow: true,
            ..Style::default()
        };
        let font = Font::load(&style.font, style.font_size);
        let keep = brightness(&style);
        let mut dimmed = shot.image.data.clone();
        for px in dimmed.as_chunks_mut::<4>().0 {
            for c in &mut px[..3] {
                *c = ((*c as u16 * keep) >> 8) as u8;
            }
            px[3] = 255;
        }
        let stride = shot.image.stride();

        let mut editor = Editor::new(
            vec![Monitor {
                rect: shot.logical,
                scale: 1.0,
            }],
            vec![Rect::new(20, 20, 120, 90)],
            false,
        );

        let mut frames = Vec::new();
        // 1. nothing selected
        frames.push(editor.layout(font.as_ref()));
        // 2. hover window
        editor.motion((50.0, 50.0));
        frames.push(editor.layout(font.as_ref()));
        // 3. select region + draw step + text + size pill + toolbar tooltip
        editor.press((30.0, 40.0), 0, font.as_ref());
        editor.motion((220.0, 180.0));
        editor.release((220.0, 180.0), font.as_ref());
        editor.key(Key::Tool(Tool::Step), Mods::default());
        editor.key(Key::SizeUp, Mods::default());
        editor.press((80.0, 90.0), 10, font.as_ref());
        editor.release((80.0, 90.0), font.as_ref());
        editor.key(Key::Tool(Tool::Text), Mods::default());
        editor.press((100.0, 120.0), 20, font.as_ref());
        editor.release((100.0, 120.0), font.as_ref());
        for c in "Hi!".chars() {
            editor.key(Key::Char(c), Mods::default());
        }
        let tip_item = editor.layout(font.as_ref()).tools.unwrap().items[0].0;
        editor.motion((tip_item.x + 2.0, tip_item.y + 2.0));
        frames.push(editor.layout(font.as_ref()));
        // 4. move selection away from previous bounds
        editor.key(Key::Escape, Mods::default());
        editor.key(Key::Escape, Mods::default());
        editor.key(
            Key::Right,
            Mods {
                shift: false,
                ctrl: true,
            },
        );
        frames.push(editor.layout(font.as_ref()));
        // 5. clear selection (start a new drag that covers 0 px)
        editor.press((5.0, 5.0), 30, font.as_ref());
        frames.push(editor.layout(font.as_ref()));

        // simulate double-buffering (2 buffers alternating frames, just like Wayland)
        let mut bufs = [dimmed.clone(), dimmed.clone()];
        let mut prev_bounds = [None, None];
        for (step, layout) in frames.iter().enumerate() {
            let slot = step % 2;
            if let Some(prev) = prev_bounds[slot] {
                restore_rect(&mut bufs[slot], &dimmed, stride, prev);
            }
            let now_bounds = paint_bounds(layout, &shot, &style);
            paint_layout(
                &mut Canvas {
                    data: &mut bufs[slot],
                    width: w as usize,
                    height: h as usize,
                    translucent: false,
                },
                &shot,
                layout,
                font.as_ref(),
                &style,
            );
            prev_bounds[slot] = now_bounds;

            let mut full = dimmed.clone();
            paint_layout(
                &mut Canvas {
                    data: &mut full,
                    width: w as usize,
                    height: h as usize,
                    translucent: false,
                },
                &shot,
                layout,
                font.as_ref(),
                &style,
            );
            assert_eq!(bufs[slot], full, "frame {step} diverged from full repaint");
        }
    }
}
