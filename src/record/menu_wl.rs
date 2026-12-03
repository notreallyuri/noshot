//! The record options menu (the Hub) and the live strip on screen: a small
//! layer-shell surface centred on the focused monitor, painted with `[style]`.
//! The logic is in `menu.rs` and `strip.rs`; `Panel` is the one thing the
//! surface code needs to know about either, and `strip_wl.rs` paints the strip.
//!
//! This is its own module, with its own small `App`, rather than a mode of
//! `wayland.rs`: that file is built around screencopy and full-monitor
//! overlays, none of which the menu needs, and SCTK wants one handler type
//! per set of protocols. The surface and the connection are gone, and the
//! compositor has been told so, before `run` returns: the next program on
//! screen (the portal's picker) must not meet a dying surface.

use anyhow::{Context, Result, anyhow};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputInfo, OutputState},
    reexports::{
        calloop::EventLoop,
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, Proxy, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
        },
        protocols::wp::{
            cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
            viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{
            PointerEvent, PointerEventKind, PointerHandler, cursor_shape::CursorShapeManager,
        },
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};

use super::menu::{self, Choices, Dir, Field, Key, Menu, Outcome, Target};
use super::strip::{self, Strip};
use crate::config::{Record, Style};
use crate::hyprland;
use crate::icons::{self, Icon};
use crate::paint::{Box2, Canvas, Color, Font};
use crate::ui::{Cursor, RectF};

const BTN_LEFT: u32 = 0x110;

/// Show the menu on the focused monitor and wait for the answer: the
/// choices, or `None` when the user cancelled.
pub fn run(style: &Style, rec: &Record) -> Result<Option<Choices>> {
    let (font, base_px) = load_font(style);
    let menu = Menu::new(Choices::from_config(rec), base_px, &measurer(&font));
    match show(Panel::Hub(Box::new(menu)), style, font, &mut |_, _| ())? {
        Finished::Hub(Some(Outcome::Record(c))) => Ok(Some(c)),
        _ => Ok(None),
    }
}

/// The font and its size in logical px (`[style] font_size` without a font).
pub(super) fn load_font(style: &Style) -> (Option<Font>, f64) {
    let font = Font::load(&style.font, style.font_size);
    let base_px = font.as_ref().map_or(style.font_size, |f| f.size) as f64;
    (font, base_px)
}

/// Text widths in logical px: the font's, or a guess without one.
pub(super) fn measurer(font: &Option<Font>) -> impl Fn(&str, f64) -> f64 + '_ {
    move |s: &str, px: f64| match font {
        Some(f) => f.measure(s, px as f32) as f64,
        None => s.chars().count() as f64 * px * 0.55,
    }
}

/// What is on the surface.
pub(super) enum Panel {
    Hub(Box<Menu>),
    Strip(Box<Strip>),
}

/// How the surface ended.
pub(super) enum Finished {
    Hub(Option<Outcome>),
    /// the outcome and the auto-stop limit it left
    Strip(Option<strip::Outcome>, Option<f64>),
}

impl Panel {
    fn size(&self) -> (f64, f64) {
        match self {
            Panel::Hub(m) => m.layout().size,
            Panel::Strip(s) => s.layout().size,
        }
    }

    /// The panel's rectangle in logical px.
    fn panel_rect(&self) -> RectF {
        match self {
            Panel::Hub(m) => m.layout().panel,
            Panel::Strip(s) => s.layout().panel,
        }
    }

    fn done(&self) -> bool {
        match self {
            Panel::Hub(m) => m.outcome.is_some(),
            Panel::Strip(s) => s.outcome.is_some(),
        }
    }

    fn finished(&self) -> Finished {
        match self {
            Panel::Hub(m) => Finished::Hub(m.outcome.clone()),
            Panel::Strip(s) => Finished::Strip(s.outcome, s.stop_after()),
        }
    }

