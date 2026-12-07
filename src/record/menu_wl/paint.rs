//! Painting the Hub options menu onto a translucent premultiplied canvas,
//! plus `Ink` text and key-cap helpers shared with `strip_wl`.

use crate::config::Style;
use crate::icons::{self, Icon};
use crate::paint::{Box2, Canvas, Color, Font};
use crate::record::menu::{self, Field, Menu, Target};
use crate::ui::RectF;

/// Text and key caps, shared by both panels' painting. `s` is the scale
/// (physical px per logical px).
pub(in crate::record) struct Ink<'a> {
    pub font: Option<&'a Font>,
    pub style: &'a Style,
    pub s: f32,
}

impl Ink<'_> {
    pub fn bx(&self, r: &RectF) -> Box2 {
        Box2 {
            x: r.x as f32 * self.s,
            y: r.y as f32 * self.s,
            w: r.w as f32 * self.s,
            h: r.h as f32 * self.s,
        }
    }

    /// `text` with its left edge at `x` (physical px), vertically centred in `b`.
    pub fn text_at(&self, canvas: &mut Canvas, b: Box2, text: &str, px: f64, x: f32, c: Color) {
        if let Some(font) = self.font {
            let px = px as f32 * self.s;
            canvas.text(font, text, x, baseline(font, b, px), px, c);
        }
    }

    pub fn centred(&self, canvas: &mut Canvas, b: Box2, text: &str, px: f64, c: Color) {
        if let Some(font) = self.font {
            let w = font.measure(text, px as f32 * self.s);
            self.text_at(canvas, b, text, px, b.x + (b.w - w) / 2.0, c);
        }
    }

    /// A small key cap: a letter, "Esc", or the Enter arrow.
    pub fn keycap(&self, canvas: &mut Canvas, r: &RectF, key: menu::TipKey) {
        let (s, b) = (self.s, self.bx(r));
        let kr = self.style.radius * s * 2.0 / 3.0;
        canvas.rounded_rect(b, kr, Color(255, 255, 255, 26));
        canvas.rounded_outline(b, kr, s, Color(255, 255, 255, 36));
        let ink = self.style.text.fade(0.75);
        match key {
            menu::TipKey::Char(k) => self.centred(canvas, b, &k.to_string(), menu::KEY_PX, ink),
            menu::TipKey::Esc => self.centred(canvas, b, "Esc", menu::KEY_PX, ink),
            menu::TipKey::Enter => icons::paint(
                canvas,
                Icon::Enter,
                b.x + b.w / 2.0,
                b.y + b.h / 2.0,
                11.0 * s,
                ink,
            ),
        }
    }
}

