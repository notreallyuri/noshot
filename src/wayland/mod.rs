//! Everything that talks to the compositor: freezing each monitor with
//! wlr-screencopy, then showing those frozen frames on full-screen overlays
//! where the user drags out a selection.
//!
//! The frames are captured once, up front, and the overlays only ever display
//! them. The selection is cut from those same frames, so nothing on screen
//! (the overlay included) can end up in the result, and there is no second
//! capture that could race the overlay going away.
//!
//! Events are driven by a calloop event loop (the Wayland queue is one source
//! in it), which is what lets held arrow keys repeat: SCTK arms a timer in the
//! loop from the compositor's repeat rate and delay.

mod render;
mod screencopy;
#[cfg(test)]
mod preview;

use anyhow::{Context, Result, anyhow, bail};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputInfo, OutputState},
    reexports::{
        calloop::{EventLoop, LoopHandle},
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
        protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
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
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};

use crate::config::Style;
use crate::draw::{Stroke, Tool};
use crate::image::{Rect, Shot};
use crate::paint::{Canvas, Clip, Font};
use crate::ui::{self, Action, Cursor, Editor, Handle, Key, Mods, Outcome};
use self::render::{brightness, paint_bounds, paint_layout, restore_rect, union_clip};
use self::screencopy::{Capture, FrameData};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

enum BufferState {
    Uninitialized,
    Ready { painted: Option<Clip> },
}

struct OverlayBuffer {
    buffer: Buffer,
    state: BufferState,
}

struct Overlay {
    /// index into `App::shots`
    shot: usize,
    layer: LayerSurface,
    viewport: Option<WpViewport>,
    size: (u32, u32),
    configured: bool,
    dirty: bool,
    frame_pending: bool,
    /// the frozen frame, darkened; the selection is cut back out of `shot`
    dimmed: Vec<u8>,
    buffers: Vec<OverlayBuffer>,
    committed: Option<Clip>,
    ever_committed: bool,
}

pub struct App {
    qh: QueueHandle<App>,
    loop_handle: LoopHandle<'static, App>,
    registry: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    compositor: CompositorState,
    layer_shell: Option<LayerShell>,
    screencopy: ZwlrScreencopyManagerV1,
    viewporter: Option<WpViewporter>,
    cursor_shape: Option<CursorShapeManager>,

    capture_pool: Option<SlotPool>,
    draw_pool: Option<SlotPool>,
    captures: Vec<Capture>,
    shots: Vec<Shot>,

    overlays: Vec<Overlay>,
    pointer: Option<wl_pointer::WlPointer>,
    pointer_shape: Option<WpCursorShapeDeviceV1>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// serial of the last pointer enter, needed to set the cursor shape
    enter_serial: Option<u32>,
    cursor: Option<Cursor>,
    mods: Mods,
    alt_or_logo: bool,
    scroll_accum: f64,
    font: Option<Font>,
    style: Style,
    editor: Option<Editor>,
    /// area the last drawn layout covered, so whatever it left gets redrawn too
    drawn: Option<Rect>,
}

/// A connection to the compositor and the frames captured through it.
pub struct Session {
    conn: Connection,
    event_loop: EventLoop<'static, App>,
    app: App,
}

fn output_name(info: &OutputInfo) -> String {
    info.name
        .clone()
        .unwrap_or_else(|| format!("output-{}", info.id))
}

fn logical_rect(info: &OutputInfo) -> Rect {
    let (x, y) = info.logical_position.unwrap_or(info.location);
    let (w, h) = info.logical_size.unwrap_or_else(|| {
        let mode = info
            .modes
            .iter()
            .find(|m| m.current)
            .map(|m| m.dimensions)
            .unwrap_or((0, 0));
        let (mw, mh) = if screencopy::swaps_dimensions(info.transform) {
            (mode.1, mode.0)
        } else {
            mode
        };
        let s = info.scale_factor.max(1);
        (mw / s, mh / s)
    });
    Rect::new(x, y, w, h)
}