    fn cancel(&mut self) {
        match self {
            Panel::Hub(m) => m.cancel(),
            Panel::Strip(s) => s.cancel(),
        }
    }

    fn cursor(&self) -> Cursor {
        match self {
            Panel::Hub(m) => m.cursor(),
            Panel::Strip(s) => s.cursor(),
        }
    }

    fn motion(&mut self, p: (f64, f64)) {
        match self {
            Panel::Hub(m) => m.motion(p),
            Panel::Strip(s) => s.motion(p),
        }
    }

    fn leave(&mut self) {
        match self {
            Panel::Hub(m) => m.leave(),
            Panel::Strip(s) => s.leave(),
        }
    }

    fn press(&mut self, p: (f64, f64)) {
        match self {
            Panel::Hub(m) => m.press(p),
            Panel::Strip(s) => s.press(p),
        }
    }

    fn release(&mut self, p: (f64, f64)) {
        match self {
            Panel::Hub(m) => m.release(p),
            Panel::Strip(s) => s.release(p),
        }
    }

    fn key_with(&mut self, key: Key, modified: bool) {
        match self {
            Panel::Hub(m) => m.key_with(key, modified),
            Panel::Strip(s) => s.key_with(key, modified),
        }
    }

    pub(super) fn paint(&self, canvas: &mut Canvas, font: Option<&Font>, style: &Style, s: f32) {
        match self {
            Panel::Hub(m) => paint(canvas, m, font, style, s),
            Panel::Strip(st) => super::strip_wl::paint(canvas, st, font, style, s),
        }
    }
}

/// Show `panel` on the focused monitor and wait until it is done. After each
/// input event, `after` sees the strip (if that is what is shown) and the
/// actions it asks for, so a mute is switched while the strip is still open.
/// The surface and the connection are gone, and the compositor has been told
/// so, before this returns.
pub(super) fn show(
    panel: Panel,
    style: &Style,
    font: Option<Font>,
    after: &mut dyn FnMut(&mut Strip, Vec<strip::Action>),
) -> Result<Finished> {
    let conn = Connection::connect_to_env().context("connecting to the Wayland display")?;
    let (globals, mut queue) =
        registry_queue_init::<App>(&conn).context("reading Wayland globals")?;
    let qh = queue.handle();
    let mut event_loop = EventLoop::<App>::try_new().context("creating the event loop")?;

    let mut app = App {
        qh: qh.clone(),
        registry: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh).context("wl_shm is not available")?,
        compositor: CompositorState::bind(&globals, &qh)
            .context("wl_compositor is not available")?,
        cursor_shape: CursorShapeManager::bind(&globals, &qh).ok(),
        pool: None,
        surface: None,
        pointer: None,
        pointer_shape: None,
        keyboard: None,
        modified: false,
        shift: false,
        enter_serial: None,
        cursor: None,
        font,
        style: style.for_menus(),
        panel,
        scale: 1.0,
        configured: false,
        dirty: true,
        frame_pending: false,
    };
    let layer_shell = LayerShell::bind(&globals, &qh)
        .map_err(|_| anyhow!("the compositor has no layer-shell"))?;
    let viewporter = globals
        .bind::<WpViewporter, App, Global>(&qh, 1..=1, Global)
        .ok();

    // outputs (with their xdg-output geometry) and the seat arrive over a couple of rounds
    queue.roundtrip(&mut app)?;
    queue.roundtrip(&mut app)?;

    let output = focused_output(&app);
    app.scale = match (&output, &viewporter) {
        (Some((_, info)), Some(_)) => output_scale(info),
        (Some((_, info)), None) => output_scale(info).round().max(1.0),
        _ => 1.0,
    };
    let (w, h) = app.panel.size();
    let (w, h) = (w.ceil() as u32, h.ceil() as u32);

    let surface = app.compositor.create_surface(&qh);
    let namespace = match app.panel {
        Panel::Hub(_) => "noshot-menu",
        Panel::Strip(_) => "noshot-strip",
    };
    let layer = layer_shell.create_layer_surface(
        &qh,
        surface,
        Layer::Overlay,
        Some(namespace),
        output.as_ref().map(|(o, _)| o),
    );
    // no anchors: the compositor centres it on the output
    layer.set_anchor(Anchor::empty());
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    layer.set_size(w, h);
    layer.commit();
    let viewport = viewporter
        .as_ref()
        .map(|v| v.get_viewport(layer.wl_surface(), &qh, Global));
    app.surface = Some(Surface {
        layer,
        viewport,
        size: (w, h),
    });

    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow!("adding the Wayland connection to the event loop: {e}"))?;

    while !app.panel.done() {
        event_loop.dispatch(None, &mut app)?;
        if let Panel::Strip(strip) = &mut app.panel {
            let actions = strip.take_actions();
            if !actions.is_empty() {
                after(strip, actions);
                app.changed();
            }
        }
    }

    // take it all down, and make sure the compositor has seen that, before
    // anything else (the portal's picker) puts something on screen
    if let Some(s) = app.surface.take() {
        if let Some(v) = s.viewport {
            v.destroy();
        }
        drop(s.layer);
    }
    if let Some(shape) = app.pointer_shape.take() {
        shape.destroy();
    }
    if let Some(p) = app.pointer.take() {
        p.release();
    }
    if let Some(k) = app.keyboard.take() {
        k.release();
    }
    conn.roundtrip()?;
    let finished = app.panel.finished();
    drop(event_loop);
    drop(app);
    // the last handle to the connection: the socket closes here
    drop(conn);
    Ok(finished)
}

