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

mod paint;
#[cfg(test)]
mod tests;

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

use super::menu::{Choices, Dir, Key, Menu, Outcome};
use super::strip::{self, Strip};
use crate::config::{Record, Style};
use crate::hyprland;
use crate::paint::{Canvas, Font};
use crate::ui::{Cursor, RectF};
pub(super) use self::paint::Ink;
use self::paint::paint;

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
