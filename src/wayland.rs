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
        protocols_wlr::screencopy::v1::client::{
            zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
            zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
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
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};

use crate::config::Style;
use crate::draw::{self, Stroke, Tool};
use crate::image::{Image, Rect, Shot};
use crate::paint::{Box2, Canvas, Color, Font};
use crate::ui::{self, Action, Cursor, Editor, Handle, Item, Key, Layout, Mods, Outcome, RectF};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// Brightness left outside the selection, out of 256.
fn brightness(style: &Style) -> u16 {
    ((1.0 - style.dim) * 256.0).round().clamp(0.0, 256.0) as u16
}

#[derive(Debug, Clone, Copy)]
struct Offer {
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

struct Capture {
    name: String,
    logical: Rect,
    offers: Vec<Offer>,
    buffer: Option<(Buffer, Offer)>,
    y_invert: bool,
    result: Option<Result<Image, String>>,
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
        let s = info.scale_factor.max(1);
        (mode.0 / s, mode.1 / s)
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
            if info.transform != wl_output::Transform::Normal {
                eprintln!("noshot: {name} is rotated; rotated monitors are not handled yet");
            }
            let idx = app.captures.len();
            app.screencopy
                .capture_output(cursor as i32, &output, &qh, FrameData(idx));
            app.captures.push(Capture {
                name,
                logical: logical_rect(&info),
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
    /// Enter, Escape, Backspace and Ctrl combos keep their meaning.
    fn key_for(&self, event: &KeyEvent) -> Option<Key> {
        let typing = self.editor.as_ref().is_some_and(|e| e.typing());
        if typing
            && !self.mods.ctrl
            && let Some(c) = event
                .utf8
                .as_deref()
                .and_then(|t| t.chars().next())
                .filter(|c| !c.is_control())
        {
            return Some(Key::Char(c));
        }
        let keysym = event.keysym;
        if typing && !self.mods.ctrl && keysym == Keysym::BackSpace {
            return Some(Key::Backspace);
        }
        Some(match keysym {
            _ if typing
                && !self.mods.ctrl
                && !matches!(keysym, Keysym::Escape | Keysym::Return | Keysym::KP_Enter) =>
            {
                return None; // arrows, F-keys, ...: nothing while typing
            }
            Keysym::Escape => Key::Escape,
            Keysym::Return | Keysym::KP_Enter => Key::Enter,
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
            Keysym::e | Keysym::E if !self.mods.ctrl => Key::Tool(Tool::Ellipse),
            Keysym::v | Keysym::V if !self.mods.ctrl => Key::Tool(Tool::Triangle),
            Keysym::t | Keysym::T if !self.mods.ctrl => Key::Tool(Tool::Text),
            Keysym::p | Keysym::P if !self.mods.ctrl => Key::Tool(Tool::Pen),
            Keysym::a | Keysym::A if !self.mods.ctrl => Key::Tool(Tool::Arrow),
            Keysym::r | Keysym::R if !self.mods.ctrl => Key::Tool(Tool::Rect),
            Keysym::m | Keysym::M if !self.mods.ctrl => Key::Tool(Tool::Marker),
            Keysym::b | Keysym::B if !self.mods.ctrl => Key::Tool(Tool::Pixelate),
            Keysym::_1 | Keysym::KP_1 => Key::Color(0),
            Keysym::_2 | Keysym::KP_2 => Key::Color(1),
            Keysym::_3 | Keysym::KP_3 => Key::Color(2),
            Keysym::_4 | Keysym::KP_4 => Key::Color(3),
            Keysym::_5 | Keysym::KP_5 => Key::Color(4),
            _ => return None,
        })
    }

    /// A held key fired again (from SCTK's repeat timer). Uses the modifiers
    /// as they are now, so letting go of Shift mid-hold switches to moving.
    fn repeat(&mut self, event: KeyEvent) {
        let Some(key) = self.key_for(&event) else {
            return;
        };
        if let Some(e) = &mut self.editor {
            e.repeat_key(key, self.mods);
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
        let overlay = &self.overlays[i];
        let shot = &self.shots[overlay.shot];
        let (w, h) = (shot.image.width, shot.image.height);
        let stride = shot.image.stride();

        let pool = match &mut self.draw_pool {
            Some(p) => p,
            None => self
                .draw_pool
                .insert(SlotPool::new(stride * h as usize, &self.shm)?),
        };
        let (buffer, data) =
            pool.create_buffer(w as i32, h as i32, stride as i32, wl_shm::Format::Argb8888)?;
        data.copy_from_slice(&overlay.dimmed);
        let mut canvas = Canvas {
            data,
            width: w as usize,
            height: h as usize,
            translucent: false,
        };
        paint_layout(&mut canvas, shot, &layout, self.font.as_ref(), &self.style);

        let overlay = &mut self.overlays[i];
        let surface = overlay.layer.wl_surface();
        surface.damage_buffer(0, 0, w as i32, h as i32);
        match &overlay.viewport {
            Some(v) => v.set_destination(overlay.size.0 as i32, overlay.size.1 as i32),
            None => surface.set_buffer_scale(shot.scale().round().max(1.0) as i32),
        }
        surface.frame(qh, FrameCallbackData(surface.clone()));
        buffer.attach_to(surface)?;
        overlay.layer.commit();
        overlay.dirty = false;
        overlay.frame_pending = true;
        Ok(())
    }
}

/// Paint the editor's layout onto one monitor's (already dimmed) frame.
fn paint_layout(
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
        Item::Tool(Tool::Marker) => {
            let c = draw::PALETTE[draw::DEFAULT_COLOR + 1]; // yellow, like a highlighter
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
            canvas.circle(cx, cy, 5.5 * s, draw::PALETTE[i]);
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

/// Bytes per pixel is 4 for every format in `FORMATS`.
fn convert(src: &[u8], offer: Offer, y_invert: bool) -> Image {
    use wl_shm::Format::*;
    let mut img = Image::new(offer.width, offer.height);
    let out_stride = img.stride();
    for row in 0..offer.height as usize {
        let src_row = if y_invert {
            offer.height as usize - 1 - row
        } else {
            row
        };
        let s = &src[src_row * offer.stride as usize..][..offer.width as usize * 4];
        let d = &mut img.data[row * out_stride..][..out_stride];
        for (sp, dp) in s
            .as_chunks::<4>()
            .0
            .iter()
            .zip(d.as_chunks_mut::<4>().0.iter_mut())
        {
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
            dp.copy_from_slice(&[b, g, r, 255]);
        }
    }
    img
}

/// User data for globals and objects that send no events we care about.
struct Global;

impl<I: Proxy, S> Dispatch2<I, S> for Global {
    fn event(&self, _: &mut S, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<S>) {}
}

/// User data for a screencopy frame: which entry of `App::captures` it fills.
struct FrameData(usize);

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
                        Some(bytes) => Ok(convert(bytes, offer, cap.y_invert)),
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
        let Some(key) = self.key_for(&event) else {
            return;
        };
        if let Some(e) = &mut self.editor {
            e.key(key, self.mods);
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

#[cfg(test)]
mod preview {
    use super::*;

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
}