struct Surface {
    layer: LayerSurface,
    viewport: Option<WpViewport>,
    /// logical px
    size: (u32, u32),
}

struct App {
    qh: QueueHandle<App>,
    registry: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    compositor: CompositorState,
    cursor_shape: Option<CursorShapeManager>,
    pool: Option<SlotPool>,
    surface: Option<Surface>,
    pointer: Option<wl_pointer::WlPointer>,
    pointer_shape: Option<WpCursorShapeDeviceV1>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// Ctrl, Alt or Super is held
    modified: bool,
    shift: bool,
    enter_serial: Option<u32>,
    cursor: Option<Cursor>,
    font: Option<Font>,
    style: Style,
    panel: Panel,
    /// physical px per logical px
    scale: f64,
    configured: bool,
    dirty: bool,
    frame_pending: bool,
}

/// The output Hyprland says has focus (or, failing that, none: the
/// compositor then picks one).
fn focused_output(app: &App) -> Option<(wl_output::WlOutput, OutputInfo)> {
    let name = hyprland::focused_monitor().ok()?;
    app.output_state
        .outputs()
        .filter_map(|o| app.output_state.info(&o).map(|i| (o, i)))
        .find(|(_, i)| i.name.as_deref() == Some(name.as_str()))
}

/// Physical pixels per logical pixel, fractional scales included (the
/// output's own `scale` is a whole number).
fn output_scale(info: &OutputInfo) -> f64 {
    let mode = info.modes.iter().find(|m| m.current).map(|m| m.dimensions);
    match (mode, info.logical_size) {
        (Some((mw, mh)), Some((lw, lh))) if lw > 0 && lh > 0 => {
            (mw.max(mh) as f64 / lw.max(lh) as f64).max(1.0)
        }
        _ => info.scale_factor.max(1) as f64,
    }
}

struct Global;

impl<I: Proxy, S> Dispatch2<I, S> for Global {
    fn event(&self, _: &mut S, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<S>) {}
}

fn to_shape(c: Cursor) -> Shape {
    match c {
        Cursor::Pointer => Shape::Pointer,
        _ => Shape::Default,
    }
}

