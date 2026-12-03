//! The live strip on screen: its entry point and its painting. The surface
//! machinery is shared with the Hub (`menu_wl.rs`), the logic is `strip.rs`.

use anyhow::Result;

use super::audio::Which;
use super::menu_wl::{self, Ink, Panel};
use super::strip::{self, Action, Input, Outcome, Strip, Target};
use crate::config::Style;
use crate::icons::{self, Icon};
use crate::paint::{Box2, Canvas, Color, Font};
use crate::ui::RectF;

/// How the strip ended: what to do with the recording, and the auto-stop
/// limit (recorded seconds) it was left at.
pub struct Done {
    pub outcome: Outcome,
    pub stop_after: Option<f64>,
}

/// Show the strip on the focused monitor and wait for the answer. `after`
/// runs right after each input event with the actions it asked for (mutes),
/// while the strip is still open; it may call `Strip::force` to correct what
/// is shown. Closing the surface any other way counts as Esc.
pub fn run(
    style: &Style,
    input: Input,
    after: &mut dyn FnMut(&mut Strip, Vec<Action>),
) -> Result<Done> {
    let (font, base_px) = menu_wl::load_font(style);
    let strip = Strip::new(input, base_px, &menu_wl::measurer(&font));
    match menu_wl::show(Panel::Strip(Box::new(strip)), style, font, after)? {
        menu_wl::Finished::Strip(outcome, stop_after) => Ok(Done {
            outcome: outcome.unwrap_or(Outcome::Restore),
            stop_after,
        }),
        menu_wl::Finished::Hub(_) => unreachable!("a strip was shown"),
    }
}