impl Session {
    pub fn connect() -> Result<Self> {
        let conn = Connection::connect_to_env().context("connecting to the Wayland display")?;
        let (globals, mut queue) =
            registry_queue_init::<App>(&conn).context("reading Wayland globals")?;
        let qh = queue.handle();

        let screencopy = globals
            .bind::<ZwlrScreencopyManagerV1, App, Global>(&qh, 1..=3, Global)
            .context("the compositor does not support wlr-screencopy")?;

        let event_loop = EventLoop::<App>::try_new().context("creating the event loop")?;

        let mut app = App {
            qh: qh.clone(),
            loop_handle: event_loop.handle(),
            registry: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            seat_state: SeatState::new(&globals, &qh),
            shm: Shm::bind(&globals, &qh).context("wl_shm is not available")?,
            compositor: CompositorState::bind(&globals, &qh)
                .context("wl_compositor is not available")?,
            layer_shell: LayerShell::bind(&globals, &qh).ok(),
            screencopy,
            viewporter: globals
                .bind::<WpViewporter, App, Global>(&qh, 1..=1, Global)
                .ok(),
            cursor_shape: CursorShapeManager::bind(&globals, &qh).ok(),
            capture_pool: None,
            draw_pool: None,
            captures: Vec::new(),
            shots: Vec::new(),
            overlays: Vec::new(),
            pointer: None,
            pointer_shape: None,
            keyboard: None,
            enter_serial: None,
            cursor: None,
            mods: Mods::default(),
            alt_or_logo: false,
            scroll_accum: 0.0,
            font: None,
            style: Style::default(),
            editor: None,
            drawn: None,
        };

        // outputs, their xdg-output geometry and the seat arrive over a couple of rounds
        queue.roundtrip(&mut app)?;
        queue.roundtrip(&mut app)?;
        WaylandSource::new(conn.clone(), queue)
            .insert(event_loop.handle())
            .map_err(|e| anyhow!("adding the Wayland connection to the event loop: {e}"))?;
        Ok(Self {
            conn,
            event_loop,
            app,
        })
    }

    pub fn monitor_names(&self) -> Vec<String> {
        self.app
            .output_state
            .outputs()
            .filter_map(|o| self.app.output_state.info(&o))
            .map(|info| output_name(&info))
            .collect()
    }

    /// Freeze the named monitors (all of them for `None`) into memory.
    pub fn capture(&mut self, only: Option<&str>, cursor: bool) -> Result<&[Shot]> {
        let qh = self.app.qh.clone();
        let app = &mut self.app;

        for output in app.output_state.outputs() {
            let Some(info) = app.output_state.info(&output) else {
                continue;
            };
            let name = output_name(&info);
            if only.is_some_and(|n| n != name) {
                continue;
            }
            let idx = app.captures.len();
            app.screencopy
                .capture_output(cursor as i32, &output, &qh, FrameData(idx));
            app.captures.push(Capture {
                name,
                logical: logical_rect(&info),
                transform: info.transform,
                offers: Vec::new(),
                buffer: None,
                y_invert: false,
                result: None,
            });
        }
        if app.captures.is_empty() {
            bail!(match only {
                Some(n) => format!("no monitor named {n}"),
                None => "no monitors to capture".to_string(),
            });
        }

        while self.app.captures.iter().any(|c| c.result.is_none()) {
            self.event_loop.dispatch(None, &mut self.app)?;
        }

        for cap in std::mem::take(&mut self.app.captures) {
            let image = cap
                .result
                .expect("loop above")
                .map_err(|e| anyhow!("capturing {}: {e}", cap.name))?;
            self.app.shots.push(Shot {
                name: cap.name,
                logical: cap.logical,
                image,
            });
        }
        Ok(&self.app.shots)
    }

    pub fn shots(&self) -> &[Shot] {
        &self.app.shots
    }