impl App {
    /// After anything the menu did: redraw, and keep the cursor shape in step.
    fn changed(&mut self) {
        self.dirty = true;
        self.maybe_draw();
        let cursor = self.panel.cursor();
        if self.cursor != Some(cursor)
            && let (Some(shape), Some(serial)) = (&self.pointer_shape, self.enter_serial)
        {
            shape.set_shape(serial, to_shape(cursor));
            self.cursor = Some(cursor);
        }
    }

    fn maybe_draw(&mut self) {
        if self.configured
            && self.dirty
            && !self.frame_pending
            && self.surface.is_some()
            && let Err(e) = self.draw()
        {
            eprintln!("noshot: drawing failed: {e:#}");
            self.panel.cancel();
        }
    }

    fn draw(&mut self) -> Result<()> {
        let Some(surface) = &self.surface else {
            return Ok(());
        };
        let (lw, lh) = surface.size;
        let (w, h) = (
            (lw as f64 * self.scale).round() as usize,
            (lh as f64 * self.scale).round() as usize,
        );
        let stride = w * 4;
        let pool = match &mut self.pool {
            Some(p) => p,
            None => self.pool.insert(SlotPool::new(stride * h, &self.shm)?),
        };
        let (buffer, data) =
            pool.create_buffer(w as i32, h as i32, stride as i32, wl_shm::Format::Argb8888)?;
        data.fill(0);
        let mut canvas = Canvas {
            data,
            width: w,
            height: h,
            translucent: true,
        };
        self.panel.paint(
            &mut canvas,
            self.font.as_ref(),
            &self.style,
            self.scale as f32,
        );
        if let Some(path) = std::env::var_os("NOSHOT_MENU_DUMP") {
            dump(
                std::path::Path::new(&path),
                &canvas,
                self.scale,
                &self.panel.panel_rect(),
            );
        }

        let wl = surface.layer.wl_surface();
        wl.damage_buffer(0, 0, w as i32, h as i32);
        match &surface.viewport {
            Some(v) => v.set_destination(lw as i32, lh as i32),
            None => wl.set_buffer_scale(self.scale as i32),
        }
        wl.frame(&self.qh, FrameCallbackData(wl.clone()));
        buffer.attach_to(wl)?;
        surface.layer.commit();
        self.dirty = false;
        self.frame_pending = true;
        Ok(())
    }

    fn key_for(keysym: Keysym, shift: bool) -> Option<Key> {
        Some(match keysym {
            Keysym::Escape => Key::Escape,
            Keysym::Return | Keysym::KP_Enter => Key::Enter,
            Keysym::ISO_Left_Tab => Key::BackTab,
            Keysym::Tab if shift => Key::BackTab,
            Keysym::Tab => Key::Tab,
            Keysym::space => Key::Space,
            Keysym::Up => Key::Arrow(Dir::Up),
            Keysym::Down => Key::Arrow(Dir::Down),
            Keysym::Left => Key::Arrow(Dir::Left),
            Keysym::Right => Key::Arrow(Dir::Right),
            k => {
                let c = k.key_char()?;
                if !c.is_ascii_alphabetic() {
                    return None;
                }
                Key::Char(c)
            }
        })
    }
}

