use super::*;
use crate::image::Image;

/// Render the overlay over a real capture so it can be looked at without
/// driving a pointer: NOSHOT_PREVIEW_IN=shot.png NOSHOT_PREVIEW_OUT=out.png
/// cargo test preview -- --ignored
#[test]
#[ignore]
fn render_overlay_preview() {
    let (Ok(input), Ok(output)) = (
        std::env::var("NOSHOT_PREVIEW_IN"),
        std::env::var("NOSHOT_PREVIEW_OUT"),
    ) else {
        return;
    };
    let decoder =
        png::Decoder::new(std::io::BufReader::new(std::fs::File::open(input).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut rgba).unwrap();
    let mut image = Image::new(info.width, info.height);
    for (d, s) in image
        .data
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(rgba.as_chunks::<4>().0)
    {
        *d = [s[2], s[1], s[0], 255];
    }
    // NOSHOT_PREVIEW_SCALE=2: the capture is a HiDPI monitor
    let pscale: f64 = std::env::var("NOSHOT_PREVIEW_SCALE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1.0);
    let shot = Shot {
        name: "test".into(),
        logical: Rect::new(
            0,
            0,
            (info.width as f64 / pscale) as i32,
            (info.height as f64 / pscale) as i32,
        ),
        image,
    };

    // NOSHOT_PREVIEW_STYLE=file.toml: a config file whose [style] to use
    let style = match std::env::var("NOSHOT_PREVIEW_STYLE") {
        Ok(path) => {
            crate::config::load(Some(std::path::Path::new(&path)))
                .unwrap()
                .style
        }
        Err(_) => Style::default(),
    };
    let font = Font::load(&style.font, style.font_size);
    let monitors = vec![ui::Monitor {
        rect: shot.logical,
        scale: pscale,
    }];
    // NOSHOT_PREVIEW_HOVER=x,y: no selection, the pointer over a live
    // Hyprland window instead (x,y are global; the capture sits at 0,0)
    let hover = std::env::var("NOSHOT_PREVIEW_HOVER").ok().map(|v| {
        let (x, y) = v.split_once(',').expect("x,y");
        (
            x.trim().parse::<f64>().unwrap(),
            y.trim().parse::<f64>().unwrap(),
        )
    });
    // NOSHOT_PREVIEW_RECORD=1: the recording variant (selection only, Record · Cancel)
    let mode = if std::env::var("NOSHOT_PREVIEW_RECORD").is_ok() {
        ui::Mode::Record
    } else {
        ui::Mode::Screenshot
    };
    let layout = if let Some(p) = hover {
        let mut editor =
            Editor::new(monitors, crate::hyprland::windows().unwrap(), false).with_mode(mode);
        editor.motion(p);
        editor.layout(font.as_ref())
    } else {
        let mut editor = Editor::new(monitors, Vec::new(), false).with_mode(mode);
        editor.press((400.0, 300.0), 0, font.as_ref());
        editor.motion((1100.0, 720.0));
        editor.release((1100.0, 720.0), font.as_ref());
        // NOSHOT_PREVIEW_DRAW=1: one stroke of every tool, in different colours
        if std::env::var("NOSHOT_PREVIEW_DRAW").is_ok() {
            let m = Mods::default();
            let stroke = |editor: &mut Editor, tool, color, pts: &[(f64, f64)]| {
                editor.key(Key::Tool(tool), m);
                editor.key(Key::Color(color), m);
                editor.press(pts[0], 0, font.as_ref());
                for &p in &pts[1..] {
                    editor.motion(p);
                }
                editor.release(*pts.last().unwrap(), font.as_ref());
                editor.key(Key::Tool(tool), m);
            };
            let wave: Vec<_> = (0..60)
                .map(|i| {
                    (
                        450.0 + i as f64 * 6.0,
                        380.0 + (i as f64 * 0.3).sin() * 30.0,
                    )
                })
                .collect();
            stroke(&mut editor, Tool::Pen, 0, &wave);
            stroke(
                &mut editor,
                Tool::Arrow,
                2,
                &[(500.0, 650.0), (760.0, 470.0)],
            );
            stroke(
                &mut editor,
                Tool::Rect,
                3,
                &[(800.0, 340.0), (1020.0, 450.0)],
            );
            // a looping scribble: the overlap must not darken
            let scribble: Vec<_> = (0..80)
                .map(|i| {
                    (
                        480.0 + i as f64 * 5.0,
                        560.0 + (i as f64 * 0.5).sin() * 25.0,
                    )
                })
                .chain([(880.0, 560.0), (480.0, 575.0)])
                .collect();
            stroke(&mut editor, Tool::Marker, 1, &scribble);
            stroke(
                &mut editor,
                Tool::Pixelate,
                0,
                &[(800.0, 500.0), (1060.0, 690.0)],
            );
            stroke(
                &mut editor,
                Tool::Ellipse,
                1,
                &[(430.0, 560.0), (560.0, 640.0)],
            );
            stroke(
                &mut editor,
                Tool::Triangle,
                2,
                &[(600.0, 560.0), (700.0, 690.0)],
            );
            stroke(
                &mut editor,
                Tool::Step,
                0,
                &[(740.0, 580.0)],
            );
            // a two-line text, still being typed (caret)
            editor.key(Key::Tool(Tool::Text), m);
            editor.key(Key::Color(4), m);
            editor.press((430.0, 420.0), 0, font.as_ref());
            editor.release((430.0, 420.0), font.as_ref());
            for c in "Hello, noshot".chars() {
                editor.key(Key::Char(c), m);
            }
            editor.key(
                Key::Enter,
                Mods {
                    shift: true,
                    ctrl: false,
                },
            );
            for c in "second line 123".chars() {
                editor.key(Key::Char(c), m);
            }
            editor.key(Key::Color(4), m);
        }
        let layout = editor.layout(font.as_ref());
        if std::env::var("NOSHOT_PREVIEW_DRAW").is_ok() {
            // hover a toolbar button so its tooltip shows (the 4th: marker)
            let (r, _) = layout.tools.as_ref().unwrap().items[5];
            editor.motion((r.x + r.w / 2.0, r.y + r.h / 2.0));
        } else {
            let (_, buttons) = layout.bar.clone().unwrap();
            editor.motion((buttons[0].x + 4.0, buttons[0].y + 4.0)); // hover "Copy"
        }
        editor.layout(font.as_ref())
    };

    let mut data = shot.image.data.clone();
    for px in data.as_chunks_mut::<4>().0 {
        for c in &mut px[..3] {
            *c = ((*c as u16 * brightness(&style)) >> 8) as u8;
        }
    }
    let mut canvas = Canvas {
        data: &mut data,
        width: info.width as usize,
        height: info.height as usize,
        translucent: false,
    };
    paint_layout(&mut canvas, &shot, &layout, font.as_ref(), &style);
    let out = Image {
        width: info.width,
        height: info.height,
        data,
    };
    std::fs::write(output, out.to_png().unwrap()).unwrap();
}