    /// Show the frozen frames and let the user pick a region and what to do
    /// with it. `None` when they cancel. With `instant`, letting go of the
    /// first drag finishes straight away. `windows` (topmost first) are what a
    /// click snaps to. `mode` is the screenshot editor, or the recording variant
    /// (selection only, `Record · Cancel`).
    pub fn select(
        &mut self,
        windows: Vec<Rect>,
        instant: bool,
        edit: Option<Tool>,
        style: &Style,
        mode: ui::Mode,
    ) -> Result<Option<(Rect, Action, Vec<Stroke>)>> {
        let qh = self.app.qh.clone();
        let app = &mut self.app;
        app.font = Font::load(&style.font, style.font_size);
        app.style = style.clone();
        app.editor = Some(
            Editor::new(
                app.shots
                    .iter()
                    .map(|s| ui::Monitor {
                        rect: s.logical,
                        scale: s.scale(),
                    })
                    .collect(),
                windows,
                instant,
            )
            .with_mode(mode)
            .with_start_tool(edit),
        );
        let layer_shell = app
            .layer_shell
            .as_ref()
            .ok_or_else(|| anyhow!("the compositor has no layer-shell"))?;

        let outputs: Vec<_> = app.output_state.outputs().collect();
        for (i, shot) in app.shots.iter().enumerate() {
            let output = outputs.iter().find(|o| {
                app.output_state
                    .info(o)
                    .is_some_and(|info| output_name(&info) == shot.name)
            });
            let Some(output) = output else { continue };

            let surface = app.compositor.create_surface(&qh);
            let layer = layer_shell.create_layer_surface(
                &qh,
                surface,
                Layer::Overlay,
                Some("noshot"),
                Some(output),
            );
            layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
            layer.set_size(0, 0);
            layer.commit();

            let viewport = app
                .viewporter
                .as_ref()
                .map(|v| v.get_viewport(layer.wl_surface(), &qh, Global));

            let keep = brightness(style);
            let mut dimmed = shot.image.data.clone();
            for px in dimmed.as_chunks_mut::<4>().0 {
                for c in &mut px[..3] {
                    *c = ((*c as u16 * keep) >> 8) as u8;
                }
                px[3] = 255;
            }

            app.overlays.push(Overlay {
                shot: i,
                layer,
                viewport,
                size: (shot.logical.w as u32, shot.logical.h as u32),
                configured: false,
                dirty: true,
                frame_pending: false,
                dimmed,
                buffers: Vec::new(),
                committed: None,
                ever_committed: false,
            });
        }
        if app.overlays.is_empty() {
            bail!("no overlay could be placed on any monitor");
        }

        while self
            .app
            .editor
            .as_ref()
            .is_some_and(|e| e.outcome == Outcome::Pending)
        {
            self.event_loop.dispatch(None, &mut self.app)?;
        }

        // take the overlays down before anything else happens on screen
        for overlay in self.app.overlays.drain(..) {
            if let Some(v) = overlay.viewport {
                v.destroy();
            }
            drop(overlay.layer);
        }
        if let Some(shape) = self.app.pointer_shape.take() {
            shape.destroy();
        }
        self.conn.roundtrip()?;

        Ok(match self.app.editor.take() {
            Some(e) => match e.outcome {
                Outcome::Done(r, action) => Some((r, action, e.strokes())),
                _ => None,
            },
            None => None,
        })
    }
}

fn to_shape(c: Cursor) -> Shape {
    match c {
        Cursor::Default => Shape::Default,
        Cursor::Crosshair => Shape::Crosshair,
        Cursor::Move => Shape::Move,
        Cursor::Grabbing => Shape::Grabbing,
        Cursor::Pointer => Shape::Pointer,
        Cursor::Resize(h) => match h {
            Handle::NW => Shape::NwResize,
            Handle::N => Shape::NResize,
            Handle::NE => Shape::NeResize,
            Handle::E => Shape::EResize,
            Handle::SE => Shape::SeResize,
            Handle::S => Shape::SResize,
            Handle::SW => Shape::SwResize,
            Handle::W => Shape::WResize,
        },
    }
}

impl App {
    fn overlay_at(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.overlays
            .iter()
            .position(|o| o.layer.wl_surface() == surface)
    }