/// Paint the strip onto a transparent, premultiplied canvas; `s` is the
/// scale (physical px per logical px). Same look as the Hub.
pub(super) fn paint(
    canvas: &mut Canvas,
    strip: &Strip,
    font: Option<&Font>,
    style: &Style,
    s: f32,
) {
    let l = strip.layout();
    let ink = Ink { font, style, s };
    let bx = |r: &RectF| ink.bx(r);
    let grow = |b: Box2, by: f32| Box2 {
        x: b.x - by,
        y: b.y - by,
        w: b.w + 2.0 * by,
        h: b.h + 2.0 * by,
    };
    let mid = |b: Box2| (b.x + b.w / 2.0, b.y + b.h / 2.0);
    let big = style.panel_radius * s;
    let item = style.radius * s;
    let base_px = font.map_or(style.font_size, |f| f.size) as f64;
    let over = |t: Target| strip.hover == Some(t);
    let down = |t: Target| strip.pressed == Some(t);
    let lighter = style.accent.mix(Color::WHITE, 0.3);

    // the panel
    let panel = bx(&l.panel);
    if style.shadow {
        canvas.shadow(panel, big, 16.0 * s, 5.0 * s, Color(0, 0, 0, 80));
        canvas.shadow(panel, big, 3.5 * s, 1.0 * s, Color(0, 0, 0, 70));
    }
    canvas.rounded_rect(panel, big, style.panel);
    canvas.rounded_outline(panel, big, s, style.panel_border);

    // the red dot, the recorded time (semibold: drawn twice, a hair apart) and what the strip does
    let d = bx(&l.dot);
    let (dx, dy) = mid(d);
    canvas.circle(dx, dy, d.w / 2.0, style.record);
    let t = bx(&l.time);
    let clock = strip::clock_text(strip.recorded());
    ink.text_at(canvas, t, &clock, strip::TIME_PX, t.x, style.text);
    ink.text_at(
        canvas,
        t,
        &clock,
        strip::TIME_PX,
        t.x + 0.45 * s,
        style.text,
    );
    let sub = bx(&l.sub);
    ink.text_at(
        canvas,
        sub,
        strip::SUB,
        strip::SUB_PX,
        sub.x,
        style.text.fade(0.5),
    );
    for div in &l.dividers {
        canvas.rounded_rect(bx(div), 0.0, Color(255, 255, 255, 30));
    }

    // Resume: the accent button
    let b = bx(&l.resume.rect);
    let fill = if down(Target::Resume) {
        style.accent.mix(Color::BLACK, 0.18)
    } else if over(Target::Resume) {
        style.accent.mix(Color::WHITE, 0.14)
    } else {
        style.accent
    };
    canvas.rounded_rect(b, item, fill);
    let (ix, iy) = mid(bx(&l.resume.icon));
    icons::paint(
        canvas,
        Icon::Play,
        ix,
        iy,
        strip::PLAY as f32 * s,
        style.on_accent,
    );
    let tb = bx(&l.resume.text);
    ink.text_at(canvas, tb, "Resume", base_px, tb.x, style.on_accent);

    // the toggles; crossed icons when off, dead (dim) without live routing
    for (target, which, rect) in [
        (Target::Mic, Which::Mic, l.mic),
        (Target::Desktop, Which::Desktop, l.desktop),
    ] {
        let b = bx(&rect);
        let on = strip.is_on(which);
        let icon = match (which, on) {
            (Which::Mic, true) => Icon::Mic,
            (Which::Mic, false) => Icon::MicOff,
            (Which::Desktop, true) => Icon::Speaker,
            (Which::Desktop, false) => Icon::SpeakerOff,
        };
        let colour = if !strip.live() {
            style.text.fade(if on { 0.35 } else { 0.22 })
        } else if on {
            let a = if down(target) {
                0.34
            } else if over(target) {
                0.3
            } else {
                0.22
            };
            canvas.rounded_rect(b, item, style.accent.fade(a));
            canvas.rounded_outline(b, item, s, style.accent.fade(0.55));
            lighter
        } else {
            if down(target) {
                canvas.rounded_rect(b, item, style.hover.fade(1.6));
            } else if over(target) {
                canvas.rounded_rect(b, item, style.hover);
            }
            style.text.fade(if over(target) || down(target) {
                0.85
            } else {
                0.6
            })
        };
        let (cx, cy) = mid(b);
        icons::paint(canvas, icon, cx, cy, strip::TOGGLE_ICON as f32 * s, colour);
    }

    // the auto-stop chip
    let chip = &l.chip;
    let b = bx(&chip.rect);
    let lit = over(Target::Chip) || strip.open;
    canvas.rounded_rect(
        b,
        item,
        Color(
            255,
            255,
            255,
            if down(Target::Chip) {
                46
            } else if lit {
                36
            } else {
                18
            },
        ),
    );
    let (cx, cy) = mid(bx(&chip.icon));
    icons::paint(
        canvas,
        Icon::Timer,
        cx,
        cy,
        super::menu::CHIP_ICON as f32 * s,
        style.text.fade(0.6),
    );
    let tb = bx(&chip.text);
    ink.text_at(canvas, tb, &strip.chip_label(), base_px, tb.x, style.text);
    let (vx, vy) = mid(bx(&chip.chevron));
    icons::paint(
        canvas,
        Icon::ChevronDown,
        vx,
        vy,
        super::menu::CHIP_CHEVRON as f32 * s,
        style.text.fade(0.5),
    );

    // Stop & save: red-tinted, with a small red square
    let b = bx(&l.stop.rect);
    let a = if down(Target::Stop) {
        0.3
    } else if over(Target::Stop) {
        0.24
    } else {
        0.14
    };
    canvas.rounded_rect(b, item, style.record.fade(a));
    canvas.rounded_outline(b, item, s, style.record.fade(0.55));
    let sq = bx(&l.stop.icon);
    canvas.rounded_rect(sq, item / 3.0, style.record);
    let tb = bx(&l.stop.text);
    ink.text_at(canvas, tb, "Stop & save", base_px, tb.x, style.text);

    // close
    let b = bx(&l.close);
    if over(Target::Close) || down(Target::Close) {
        canvas.rounded_rect(b, item, style.hover);
    }
    let (cx, cy) = mid(b);
    icons::paint(canvas, Icon::X, cx, cy, 14.0 * s, style.text.fade(0.6));

    // the name and key of the hovered / focused control, in a pill below
    if let Some(tip) = strip.tip() {
        let pill = bx(&tip.pill);
        let r = (pill.h / 2.0).min(big);
        if style.shadow {
            canvas.shadow(pill, r, 10.0 * s, 3.0 * s, Color(0, 0, 0, 70));
        }
        canvas.rounded_rect(pill, r, style.panel);
        canvas.rounded_outline(pill, r, s, style.panel_border);
        let n = bx(&tip.name_rect);
        ink.text_at(
            canvas,
            n,
            tip.name,
            super::menu::HINT_PX,
            n.x,
            style.text.fade(0.85),
        );
        ink.keycap(canvas, &tip.keycap, tip.key);
    }

    // the keyboard focus ring, just outside the control
    if let Some(target) = strip.focus {
        let (rect, radius) = match target {
            Target::Resume => (Some(l.resume.rect), item),
            Target::Mic => (Some(l.mic), item),
            Target::Desktop => (Some(l.desktop), item),
            Target::Chip => (Some(l.chip.rect), item),
            Target::Stop => (Some(l.stop.rect), item),
            Target::Close => (Some(l.close), item),
            Target::Option(_) => (None, 0.0),
        };
        if let Some(r) = rect {
            let b = bx(&r);
            // follows the control's (clamped) corner radius; square stays square
            let ring = radius.min(b.w / 2.0).min(b.h / 2.0);
            let ring = if ring > 0.0 { ring + 3.0 * s } else { 0.0 };
            canvas.rounded_outline(grow(b, 3.0 * s), ring, 2.0 * s, style.accent);
        }
    }

    // the open auto-stop list: actions, so no check mark
    if let Some(list) = strip.list() {
        let b = bx(&list.panel);
        let r = big * 0.8;
        if style.shadow {
            canvas.shadow(b, r, 12.0 * s, 4.0 * s, Color(0, 0, 0, 90));
        }
        canvas.rounded_rect(b, r, style.panel.mix(Color::BLACK, 0.15).opaque());
        canvas.rounded_outline(b, r, s, style.panel_border);
        for (i, (rect, text)) in list.rows.iter().zip(strip.option_labels()).enumerate() {
            let rb = bx(rect);
            if strip.list_sel == i {
                canvas.rounded_rect(rb, item, style.hover);
            }
            ink.text_at(canvas, rb, text, base_px, rb.x + 10.0 * s, style.text);
        }
    }
}