/// Debug aid (`NOSHOT_MENU_DUMP=file.png`): write the buffer exactly as painted
/// (premultiplied B,G,R,A turned into straight RGBA, alpha kept) and print its
/// size, scale, the panel's rectangle and the pixels at its centre and 8 px
/// inside each edge. Never fails the drawing.
fn dump(path: &std::path::Path, canvas: &Canvas, scale: f64, panel: &RectF) {
    let (w, h) = (canvas.width, canvas.height);
    let (x0, y0) = (
        (panel.x * scale).round() as i64,
        (panel.y * scale).round() as i64,
    );
    let (x1, y1) = (
        ((panel.x + panel.w) * scale).round() as i64,
        ((panel.y + panel.h) * scale).round() as i64,
    );
    eprintln!(
        "noshot: menu dump: buffer {w}x{h}, scale {scale}, panel x {x0}..{x1} y {y0}..{y1} (buffer px), pixels are B,G,R,A premultiplied"
    );
    let (cx, cy) = ((x0 + x1) / 2, (y0 + y1) / 2);
    let points = [
        ("centre", cx, cy),
        ("left", x0 + 8, cy),
        ("right", x1 - 9, cy),
        ("top", cx, y0 + 8),
        ("bottom", cx, y1 - 9),
    ];
    for (name, x, y) in points {
        if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
            eprintln!(
                "  {name:6} ({x},{y}): {:?}",
                &canvas.data[(y as usize * w + x as usize) * 4..][..4]
            );
        }
    }
    let mut rgba = Vec::with_capacity(canvas.data.len());
    for px in canvas.data.as_chunks::<4>().0 {
        // un-premultiply so the PNG shows the colour the panel really has
        let a = px[3] as u32;
        let un = |c: u8| ((c as u32 * 255 + a / 2).checked_div(a).unwrap_or(0)).min(255) as u8;
        rgba.extend_from_slice(&[un(px[2]), un(px[1]), un(px[0]), px[3]]);
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let written = enc
        .write_header()
        .and_then(|mut wr| wr.write_image_data(&rgba))
        .map(|()| out);
    match written
        .map_err(|e| e.to_string())
        .and_then(|o| std::fs::write(path, o).map_err(|e| e.to_string()))
    {
        Ok(()) => eprintln!("noshot: menu dump written to {}", path.display()),
        Err(e) => eprintln!("noshot: menu dump failed: {e}"),
    }
}

/// Text and key caps, shared by both panels' painting. `s` is the scale
/// (physical px per logical px).
pub(super) struct Ink<'a> {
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
fn paint(canvas: &mut Canvas, menu: &Menu, font: Option<&Font>, style: &Style, s: f32) {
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
pub(super) fn baseline(font: &Font, b: Box2, text_px: f32) -> f32 {
    (b.y + (b.h + font.cap_height(text_px)) / 2.0).round()
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
        self.maybe_draw();
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.panel.cancel();
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if let Some(s) = &mut self.surface
            && configure.new_size.0 > 0
            && configure.new_size.1 > 0
        {
            s.size = configure.new_size;
        }
        self.configured = true;
        self.dirty = true;
        self.frame_pending = false;
        self.maybe_draw();
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seat_state.get_keyboard(qh, &seat, None).ok();
        }
        if capability == Capability::Pointer
            && self.pointer.is_none()
            && let Ok(pointer) = self.seat_state.get_pointer(qh, &seat)
        {
            self.pointer_shape = self
                .cursor_shape
                .as_ref()
                .map(|m| m.get_shape_device(&pointer, qh));
            self.pointer = Some(pointer);
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Some(k) = self.keyboard.take()
        {
            k.release();
        }
        if capability == Capability::Pointer
            && let Some(p) = self.pointer.take()
        {
            p.release();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        if let Some(key) = Self::key_for(event.keysym, self.shift) {
            self.panel.key_with(key, self.modified);
            self.changed();
        }
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.modified = modifiers.ctrl || modifiers.alt || modifiers.logo;
        self.shift = modifiers.shift;
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if self
                .surface
                .as_ref()
                .is_none_or(|s| s.layer.wl_surface() != &event.surface)
            {
                continue;
            }
            let pos = event.position;
            match event.kind {
                PointerEventKind::Enter { serial } => {
                    self.enter_serial = Some(serial);
                    self.cursor = None; // a new enter starts with no shape set
                    self.panel.motion(pos);
                }
                PointerEventKind::Leave { .. } => self.panel.leave(),
                PointerEventKind::Motion { .. } => self.panel.motion(pos),
                PointerEventKind::Press {
                    button: BTN_LEFT, ..
                } => self.panel.press(pos),
                PointerEventKind::Release {
                    button: BTN_LEFT, ..
                } => self.panel.release(pos),
                _ => continue,
            }
            self.changed();
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(App);
smithay_client_toolkit::delegate_dispatch2!(App);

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