    /// After anything the editor did: redraw the overlays its old or new
    /// layout touches, and keep the cursor shape in step.
    fn editor_changed(&mut self, qh: &QueueHandle<Self>) {
        let Some(editor) = &self.editor else { return };
        let now = editor.layout(self.font.as_ref()).bounds();
        let cursor = editor.cursor(self.font.as_ref());

        let area = match (self.drawn, now) {
            (Some(a), Some(b)) => Some(a.union(&b)),
            (a, b) => a.or(b),
        };
        if let Some(area) = area {
            for i in 0..self.overlays.len() {
                if self.shots[self.overlays[i].shot]
                    .logical
                    .intersect(&area)
                    .is_some()
                {
                    self.overlays[i].dirty = true;
                    self.maybe_draw(i, qh);
                }
            }
        }
        self.drawn = now;

        if self.cursor != Some(cursor)
            && let (Some(shape), Some(serial)) = (&self.pointer_shape, self.enter_serial)
        {
            shape.set_shape(serial, to_shape(cursor));
            self.cursor = Some(cursor);
        }
    }

    /// While a text is being typed, printable keys are characters and only
    /// Enter, Escape, Backspace, Delete, navigation and Ctrl combos keep their meaning.
    fn keys_for(&self, event: &KeyEvent) -> Vec<Key> {
        if self.alt_or_logo {
            return Vec::new();
        }
        let typing = self.editor.as_ref().is_some_and(|e| e.typing());
        let keysym = event.keysym;
        if typing && !self.mods.ctrl {
            match keysym {
                Keysym::Escape => return vec![Key::Escape],
                Keysym::Return | Keysym::KP_Enter => return vec![Key::Enter],
                Keysym::BackSpace => return vec![Key::Backspace],
                Keysym::Delete => return vec![Key::Delete],
                Keysym::Left => return vec![Key::Left],
                Keysym::Right => return vec![Key::Right],
                Keysym::Up => return vec![Key::Up],
                Keysym::Down => return vec![Key::Down],
                Keysym::Home => return vec![Key::Home],
                Keysym::End => return vec![Key::End],
                _ => {}
            }
            if let Some(text) = event.utf8.as_deref() {
                let chars: Vec<Key> = text
                    .chars()
                    .filter(|c| !c.is_control())
                    .map(Key::Char)
                    .collect();
                if !chars.is_empty() {
                    return chars;
                }
            }
            return Vec::new();
        }
        let key = match keysym {
            Keysym::Escape => Key::Escape,
            Keysym::Return | Keysym::KP_Enter => Key::Enter,
            Keysym::BackSpace if typing => Key::Backspace,
            Keysym::Delete if typing => Key::Delete,
            Keysym::Home if typing => Key::Home,
            Keysym::End if typing => Key::End,
            Keysym::Left => Key::Left,
            Keysym::Right => Key::Right,
            Keysym::Up => Key::Up,
            Keysym::Down => Key::Down,
            Keysym::c | Keysym::C if self.mods.ctrl => Key::Copy,
            Keysym::s | Keysym::S if self.mods.ctrl => Key::Save,
            Keysym::f | Keysym::F if self.mods.ctrl => Key::Search,
            Keysym::t | Keysym::T if self.mods.ctrl => Key::Text,
            Keysym::z | Keysym::Z if self.mods.ctrl => {
                if self.mods.shift {
                    Key::Redo
                } else {
                    Key::Undo
                }
            }
            Keysym::y | Keysym::Y if self.mods.ctrl => Key::Redo,
            Keysym::bracketleft if typing || !self.mods.ctrl => Key::SizeDown,
            Keysym::bracketright if typing || !self.mods.ctrl => Key::SizeUp,
            _ if typing => return Vec::new(),
            Keysym::e | Keysym::E if !self.mods.ctrl => Key::Tool(Tool::Ellipse),
            Keysym::v | Keysym::V if !self.mods.ctrl => Key::Tool(Tool::Triangle),
            Keysym::t | Keysym::T if !self.mods.ctrl => Key::Tool(Tool::Text),
            Keysym::n | Keysym::N if !self.mods.ctrl => Key::Tool(Tool::Step),
            Keysym::p | Keysym::P if !self.mods.ctrl => Key::Tool(Tool::Pen),
            Keysym::a | Keysym::A if !self.mods.ctrl => Key::Tool(Tool::Arrow),
            Keysym::r | Keysym::R if !self.mods.ctrl => Key::Tool(Tool::Rect),
            Keysym::m | Keysym::M if !self.mods.ctrl => Key::Tool(Tool::Marker),
            Keysym::b | Keysym::B if !self.mods.ctrl => Key::Tool(Tool::Pixelate),
            Keysym::_1 | Keysym::KP_1 if !self.mods.ctrl => Key::Color(0),
            Keysym::_2 | Keysym::KP_2 if !self.mods.ctrl => Key::Color(1),
            Keysym::_3 | Keysym::KP_3 if !self.mods.ctrl => Key::Color(2),
            Keysym::_4 | Keysym::KP_4 if !self.mods.ctrl => Key::Color(3),
            Keysym::_5 | Keysym::KP_5 if !self.mods.ctrl => Key::Color(4),
            _ => return Vec::new(),
        };
        vec![key]
    }