#[cfg(test)]
mod preview {
    use super::*;
    use crate::image::Image;
    use crate::record::menu::Key;

    /// Render the strip to PNGs so it can be looked at without opening it:
    /// cargo test strip_preview -- --ignored
    /// writes strip-{default,hover,list,focus,off,paused-off}-{1,2}x.png into
    /// NOSHOT_MENU_PREVIEW_DIR (default /tmp/claude-1000).
    /// NOSHOT_PREVIEW_STYLE=file.toml uses that file's [style].
    #[test]
    #[ignore]
    fn strip_preview() {
        let dir = std::path::PathBuf::from(
            std::env::var("NOSHOT_MENU_PREVIEW_DIR").unwrap_or_else(|_| "/tmp/claude-1000".into()),
        );
        let style = match std::env::var("NOSHOT_PREVIEW_STYLE") {
            Ok(path) => {
                crate::config::load(Some(std::path::Path::new(&path)))
                    .unwrap()
                    .style
            }
            Err(_) => Style::default(),
        }
        .for_menus();
        let font = Font::load(&style.font, style.font_size);
        let base_px = font.as_ref().map_or(style.font_size, |f| f.size) as f64;
        let measure = |s: &str, px: f64| {
            font.as_ref()
                .map_or(s.len() as f64 * 7.0, |f| f.measure(s, px as f32) as f64)
        };
        let centre = |r: &RectF| (r.x + r.w / 2.0, r.y + r.h / 2.0);

        let input = Input {
            recorded: 133.0,
            stop_after: Some(240.0),
            mic: true,
            desktop: false,
            live: true,
        };
        let fresh = || Strip::new(input.clone(), base_px, &measure);
        let mut cases: Vec<(&str, Strip)> = vec![("default", fresh())];

        let mut s = fresh();
        let p = centre(&s.layout().desktop);
        s.motion(p);
        cases.push(("hover", s));

        let mut s = fresh();
        let p = centre(&s.layout().resume.rect);
        s.motion(p);
        cases.push(("hover-resume", s));

        let mut s = fresh();
        let p = centre(&s.layout().chip.rect);
        s.press(p);
        s.release(p);
        let p = centre(&s.list().unwrap().rows[1]);
        s.motion(p);
        cases.push(("list", s));

        let mut s = fresh();
        s.key(Key::Tab);
        s.key(Key::Tab);
        cases.push(("focus", s));

        cases.push((
            "off",
            Strip::new(
                Input {
                    stop_after: None,
                    ..input.clone()
                },
                base_px,
                &measure,
            ),
        ));
        cases.push((
            "direct",
            Strip::new(
                Input {
                    live: false,
                    ..input.clone()
                },
                base_px,
                &measure,
            ),
        ));

        for (name, strip) in &cases {
            for scale in [1usize, 2] {
                let (w, h) = (
                    (strip.layout().size.0 * scale as f64).round() as usize,
                    (strip.layout().size.1 * scale as f64).round() as usize,
                );
                let mut data = vec![0u8; w * h * 4];
                let mut canvas = Canvas {
                    data: &mut data,
                    width: w,
                    height: h,
                    translucent: true,
                };
                paint(&mut canvas, strip, font.as_ref(), &style, scale as f32);
                // over a wallpaper-ish backdrop, so the shadow and corners show
                let mut shown = Image::new(w as u32, h as u32);
                for (i, (d, px)) in shown
                    .data
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(data.as_chunks::<4>().0)
                    .enumerate()
                {
                    let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
                    let bg = [
                        (150.0 - 60.0 * x + 20.0 * y) as u32,
                        (100.0 + 10.0 * x) as u32,
                        (100.0 + 90.0 * x) as u32,
                    ];
                    for k in 0..3 {
                        d[k] = (px[k] as u32 + bg[k] * (255 - px[3] as u32) / 255).min(255) as u8;
                    }
                    d[3] = 255;
                }
                std::fs::write(
                    dir.join(format!("strip-{name}-{scale}x.png")),
                    shown.to_png().unwrap(),
                )
                .unwrap();
            }
        }
    }
}