/// Paint the menu onto a transparent, premultiplied canvas; `s` is the scale
/// (physical px per logical px). Same look as the overlay's panels.
pub(super) fn paint(canvas: &mut Canvas, menu: &Menu, font: Option<&Font>, style: &Style, s: f32) {
    let layout = menu.layout();
    let bx = |r: &RectF| Box2 {
        x: r.x as f32 * s,
        y: r.y as f32 * s,
        w: r.w as f32 * s,
        h: r.h as f32 * s,
    };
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

    let ink = Ink { font, style, s };
    let text_at = |canvas: &mut Canvas, b: Box2, text: &str, px: f64, x: f32, c: Color| {
        ink.text_at(canvas, b, text, px, x, c)
    };
    // a small key cap: a letter, "Esc", or the Enter arrow
    let keycap = |canvas: &mut Canvas, r: &RectF, key: menu::TipKey| ink.keycap(canvas, r, key);

    // the same panel as the overlay's label, toolbar and action bar
    let panel = bx(&layout.panel);
    if style.shadow {
        canvas.shadow(panel, big, 16.0 * s, 5.0 * s, Color(0, 0, 0, 80));
        canvas.shadow(panel, big, 3.5 * s, 1.0 * s, Color(0, 0, 0, 70));
    }
    canvas.rounded_rect(panel, big, style.panel);
    canvas.rounded_outline(panel, big, s, style.panel_border);

    // header
    let h = bx(&layout.header);
    text_at(
        canvas,
        h,
        menu::TITLE,
        menu::HEADER_PX,
        h.x,
        style.text.fade(0.6),
    );
    let b = bx(&layout.close);
    if menu.pressed == Some(Target::Close) || menu.hover == Some(Target::Close) {
        canvas.rounded_rect(b, item, style.hover);
    }
    let (cx, cy) = mid(b);
    icons::paint(canvas, Icon::X, cx, cy, 14.0 * s, style.text.fade(0.6));

    // toggles
    let lighter = style.accent.mix(Color::WHITE, 0.3);
    for &(field, rect) in &layout.toggles {
        let b = bx(&rect);
        let this = Target::Toggle(field);
        let (over, down) = (menu.hover == Some(this), menu.pressed == Some(this));
        let icon = match field {
            Field::Audio => Icon::Speaker,
            Field::Mic => Icon::Mic,
            _ => Icon::Pointer,
        };
        let ink = if menu.is_on(field) {
            let fill = if down {
                0.34
            } else if over {
                0.3
            } else {
                0.22
            };
            canvas.rounded_rect(b, item, style.accent.fade(fill));
            canvas.rounded_outline(b, item, s, style.accent.fade(0.55));
            lighter
        } else {
            if down {
                canvas.rounded_rect(b, item, style.hover.fade(1.6));
            } else if over {
                canvas.rounded_rect(b, item, style.hover);
            }
            style.text.fade(if over || down { 0.85 } else { 0.6 })
        };
        let (cx, cy) = mid(b);
        icons::paint(canvas, icon, cx, cy, 20.0 * s, ink);
    }

    // the record button: a ring, a dot, a soft glow
    let b = bx(&layout.record);
    let (cx, cy) = mid(b);
    let (over, down) = (
        menu.hover == Some(Target::Record),
        menu.pressed == Some(Target::Record),
    );
    if style.shadow {
        canvas.shadow(b, b.w / 2.0, 16.0 * s, 0.0, style.record.fade(0.35));
    }
    canvas.rounded_rect(b, b.w / 2.0, style.panel.opaque());
    canvas.rounded_rect(b, b.w / 2.0, Color(255, 255, 255, 13));
    if over || down {
        canvas.rounded_rect(
            b,
            b.w / 2.0,
            style.record.fade(if down { 0.26 } else { 0.18 }),
        );
    }
    canvas.rounded_outline(b, b.w / 2.0, 2.0 * s, style.record);
    canvas.circle(cx, cy, if down { 13.0 } else { 14.0 } * s, style.record);
    let label = bx(&layout.record_label);
    text_at(canvas, label, "Record", base_px, label.x, style.text);
    keycap(canvas, &layout.keycap, menu::TipKey::Enter);

    // chips
    for chip in &layout.chips {
        let b = bx(&chip.rect);
        let this = Target::Chip(chip.field);
        let over = menu.hover == Some(this) || menu.open == Some(chip.field);
        let down = menu.pressed == Some(this);
        canvas.rounded_rect(
            b,
            item,
            Color(
                255,
                255,
                255,
                if down {
                    46
                } else if over {
                    36
                } else {
                    18
                },
            ),
        );
        let icon = match chip.field {
            Field::Duration => Icon::Timer,
            Field::Fps => Icon::Gauge,
            _ => Icon::Sparkle,
        };
        let (ix, iy) = mid(bx(&chip.icon));
        icons::paint(
            canvas,
            icon,
            ix,
            iy,
            menu::CHIP_ICON as f32 * s,
            style.text.fade(0.6),
        );
        let t = bx(&chip.text);
        text_at(
            canvas,
            t,
            &menu.value_label(chip.field),
            base_px,
            t.x,
            style.text,
        );
        let (vx, vy) = mid(bx(&chip.chevron));
        icons::paint(
            canvas,
            Icon::ChevronDown,
            vx,
            vy,
            menu::CHIP_CHEVRON as f32 * s,
            style.text.fade(0.5),
        );
    }

    // key hints, or the name and key of the hovered / focused control
    if let Some(tip) = menu.tip() {
        let n = bx(&tip.name_rect);
        text_at(canvas, n, tip.name, menu::HINT_PX, n.x, style.text);
        keycap(canvas, &tip.keycap, tip.key);
    } else {
        let h = bx(&layout.hint);
        text_at(
            canvas,
            h,
            menu::HINT,
            menu::HINT_PX,
            h.x,
            style.text.fade(0.45),
        );
    }

    // the keyboard focus ring, just outside the control
    if let Some(target) = menu.focus {
        let (rect, radius) = match target {
            Target::Toggle(f) => (layout.toggles.iter().find(|t| t.0 == f).map(|t| t.1), item),
            Target::Chip(f) => (
                layout.chips.iter().find(|c| c.field == f).map(|c| c.rect),
                item,
            ),
            Target::Record => (Some(layout.record), menu::RECORD as f32 / 2.0 * s),
            Target::Close => (Some(layout.close), item),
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

    // an open chip list
    if let Some(list) = menu.list() {
        let b = bx(&list.panel);
        let r = big * 0.8;
        if style.shadow {
            canvas.shadow(b, r, 12.0 * s, 4.0 * s, Color(0, 0, 0, 90));
        }
        canvas.rounded_rect(b, r, style.panel.mix(Color::BLACK, 0.15).opaque());
        canvas.rounded_outline(b, r, s, style.panel_border);
        let current = menu.selected(list.field);
        for (i, (rect, text)) in list.rows.iter().zip(menu.options(list.field)).enumerate() {
            let rb = bx(rect);
            if menu.list_sel == i {
                canvas.rounded_rect(rb, item, style.hover);
            }
            if i == current {
                let (kx, ky) = (
                    rb.x + (8.0 + menu::CHECK as f32 / 2.0) * s,
                    rb.y + rb.h / 2.0,
                );
                icons::paint(canvas, Icon::Check, kx, ky, menu::CHECK as f32 * s, lighter);
            }
            let tx = rb.x + (8.0 + menu::CHECK as f32 + 8.0) * s;
            text_at(canvas, rb, &text, base_px, tx, style.text);
        }
    }
}

/// The baseline that vertically centres capital letters in `b`.
pub(in crate::record) fn baseline(font: &Font, b: Box2, text_px: f32) -> f32 {
    (b.y + (b.h + font.cap_height(text_px)) / 2.0).round()
}