    /// A held key fired again (from SCTK's repeat timer). Uses the modifiers
    /// as they are now, so letting go of Shift mid-hold switches to moving.
    fn repeat(&mut self, event: KeyEvent) {
        let keys = self.keys_for(&event);
        if keys.is_empty() {
            return;
        }
        if let Some(e) = &mut self.editor {
            for key in keys {
                e.repeat_key(key, self.mods);
            }
            let qh = self.qh.clone();
            self.editor_changed(&qh);
        }
    }

    fn maybe_draw(&mut self, i: usize, qh: &QueueHandle<Self>) {
        let o = &self.overlays[i];
        if o.configured
            && o.dirty
            && !o.frame_pending
            && let Err(e) = self.draw(i, qh)
        {
            eprintln!("noshot: drawing the overlay failed: {e:#}");
            if let Some(e) = &mut self.editor {
                e.cancel();
            }
        }
    }

    fn draw(&mut self, i: usize, qh: &QueueHandle<Self>) -> Result<()> {
        let layout = match &self.editor {
            Some(e) => e.layout(self.font.as_ref()),
            None => return Ok(()),
        };
        let shot = &self.shots[self.overlays[i].shot];
        let (w, h) = (shot.image.width, shot.image.height);
        let stride = shot.image.stride();

        let pool = match &mut self.draw_pool {
            Some(p) => p,
            None => self
                .draw_pool
                .insert(SlotPool::new(stride * h as usize, &self.shm)?),
        };
        let idx = match self.overlays[i]
            .buffers
            .iter()
            .position(|b| !b.buffer.slot().has_active_buffers())
        {
            Some(idx) => idx,
            None => {
                let (buffer, _) = pool.create_buffer(
                    w as i32,
                    h as i32,
                    stride as i32,
                    wl_shm::Format::Argb8888,
                )?;
                self.overlays[i].buffers.push(OverlayBuffer {
                    buffer,
                    state: BufferState::Uninitialized,
                });
                self.overlays[i].buffers.len() - 1
            }
        };

        let overlay = &mut self.overlays[i];
        let now_px = paint_bounds(&layout, shot, &self.style);
        {
            let entry = &mut overlay.buffers[idx];
            let data = entry
                .buffer
                .canvas(pool)
                .ok_or_else(|| anyhow!("overlay buffer is still active"))?;
            match entry.state {
                BufferState::Uninitialized => data.copy_from_slice(&overlay.dimmed),
                BufferState::Ready { painted: Some(prev) } => {
                    restore_rect(data, &overlay.dimmed, stride, prev);
                }
                BufferState::Ready { painted: None } => {}
            }
            let mut canvas = Canvas {
                data,
                width: w as usize,
                height: h as usize,
                translucent: false,
            };
            paint_layout(&mut canvas, shot, &layout, self.font.as_ref(), &self.style);
            entry.state = BufferState::Ready { painted: now_px };
        }

        let surface = overlay.layer.wl_surface();
        if !overlay.ever_committed {
            surface.damage_buffer(0, 0, w as i32, h as i32);
        } else if let Some((dx0, dy0, dx1, dy1)) = union_clip(overlay.committed, now_px) {
            surface.damage_buffer(
                dx0 as i32,
                dy0 as i32,
                (dx1 - dx0) as i32,
                (dy1 - dy0) as i32,
            );
        }
        overlay.committed = now_px;
        overlay.ever_committed = true;

        match &overlay.viewport {
            Some(v) => v.set_destination(overlay.size.0 as i32, overlay.size.1 as i32),
            None => surface.set_buffer_scale(shot.scale().round().max(1.0) as i32),
        }
        surface.frame(qh, FrameCallbackData(surface.clone()));
        overlay.buffers[idx].buffer.attach_to(surface)?;
        overlay.layer.commit();
        overlay.dirty = false;
        overlay.frame_pending = true;
        Ok(())
    }
}


