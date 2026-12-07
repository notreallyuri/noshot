use super::*;

#[cfg(test)]
mod opacity {
    use super::*;

    fn setup(radius: f32) -> (Style, Option<Font>, f64) {
        let style = Style {
            menu_opacity: 1.0,
            panel_radius: radius,
            ..Style::default()
        }
        .for_menus();
        let font = Font::load(&style.font, style.font_size);
        let base_px = font.as_ref().map_or(style.font_size, |f| f.size) as f64;
        (style, font, base_px)
    }

    /// Every pixel inside the Hub panel is alpha 255 with `menu_opacity = 1`,
    /// painted exactly as `draw` does (cleared translucent canvas).
    #[test]
    fn hub_panel_is_opaque() {
        for radius in [0.0, 6.0, 12.0] {
            for scale in [1usize, 2] {
                let (style, font, base_px) = setup(radius);
                let measure = |s: &str, px: f64| {
                    font.as_ref()
                        .map_or(s.len() as f64 * 7.0, |f| f.measure(s, px as f32) as f64)
                };
                let menu = Menu::new(Choices::from_config(&Record::default()), base_px, &measure);
                assert_opaque(Panel::Hub(Box::new(menu)), &style, font.as_ref(), scale);
            }
        }
    }

    #[test]
    fn strip_panel_is_opaque() {
        for radius in [0.0, 6.0, 12.0] {
            for scale in [1usize, 2] {
                let (style, font, base_px) = setup(radius);
                let measure = |s: &str, px: f64| {
                    font.as_ref()
                        .map_or(s.len() as f64 * 7.0, |f| f.measure(s, px as f32) as f64)
                };
                let input = strip::Input {
                    recorded: 133.0,
                    stop_after: Some(240.0),
                    mic: true,
                    desktop: false,
                    live: true,
                };
                assert_opaque(
                    Panel::Strip(Box::new(Strip::new(input, base_px, &measure))),
                    &style,
                    font.as_ref(),
                    scale,
                );
            }
        }
    }

    fn assert_opaque(panel: Panel, style: &Style, font: Option<&Font>, scale: usize) {
        let (lw, lh) = panel.size();
        let (w, h) = (lw.ceil() as usize * scale, lh.ceil() as usize * scale);
        let mut data = vec![0u8; w * h * 4];
        let mut canvas = Canvas {
            data: &mut data,
            width: w,
            height: h,
            translucent: true,
        };
        panel.paint(&mut canvas, font, style, scale as f32);
        let r = panel.panel_rect();
        let k = scale as f64;
        // the rectangle minus its corner rounding (the radius, plus a pixel)
        let inset = (style.panel_radius as f64 * k + 1.0).ceil();
        let (x0, y0) = (
            (r.x * k + inset).ceil() as usize,
            (r.y * k + inset).ceil() as usize,
        );
        let (x1, y1) = (
            ((r.x + r.w) * k - inset).floor() as usize,
            ((r.y + r.h) * k - inset).floor() as usize,
        );
        assert!(x1 > x0 && y1 > y0);
        for y in y0..y1 {
            for x in x0..x1 {
                let a = data[(y * w + x) * 4 + 3];
                assert_eq!(
                    a, 255,
                    "alpha {a} at {x},{y} (panel_radius {}, scale {scale})",
                    style.panel_radius
                );
            }
        }
    }
}

#[cfg(test)]
mod corners {
    use super::*;
    use crate::record::menu::Target;

    fn alpha(data: &[u8], w: usize, x: usize, y: usize) -> u8 {
        data[(y * w + x) * 4 + 3]
    }

    /// Paint on an opaque-panel style with the given radii; returns (data, w, panel, lists).
    fn paint_panel(panel: Panel, style: &Style, font: Option<&Font>) -> (Vec<u8>, usize) {
        let (lw, lh) = panel.size();
        let (w, h) = (lw.ceil() as usize, lh.ceil() as usize);
        let mut data = vec![0u8; w * h * 4];
        let mut canvas = Canvas {
            data: &mut data,
            width: w,
            height: h,
            translucent: true,
        };
        panel.paint(&mut canvas, font, style, 1.0);
        (data, w)
    }

    fn style(panel_radius: f32, radius: f32) -> (Style, Option<Font>, f64) {
        let style = Style {
            menu_opacity: 1.0,
            panel_radius,
            radius,
            shadow: false,
            ..Style::default()
        }
        .for_menus();
        let font = Font::load(&style.font, style.font_size);
        let base_px = font.as_ref().map_or(style.font_size, |f| f.size) as f64;
        (style, font, base_px)
    }

    fn hub(base_px: f64, font: &Option<Font>) -> Menu {
        let measure = |s: &str, px: f64| {
            font.as_ref()
                .map_or(s.len() as f64 * 7.0, |f| f.measure(s, px as f32) as f64)
        };
        Menu::new(Choices::from_config(&Record::default()), base_px, &measure)
    }

    fn strip(base_px: f64, font: &Option<Font>) -> Strip {
        let measure = |s: &str, px: f64| {
            font.as_ref()
                .map_or(s.len() as f64 * 7.0, |f| f.measure(s, px as f32) as f64)
        };
        let input = strip::Input {
            recorded: 133.0,
            stop_after: Some(240.0),
            mic: true,
            desktop: false,
            live: true,
        };
        Strip::new(input, base_px, &measure)
    }