/// User data for globals and objects that send no events we care about.
struct Global;

impl<I: Proxy, S> Dispatch2<I, S> for Global {
    fn event(&self, _: &mut S, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<S>) {}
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

    fn frame(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(i) = self.overlay_at(surface) {
            self.overlays[i].frame_pending = false;
            self.maybe_draw(i, qh);
        }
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
        if let Some(e) = &mut self.editor {
            e.cancel();
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let Some(i) = self.overlay_at(layer.wl_surface()) else {
            return;
        };
        let o = &mut self.overlays[i];
        if configure.new_size.0 > 0 && configure.new_size.1 > 0 {
            o.size = configure.new_size;
        }
        o.configured = true;
        o.dirty = true;
        o.frame_pending = false;
        self.maybe_draw(i, qh);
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
            let repeat = Box::new(
                |app: &mut App, _: &wl_keyboard::WlKeyboard, event: KeyEvent| app.repeat(event),
            );
            self.keyboard = self
                .seat_state
                .get_keyboard_with_repeat(qh, &seat, None, self.loop_handle.clone(), repeat)
                .ok();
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
        qh: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        let keys = self.keys_for(&event);
        if keys.is_empty() {
            return;
        }
        if let Some(e) = &mut self.editor {
            for key in keys {
                e.key(key, self.mods);
            }
            self.editor_changed(qh);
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
        qh: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.mods = Mods {
            shift: modifiers.shift,
            ctrl: modifiers.ctrl,
        };
        self.alt_or_logo = modifiers.alt || modifiers.logo;
        if let Some(e) = &mut self.editor {
            e.set_mods(self.mods);
            self.editor_changed(qh);
        }
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let Some(i) = self.overlay_at(&event.surface) else {
                continue;
            };
            let origin = self.shots[self.overlays[i].shot].logical;
            let pos = (
                origin.x as f64 + event.position.0,
                origin.y as f64 + event.position.1,
            );
            let font = self.font.as_ref();
            let Some(editor) = self.editor.as_mut() else {
                continue;
            };

            match event.kind {
                PointerEventKind::Enter { serial } => {
                    self.enter_serial = Some(serial);
                    self.cursor = None; // the new surface starts with no shape set
                    editor.motion(pos);
                }
                PointerEventKind::Motion { .. } => editor.motion(pos),
                PointerEventKind::Press {
                    button: BTN_LEFT,
                    time,
                    ..
                } => editor.press(pos, time, font),
                PointerEventKind::Release {
                    button: BTN_LEFT, ..
                } => editor.release(pos, font),
                PointerEventKind::Press {
                    button: BTN_RIGHT, ..
                } => editor.cancel(),
                PointerEventKind::Axis { vertical, .. } => {
                    let steps = if vertical.discrete != 0 {
                        self.scroll_accum = 0.0;
                        -vertical.discrete
                    } else if vertical.value120 != 0 {
                        self.scroll_accum += -vertical.value120 as f64 / 120.0;
                        let n = self.scroll_accum.trunc() as i32;
                        self.scroll_accum -= n as f64;
                        n
                    } else if vertical.absolute != 0.0 {
                        self.scroll_accum += -vertical.absolute / 15.0;
                        let n = self.scroll_accum.trunc() as i32;
                        self.scroll_accum -= n as f64;
                        n
                    } else {
                        0
                    };
                    if steps == 0 {
                        continue;
                    }
                    editor.step_size(steps);
                }
                _ => continue,
            }
            self.editor_changed(qh);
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