    #[test]
    fn square_panels_fill_their_corner_pixels() {
        let (st, font, base_px) = style(0.0, 6.0);
        let m = hub(base_px, &font);
        let r = m.layout().panel;
        let panel = Panel::Hub(Box::new(m));
        let (data, w) = paint_panel(panel, &st, font.as_ref());
        for (x, y) in [
            (r.x, r.y),
            (r.x + r.w - 1.0, r.y),
            (r.x, r.y + r.h - 1.0),
            (r.x + r.w - 1.0, r.y + r.h - 1.0),
        ] {
            assert_eq!(
                alpha(&data, w, x as usize, y as usize),
                255,
                "hub corner {x},{y}"
            );
        }
        let s = strip(base_px, &font);
        let r = s.layout().panel;
        let (data, w) = paint_panel(Panel::Strip(Box::new(s)), &st, font.as_ref());
        for (x, y) in [
            (r.x, r.y),
            (r.x + r.w - 1.0, r.y),
            (r.x, r.y + r.h - 1.0),
            (r.x + r.w - 1.0, r.y + r.h - 1.0),
        ] {
            assert_eq!(
                alpha(&data, w, x as usize, y as usize),
                255,
                "strip corner {x},{y}"
            );
        }
        // and a round panel leaves its corner empty
        let (st, font, base_px) = style(10.0, 6.0);
        let m = hub(base_px, &font);
        let r = m.layout().panel;
        let (data, w) = paint_panel(Panel::Hub(Box::new(m)), &st, font.as_ref());
        assert!(alpha(&data, w, r.x as usize, r.y as usize) < 100);
    }

    /// With `radius = 0` the corner pixel of the pressed items is fully
    /// covered: a hot toggle, a chip, the keycap, the strip's Resume / Stop.
    #[test]
    fn square_items_fill_their_corner_pixels() {
        // paint the items over an opaque white background so only their own coverage shows
        let (st, font, base_px) = style(0.0, 0.0);
        let mut m = hub(base_px, &font);
        let l = m.layout();
        let chip = l.chips[0].rect;
        let keycap = l.keycap;
        m.hover = Some(Target::Chip(l.chips[0].field));
        let (data, w) = paint_panel(Panel::Hub(Box::new(m)), &st, font.as_ref());
        let px = |r: &RectF| (r.x.ceil() as usize, r.y.ceil() as usize);
        // chip: white 36/255 over an opaque panel; a rounded corner would show the panel colour
        let (cx, cy) = px(&chip);
        let inner = (cx + 3, cy + 3);
        let rgb = |x: usize, y: usize| {
            let i = (y * w + x) * 4;
            [data[i], data[i + 1], data[i + 2]]
        };
        assert_eq!(
            rgb(cx, cy),
            rgb(inner.0, inner.1),
            "chip corner differs from its inside"
        );
        let (kx, ky) = px(&keycap);
        assert_eq!(
            rgb(kx + 1, ky + 1),
            rgb(kx + 3, ky + 3),
            "keycap corner differs from its inside"
        );
        // with a radius, the corner is lighter-touched: it shows the panel colour instead
        let (st, font, base_px) = style(0.0, 6.0);
        let mut m = hub(base_px, &font);
        m.hover = Some(Target::Chip(m.layout().chips[0].field));
        let (data, w) = paint_panel(Panel::Hub(Box::new(m)), &st, font.as_ref());
        let i = (cy * w + cx) * 4;
        let j = ((cy + 3) * w + cx + 3) * 4;
        assert_ne!(
            data[i..i + 3],
            data[j..j + 3],
            "a rounded chip should leave its corner pixel unlike its inside"
        );
    }
}

#[cfg(test)]
mod preview {
    use super::*;
    use crate::image::Image;

    /// Render the menu to PNGs so it can be looked at without opening it:
    /// cargo test menu_preview -- --ignored
    /// writes hub-{default,tooltip,list,focus,record-hover,close-hover}-{1,2}x.png into
    /// NOSHOT_MENU_PREVIEW_DIR (default /tmp/claude-1000).
    /// NOSHOT_PREVIEW_STYLE=file.toml uses that file's [style].
    #[test]
    #[ignore]
    fn menu_preview() {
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

        let fresh = || {
            Menu::new(
                Choices::from_config(&Record {
                    audio: true,
                    cursor: true,
                    ..Record::default()
                }),
                base_px,
                &measure,
            )
        };
        let mut cases: Vec<(&str, Menu)> = vec![("default", fresh())];

        let mut m = fresh();
        let p = centre(&m.layout().toggles[1].1);
        m.motion(p);
        cases.push(("tooltip", m));

        let mut m = fresh();
        for c in ['d', 'd'] {
            m.key(Key::Char(c));
        }
        let p = centre(&m.layout().chips[0].rect);
        m.press(p);
        m.release(p);
        let p = centre(&m.list().unwrap().rows[3]);
        m.motion(p);
        cases.push(("list", m));

        let mut m = fresh();
        m.key(Key::Tab);
        m.key(Key::Tab);
        cases.push(("focus", m));

        let mut m = fresh();
        let p = centre(&m.layout().record);
        m.motion(p);
        cases.push(("record-hover", m));

        let mut m = fresh();
        let p = centre(&m.layout().close);
        m.motion(p);
        cases.push(("close-hover", m));

        for (name, menu) in &cases {
            for scale in [1usize, 2] {
                let (w, h) = (
                    (menu.layout().size.0 * scale as f64).round() as usize,
                    (menu.layout().size.1 * scale as f64).round() as usize,
                );
                let mut data = vec![0u8; w * h * 4];
                let mut canvas = Canvas {
                    data: &mut data,
                    width: w,
                    height: h,
                    translucent: true,
                };
                paint(&mut canvas, menu, font.as_ref(), &style, scale as f32);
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
                    dir.join(format!("hub-{name}-{scale}x.png")),
                    shown.to_png().unwrap(),
                )
                .unwrap();
            }
        }
    }
}
