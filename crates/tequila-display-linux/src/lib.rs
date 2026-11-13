//! tequila-display-linux: windows on a Linux desktop (TQ22e).
//!
//! A [`DisplayHost`] that shows each surface as a real window, through
//! winit (X11 or Wayland, whichever the session has) and softbuffer (a
//! plain CPU framebuffer per window). Both are implementation details:
//! nothing here decides what a Windows window does. It only shows the
//! frames Tequila has already rendered and reports what the user did to
//! them. If winit cannot do something Tequila needs, this crate can drop
//! it without anything above the `DisplayHost` trait noticing.
//!
//! # DPI
//!
//! This display reports the desktop's real DPI (the desktop's scale factor
//! rounded times 96, or `TEQUILA_SCALE` as a multiplier if set) through
//! [`DisplayHost::dpi`]. A DPI-aware guest reads that and draws at the
//! screen's real resolution itself; this crate is a thin, non-scaling
//! presenter — it creates each surface at exactly the size asked for and
//! shows its frames pixel for pixel, with no bitmap stretching of its own.
//! A guest that is not DPI-aware simply renders at its native (small) size
//! on a HiDPI screen, the same as it would under Wine with the registry's
//! `LogPixels` raised to match; `TEQUILA_SCALE` remains available as a
//! manual way to force such a guest to report (and draw) bigger.
//!
//! winit's event loop wants a thread of its own, and guest threads must
//! never block on it, so it runs on a host thread this display starts. The
//! trait's methods send it commands through an [`EventLoopProxy`], and the
//! window events it receives go to the event handler from that thread.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;

use tequila_host::{
    DisplayError, DisplayEvent, DisplayHost, EventHandler, Frame, Key, PointerButton, SurfaceId,
    SurfaceRect, SurfaceSpec,
};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::scancode::PhysicalKeyExtScancode;
use winit::platform::x11::{EventLoopBuilderExtX11, WindowAttributesExtX11};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowAttributes, WindowId};
use x11rb::connection::Connection as X11Connection;
use x11rb::protocol::render::{ConnectionExt as RenderConnectionExt, PictOp, PictType};
use x11rb::protocol::shape::{ConnectionExt as ShapeConnectionExt, SK, SO};
use x11rb::protocol::xproto::{
    AtomEnum, ClipOrdering, ConfigureWindowAux, ConnectionExt as XprotoConnectionExt, ImageFormat,
    PropMode, Rectangle, StackMode, Window as X11Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as X11WrapperConnectionExt;

/// The whole-number DPI multiplier for a desktop scale factor: rounded, and
/// never less than 1 (a factor of 1.5 gives 2, 1.25 gives 1). `TEQUILA_SCALE`
/// overrides what the desktop says, for a display that reports it wrongly or
/// a person who wants a different DPI reported to the guest.
fn scale_for(factor: f64) -> u32 {
    if let Some(forced) = std::env::var("TEQUILA_SCALE")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|s| (1..=16).contains(s))
    {
        return forced;
    }
    if factor.is_finite() {
        (factor.round() as u32).clamp(1, 16)
    } else {
        1
    }
}

/// Copies a BGRA8 frame of `fw` by `fh` pixels into `out`, a `width` by
/// `height` buffer of `0x00RRGGBB` pixels, pixel for pixel. What the frame
/// does not cover, or what does not fit, is left as it is.
fn copy_into(out: &mut [u32], width: usize, height: usize, frame: &[u32], fw: usize, fh: usize) {
    let (cols, rows) = (fw.min(width), fh.min(height));
    for y in 0..rows {
        let source = y * fw;
        let row = &mut out[y * width..y * width + cols];
        for (x, pixel) in row.iter_mut().enumerate() {
            // ARGB words are 0xAARRGGBB; softbuffer wants 0x00RRGGBB.
            *pixel = frame[source + x] & 0x00FF_FFFF;
        }
    }
}

/// Scales the last complete frame to cover a newly resized window while the
/// guest is still painting at its new size. This keeps resize/maximize from
/// exposing the freshly allocated (black) area between host resize and the
/// guest's next present.
fn scale_into(out: &mut [u32], width: usize, height: usize, frame: &[u32], fw: usize, fh: usize) {
    if width == 0 || height == 0 || fw == 0 || fh == 0 || frame.len() < fw.saturating_mul(fh) {
        return;
    }
    for y in 0..height {
        let source_y = y * fh / height;
        let source_row = source_y * fw;
        let destination_row = y * width;
        for x in 0..width {
            let source_x = x * fw / width;
            out[destination_row + x] = frame[source_row + source_x] & 0x00FF_FFFF;
        }
    }
}

/// What the display asks its event-loop thread to do.
enum Command {
    Create(u64, SurfaceSpec),
    Destroy(u64),
    Resize(u64, u32, u32),
    Move(u64, i32, i32),
    Title(u64, String),
    Visible(u64, bool),
    Focus(u64),
    Region(u64, Option<Vec<SurfaceRect>>),
    /// A frame to show: its size and ARGB pixels.
    Present(u64, u32, u32, Vec<u32>),
    Shutdown,
}

pub struct LinuxDisplay {
    proxy: Mutex<EventLoopProxy<Command>>,
    screen: (u32, u32),
    dpi: u32,
    next: AtomicU64,
    handler: Arc<Mutex<Option<EventHandler>>>,
    recycled_pixels: Arc<Mutex<Vec<Vec<u32>>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl LinuxDisplay {
    /// Connects to the session's display (`WAYLAND_DISPLAY` or `DISPLAY`)
    /// and starts the event-loop thread. Fails if there is no display to
    /// connect to.
    pub fn new() -> Result<Self, DisplayError> {
        let handler: Arc<Mutex<Option<EventHandler>>> = Arc::default();
        let recycled_pixels: Arc<Mutex<Vec<Vec<u32>>>> = Arc::default();
        let (ready_tx, ready_rx) = mpsc::channel();
        let for_loop = handler.clone();
        let recycled_for_loop = recycled_pixels.clone();
        let thread = std::thread::Builder::new()
            .name("tequila-display".into())
            .spawn(move || run_loop(ready_tx, for_loop, recycled_for_loop))
            .map_err(|e| DisplayError::Host(e.to_string()))?;
        let (proxy, screen, dpi) = ready_rx
            .recv()
            .map_err(|_| DisplayError::Host("the display thread ended".into()))??;
        Ok(Self {
            proxy: Mutex::new(proxy),
            screen,
            dpi,
            next: AtomicU64::new(0),
            handler,
            recycled_pixels,
            thread: Mutex::new(Some(thread)),
        })
    }

    fn send(&self, command: Command) -> Result<(), DisplayError> {
        self.proxy
            .lock()
            .expect("proxy mutex")
            .send_event(command)
            .map_err(|_| DisplayError::Host("the display is closed".into()))
    }
}

impl Drop for LinuxDisplay {
    fn drop(&mut self) {
        let _ = self.send(Command::Shutdown);
        if let Some(thread) = self.thread.lock().expect("thread mutex").take() {
            let _ = thread.join();
        }
    }
}

impl DisplayHost for LinuxDisplay {
    fn screen_size(&self) -> (u32, u32) {
        self.screen
    }

    fn dpi(&self) -> u32 {
        self.dpi
    }

    fn create_surface(&self, spec: &SurfaceSpec) -> Result<SurfaceId, DisplayError> {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.send(Command::Create(id, spec.clone()))?;
        Ok(SurfaceId(id))
    }

    fn destroy_surface(&self, id: SurfaceId) {
        let _ = self.send(Command::Destroy(id.0));
    }

    fn resize_surface(&self, id: SurfaceId, width: u32, height: u32) -> Result<(), DisplayError> {
        self.send(Command::Resize(id.0, width, height))
    }

    fn set_title(&self, id: SurfaceId, title: &str) -> Result<(), DisplayError> {
        self.send(Command::Title(id.0, title.to_string()))
    }

    fn set_visible(&self, id: SurfaceId, visible: bool) -> Result<(), DisplayError> {
        self.send(Command::Visible(id.0, visible))
    }

    fn move_surface(&self, id: SurfaceId, x: i32, y: i32) -> Result<(), DisplayError> {
        self.send(Command::Move(id.0, x, y))
    }

    fn focus_surface(&self, id: SurfaceId) -> Result<(), DisplayError> {
        self.send(Command::Focus(id.0))
    }

    fn set_surface_region(
        &self,
        id: SurfaceId,
        region: Option<Vec<SurfaceRect>>,
    ) -> Result<(), DisplayError> {
        self.send(Command::Region(id.0, region))
    }

    fn set_event_handler(&self, handler: EventHandler) {
        *self.handler.lock().expect("handler mutex") = Some(handler);
    }

    fn present(&self, id: SurfaceId, frame: Frame<'_>) -> Result<(), DisplayError> {
        if frame.pixels.len() != frame.width as usize * frame.height as usize * 4 {
            return Err(DisplayError::BadFrame);
        }
        let pixels = frame
            .pixels
            .chunks_exact(4)
            .map(|pixel| u32::from_le_bytes(pixel.try_into().expect("four-byte pixel")))
            .collect();
        self.send(Command::Present(id.0, frame.width, frame.height, pixels))
    }

    fn present_pixels(
        &self,
        id: SurfaceId,
        width: u32,
        height: u32,
        pixels: Vec<u32>,
    ) -> Result<(), DisplayError> {
        if pixels.len() != width as usize * height as usize {
            return Err(DisplayError::BadFrame);
        }
        self.send(Command::Present(id.0, width, height, pixels))
    }

    fn take_recycled_pixels(&self, len: usize) -> Option<Vec<u32>> {
        let mut buffers = self.recycled_pixels.lock().expect("recycled pixel mutex");
        let index = buffers.iter().position(|pixels| pixels.len() == len)?;
        Some(buffers.swap_remove(index))
    }
}

type Ready = mpsc::Sender<Result<(EventLoopProxy<Command>, (u32, u32), u32), DisplayError>>;

/// The event-loop thread: builds the loop, reports back, and runs until
/// told to shut down.
fn run_loop(
    ready: Ready,
    handler: Arc<Mutex<Option<EventHandler>>>,
    recycled_pixels: Arc<Mutex<Vec<Vec<u32>>>>,
) {
    let event_loop = match EventLoop::<Command>::with_user_event()
        .with_any_thread(true)
        .build()
    {
        Ok(l) => l,
        Err(e) => {
            let _ = ready.send(Err(DisplayError::Host(e.to_string())));
            return;
        }
    };
    let proxy = event_loop.create_proxy();
    let mut app = App {
        ready: Some((ready, proxy)),
        windows: HashMap::new(),
        ids: HashMap::new(),
        handler,
        recycled_pixels,
    };
    let _ = event_loop.run_app(&mut app);
}

/// One surface: its window, the framebuffer behind it, and the last frame
/// presented, which it shows again whenever the window needs redrawing.
struct Surface {
    window: Arc<Window>,
    buffer: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    frame: Option<(u32, u32, Vec<u32>)>,
    x11: Option<X11Surface>,
    region: Option<Vec<SurfaceRect>>,
    /// When this surface's focus last changed, to filter out the phantom
    /// key event some host window managers/compositors deliver right along
    /// with a focus change (observed on this project's own dev X11 session:
    /// an F2 press-then-release arriving within 1-2ms of every single
    /// `Focused` transition, confirmed with a minimal winit-only probe with
    /// no Tequila code involved at all, so it is a host/winit quirk, not
    /// anything guest- or Tequila-side). No real keystroke follows a focus
    /// change this fast, so a key event within [`FOCUS_KEY_GUARD`] of the
    /// last focus change is dropped rather than delivered to the guest.
    last_focus_change: Option<std::time::Instant>,
    /// Whether each mouse button (left, right, middle) is currently held, so
    /// a duplicate press/release from the host can be dropped. X11 delivers a
    /// second `ButtonRelease` for a click that maps a popup under the cursor
    /// (the implicit press-grab window plus the new popup both report it), and
    /// a button cannot change to a state it is already in, so an event that
    /// does not flip the tracked state is a host artifact, not a real click.
    buttons_down: [bool; 3],
}

struct X11Surface {
    connection: RustConnection,
    window: X11Window,
    transparent: bool,
    visual_format: Option<u32>,
    argb_format: Option<u32>,
}

/// Raises an X11 window to the top of the stacking order. A direct
/// `ConfigureWindow` stacking request is honored by the window manager even
/// when its focus-stealing prevention would demote winit's `focus_window`
/// (`_NET_ACTIVE_WINDOW`) to a mere taskbar highlight -- which is why newly
/// shown RootsMagic windows and dialogs were appearing behind their parent.
fn raise_x11(surface: &X11Surface) {
    let _ = surface.connection.configure_window(
        surface.window,
        &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
    );
    let _ = surface.connection.flush();
}

/// Presents a transparent ARGB frame through XRender. softbuffer's
/// framebuffer is RGB-only, so its normal presentation path discards the
/// guest's per-pixel alpha; an X Shape mask can only approximate that
/// transparency. Uploading the original ARGB pixels to a depth-32 pixmap
/// preserves both translucent edges and holes in layered popup windows.
fn present_argb_x11(
    surface: &X11Surface,
    width: usize,
    height: usize,
    frame_width: usize,
    frame: &[u32],
    force_opaque: bool,
) -> bool {
    if width == 0 || height == 0 || width > u16::MAX as usize || height > u16::MAX as usize {
        return false;
    }
    let (Some(visual_format), Some(argb_format)) = (surface.visual_format, surface.argb_format)
    else {
        return false;
    };
    let connection = &surface.connection;
    let (Ok(pixmap), Ok(gc), Ok(source), Ok(destination)) = (
        connection.generate_id(),
        connection.generate_id(),
        connection.generate_id(),
        connection.generate_id(),
    ) else {
        return false;
    };
    if connection
        .create_pixmap(32, pixmap, surface.window, width as u16, height as u16)
        .is_ok_and(|cookie| cookie.check().is_ok())
        == false
    {
        return false;
    }
    if connection
        .create_gc(gc, pixmap, &Default::default())
        .is_ok_and(|cookie| cookie.check().is_ok())
        == false
    {
        let _ = connection.free_pixmap(pixmap);
        return false;
    }

    let row_bytes = width.saturating_mul(4);
    let max_bytes = usize::from(connection.setup().maximum_request_length).saturating_mul(4);
    if row_bytes > max_bytes.saturating_sub(64) {
        let _ = connection.free_gc(gc);
        let _ = connection.free_pixmap(pixmap);
        return false;
    }
    let rows_per_request = max_bytes
        .saturating_sub(64)
        .checked_div(row_bytes)
        .unwrap_or(0)
        .max(1);
    let mut ok = width <= frame_width && height.saturating_mul(frame_width) <= frame.len();
    if !ok {
        let _ = connection.free_gc(gc);
        let _ = connection.free_pixmap(pixmap);
        return false;
    }
    let mut bytes = Vec::with_capacity(row_bytes.saturating_mul(rows_per_request.min(height)));
    for first_row in (0..height).step_by(rows_per_request) {
        let rows = rows_per_request.min(height - first_row);
        bytes.clear();
        for row in first_row..first_row + rows {
            for pixel in &frame[row * frame_width..row * frame_width + width] {
                let pixel = if force_opaque {
                    pixel | 0xff00_0000
                } else {
                    *pixel
                };
                let encoded = if connection.setup().image_byte_order
                    == x11rb::protocol::xproto::ImageOrder::LSB_FIRST
                {
                    pixel.to_le_bytes()
                } else {
                    pixel.to_be_bytes()
                };
                bytes.extend_from_slice(&encoded);
            }
        }
        if connection
            .put_image(
                ImageFormat::Z_PIXMAP,
                pixmap,
                gc,
                width as u16,
                rows as u16,
                0,
                first_row as i16,
                0,
                32,
                &bytes,
            )
            .is_ok_and(|cookie| cookie.check().is_ok())
            == false
        {
            ok = false;
            break;
        }
    }
    let mut source_created = false;
    let mut destination_created = false;
    if ok {
        source_created = connection
            .render_create_picture(source, pixmap, argb_format, &Default::default())
            .is_ok_and(|cookie| cookie.check().is_ok());
        ok = source_created;
    }
    if ok {
        destination_created = connection
            .render_create_picture(
                destination,
                surface.window,
                visual_format,
                &Default::default(),
            )
            .is_ok_and(|cookie| cookie.check().is_ok());
        ok = destination_created;
    }
    if ok {
        ok = connection
            .render_composite(
                PictOp::SRC,
                source,
                0u32,
                destination,
                0,
                0,
                0,
                0,
                0,
                0,
                width as u16,
                height as u16,
            )
            .is_ok_and(|cookie| cookie.check().is_ok());
    }
    if destination_created {
        let _ = connection.render_free_picture(destination);
    }
    if source_created {
        let _ = connection.render_free_picture(source);
    }
    let _ = connection.free_gc(gc);
    let _ = connection.free_pixmap(pixmap);
    let _ = connection.flush();
    ok
}

/// Retains a useful transparent-window fallback when the X server has no
/// ARGB visual or Render extension.
fn apply_alpha_shape(
    surface: &X11Surface,
    width: usize,
    height: usize,
    frame_width: usize,
    frame: &[u32],
) {
    let mut rectangles = Vec::with_capacity(height);
    for y in 0..height {
        let row = &frame[y * frame_width..y * frame_width + width];
        let mut x = 0;
        while x < width {
            let Some(start) = row[x..].iter().position(|pixel| pixel >> 24 != 0) else {
                break;
            };
            x += start;
            let length = row[x..]
                .iter()
                .position(|pixel| pixel >> 24 == 0)
                .unwrap_or(width - x);
            rectangles.push(Rectangle {
                x: x as i16,
                y: y as i16,
                width: length.min(u16::MAX as usize) as u16,
                height: 1,
            });
            x += length;
        }
    }
    let _ = surface.connection.shape_rectangles(
        SO::SET,
        SK::BOUNDING,
        ClipOrdering::UNSORTED,
        surface.window,
        0,
        0,
        &rectangles,
    );
    let _ = surface.connection.flush();
}

/// Layered Windows can leave unusable alpha values around a black exterior.
/// Preserve black glyphs inside the popup by using each row's outermost
/// nonblack pixels as the window shape.
fn apply_black_exterior_shape(
    surface: &X11Surface,
    width: usize,
    height: usize,
    frame_width: usize,
    frame: &[u32],
) -> bool {
    if width == 0
        || height == 0
        || width > frame_width
        || height.saturating_mul(frame_width) > frame.len()
    {
        return false;
    }
    let black = |x: usize, y: usize| frame[y * frame_width + x] & 0x00ff_ffff == 0;
    if !black(0, 0)
        || !black(width - 1, 0)
        || !black(0, height - 1)
        || !black(width - 1, height - 1)
    {
        return false;
    }

    let mut rectangles = Vec::with_capacity(height);
    for y in 0..height {
        let row = &frame[y * frame_width..y * frame_width + width];
        let Some(left) = row.iter().position(|pixel| pixel & 0x00ff_ffff != 0) else {
            continue;
        };
        let right = row
            .iter()
            .rposition(|pixel| pixel & 0x00ff_ffff != 0)
            .expect("row has a nonblack pixel")
            + 1;
        rectangles.push(Rectangle {
            x: left as i16,
            y: y as i16,
            width: (right - left).min(u16::MAX as usize) as u16,
            height: 1,
        });
    }
    let applied = surface
        .connection
        .shape_rectangles(
            SO::SET,
            SK::BOUNDING,
            ClipOrdering::UNSORTED,
            surface.window,
            0,
            0,
            &rectangles,
        )
        .is_ok_and(|cookie| cookie.check().is_ok());
    let _ = surface.connection.flush();
    applied
}

fn apply_region_shape(
    surface: &X11Surface,
    region: Option<&[SurfaceRect]>,
    width: usize,
    height: usize,
) {
    let full = [(0, 0, width as i32, height as i32)];
    let region = region.unwrap_or(&full);
    let rectangles: Vec<_> = region
        .iter()
        .filter_map(|&(left, top, right, bottom)| {
            let left = left.max(0) as usize;
            let top = top.max(0) as usize;
            let right = (right.max(0) as usize).min(width);
            let bottom = (bottom.max(0) as usize).min(height);
            (left < right && top < bottom && left <= i16::MAX as usize && top <= i16::MAX as usize)
                .then_some(Rectangle {
                    x: left as i16,
                    y: top as i16,
                    width: (right - left).min(u16::MAX as usize) as u16,
                    height: (bottom - top).min(u16::MAX as usize) as u16,
                })
        })
        .collect();
    let _ = surface
        .connection
        .shape_rectangles(
            SO::SET,
            SK::BOUNDING,
            ClipOrdering::UNSORTED,
            surface.window,
            0,
            0,
            &rectangles,
        )
        .map_err(|error| error.to_string())
        .and_then(|cookie| cookie.check().map_err(|error| error.to_string()));
    let _ = surface.connection.flush();
}

/// How long after a focus change to distrust a key event (see
/// [`Surface::last_focus_change`]). Generous relative to the observed 1-2ms
/// phantom-key gap, nowhere close to plausible human reaction time.
const FOCUS_KEY_GUARD: std::time::Duration = std::time::Duration::from_millis(50);

struct App {
    /// Until the loop is running: where to report that it is.
    ready: Option<(Ready, EventLoopProxy<Command>)>,
    windows: HashMap<u64, Surface>,
    ids: HashMap<WindowId, u64>,
    handler: Arc<Mutex<Option<EventHandler>>>,
    recycled_pixels: Arc<Mutex<Vec<Vec<u32>>>>,
}

impl App {
    fn report(&self, id: u64, event: DisplayEvent) {
        let handler = self.handler.lock().expect("handler mutex").clone();
        if let Some(handler) = handler {
            handler(SurfaceId(id), event);
        }
    }

    fn create(&mut self, event_loop: &ActiveEventLoop, id: u64, spec: SurfaceSpec) {
        let attributes = WindowAttributes::default()
            .with_title(spec.title)
            .with_inner_size(PhysicalSize::new(spec.width.max(1), spec.height.max(1)))
            .with_position(PhysicalPosition::new(spec.x, spec.y))
            .with_decorations(spec.decorations)
            // X11's ARGB visual path under Cinnamon drops parts of these
            // layered surfaces during desktop composition. Keep the RGB
            // frame opaque and apply its outline with X Shape instead.
            .with_transparent(false)
            // A popup the guest shows without activating it (WS_EX_NOACTIVATE)
            // must not take the host focus, or the owner form deactivates and
            // the popup is torn down before it can be used. `with_active` alone
            // does not stop the X11 window manager from focusing the mapped
            // window, so such a popup is also made override-redirect: like a
            // native menu/tooltip it bypasses the WM entirely, so it is never
            // focused, decorated or repositioned. Tequila already places and
            // stacks these surfaces itself.
            .with_active(spec.active)
            .with_override_redirect(!spec.active)
            .with_visible(spec.visible);
        let Ok(window) = event_loop.create_window(attributes) else {
            return; // no window: this surface's commands will find nothing
        };
        let window = Arc::new(window);
        let x11 = window
            .window_handle()
            .ok()
            .and_then(|handle| match handle.as_raw() {
                RawWindowHandle::Xlib(handle) => {
                    Some((handle.window as X11Window, handle.visual_id as u32))
                }
                _ => None,
            })
            .and_then(|(xid, visual_id)| {
                let (connection, screen_num) = RustConnection::connect(None).ok()?;
                let formats = if spec.transparent {
                    connection
                        .render_query_pict_formats()
                        .ok()
                        .and_then(|cookie| cookie.reply().ok())
                } else {
                    None
                };
                let visual_format = formats.as_ref().and_then(|formats| {
                    formats
                        .screens
                        .get(screen_num)?
                        .depths
                        .iter()
                        .flat_map(|depth| &depth.visuals)
                        .find(|visual| visual.visual == visual_id)
                        .map(|visual| visual.format)
                });
                let argb_format = formats.as_ref().and_then(|formats| {
                    formats
                        .formats
                        .iter()
                        .find(|format| {
                            format.type_ == PictType::DIRECT
                                && format.depth == 32
                                && format.direct.red_shift == 16
                                && format.direct.red_mask == 0xff
                                && format.direct.green_shift == 8
                                && format.direct.green_mask == 0xff
                                && format.direct.blue_shift == 0
                                && format.direct.blue_mask == 0xff
                                && format.direct.alpha_shift == 24
                                && format.direct.alpha_mask == 0xff
                        })
                        .map(|format| format.id)
                });
                Some(X11Surface {
                    connection,
                    window: xid,
                    transparent: spec.transparent,
                    visual_format,
                    argb_format,
                })
            });
        if let (Some(owner), Some(surface)) = (spec.owner, x11.as_ref()) {
            if let Some(owner_window) = self
                .windows
                .get(&owner.0)
                .and_then(|owner_surface| owner_surface.x11.as_ref())
                .map(|owner_surface| owner_surface.window)
            {
                if let Ok(cookie) = surface.connection.intern_atom(false, b"WM_TRANSIENT_FOR") {
                    if let Ok(reply) = cookie.reply() {
                        let _ = surface.connection.change_property32(
                            PropMode::REPLACE,
                            surface.window,
                            reply.atom,
                            AtomEnum::WINDOW,
                            &[owner_window],
                        );
                        let _ = surface.connection.flush();
                    }
                }
            }
        }
        let Ok(context) = softbuffer::Context::new(window.clone()) else {
            return;
        };
        let Ok(buffer) = softbuffer::Surface::new(&context, window.clone()) else {
            return;
        };
        self.ids.insert(window.id(), id);
        self.windows.insert(
            id,
            Surface {
                window,
                buffer,
                frame: None,
                x11,
                region: None,
                last_focus_change: None,
                buttons_down: [false; 3],
            },
        );
    }

    /// Shows the last complete frame. During a resize, scale it to cover the
    /// new size until the guest presents its freshly rendered frame.
    fn redraw(&mut self, id: u64) {
        let Some(s) = self.windows.get_mut(&id) else {
            return;
        };
        let size = s.window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        if s.buffer.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buffer) = s.buffer.buffer_mut() else {
            return;
        };
        buffer.fill(0);
        if let Some((fw, fh, pixels)) = &s.frame {
            let (width, height, fw, fh) = (
                size.width as usize,
                size.height as usize,
                *fw as usize,
                *fh as usize,
            );
            if width == fw && height == fh {
                copy_into(&mut buffer, width, height, pixels, fw, fh);
            } else {
                scale_into(&mut buffer, width, height, pixels, fw, fh);
            }
        }
        let _ = buffer.present();
        let black_exterior = if let (Some(x11), Some((fw, fh, pixels))) = (&s.x11, &s.frame) {
            x11.transparent
                && s.region.is_none()
                && apply_black_exterior_shape(
                    x11,
                    (*fw).min(size.width) as usize,
                    (*fh).min(size.height) as usize,
                    *fw as usize,
                    pixels,
                )
        } else {
            false
        };
        let argb_presented = if let (Some(x11), Some((fw, fh, pixels))) = (&s.x11, &s.frame) {
            if !x11.transparent {
                false
            } else {
                let width = (*fw).min(size.width).min(u16::MAX as u32) as usize;
                let height = (*fh).min(size.height).min(u16::MAX as u32) as usize;
                present_argb_x11(x11, width, height, *fw as usize, pixels, black_exterior)
            }
        } else {
            false
        };
        if let Some(x11) = &s.x11 {
            if let Some(region) = &s.region {
                apply_region_shape(x11, Some(region), size.width as usize, size.height as usize);
            } else if x11.transparent && !black_exterior {
                if let Some((fw, fh, pixels)) = &s.frame {
                    let width = (*fw).min(size.width) as usize;
                    let height = (*fh).min(size.height) as usize;
                    if !argb_presented {
                        apply_alpha_shape(x11, width, height, *fw as usize, pixels);
                    }
                }
            }
        }
    }
}

impl ApplicationHandler<Command> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Some((ready, proxy)) = self.ready.take() {
            let monitor = event_loop
                .primary_monitor()
                .or_else(|| event_loop.available_monitors().next());
            let scale = monitor.as_ref().map_or(1, |m| scale_for(m.scale_factor()));
            // The screen as the program sees it: its real physical pixels.
            let screen = monitor
                .map(|m| (m.size().width, m.size().height))
                .unwrap_or((1024, 768));
            let _ = ready.send(Ok((proxy, screen, 96 * scale)));
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, command: Command) {
        match command {
            Command::Create(id, spec) => self.create(event_loop, id, spec),
            Command::Destroy(id) => {
                if let Some(s) = self.windows.remove(&id) {
                    self.ids.remove(&s.window.id());
                }
            }
            Command::Resize(id, w, h) => {
                if let Some(s) = self.windows.get(&id) {
                    let _ = s
                        .window
                        .request_inner_size(PhysicalSize::new(w.max(1), h.max(1)));
                }
            }
            Command::Move(id, x, y) => {
                if let Some(s) = self.windows.get(&id) {
                    s.window.set_outer_position(PhysicalPosition::new(x, y));
                }
            }
            Command::Title(id, title) => {
                if let Some(s) = self.windows.get(&id) {
                    s.window.set_title(&title);
                }
            }
            Command::Visible(id, visible) => {
                if let Some(s) = self.windows.get(&id) {
                    s.window.set_visible(visible);
                    // Showing a top-level window should bring it forward;
                    // raise it explicitly (see `raise_x11`).
                    if visible {
                        if let Some(x11) = &s.x11 {
                            raise_x11(x11);
                        }
                    }
                }
            }
            Command::Focus(id) => {
                if let Some(s) = self.windows.get(&id) {
                    s.window.focus_window();
                    if let Some(x11) = &s.x11 {
                        raise_x11(x11);
                    }
                }
            }
            Command::Region(id, region) => {
                if let Some(s) = self.windows.get_mut(&id) {
                    s.region = region;
                    if let Some(x11) = &s.x11 {
                        let size = s.window.inner_size();
                        apply_region_shape(
                            x11,
                            s.region.as_deref(),
                            size.width as usize,
                            size.height as usize,
                        );
                    }
                    s.window.request_redraw();
                }
            }
            Command::Present(id, w, h, pixels) => {
                if let Some(s) = self.windows.get_mut(&id) {
                    if let Some((old_w, old_h, old_pixels)) = s.frame.take() {
                        if old_w == w && old_h == h {
                            let mut buffers =
                                self.recycled_pixels.lock().expect("recycled pixel mutex");
                            if buffers.len() < 2 {
                                buffers.push(old_pixels);
                            }
                        }
                    }
                    s.frame = Some((w, h, pixels));
                    s.window.request_redraw();
                }
            }
            Command::Shutdown => event_loop.exit(),
        }
    }

    fn window_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        window: WindowId,
        event: WindowEvent,
    ) {
        let Some(&id) = self.ids.get(&window) else {
            return;
        };
        match event {
            WindowEvent::RedrawRequested => self.redraw(id),
            WindowEvent::CloseRequested => self.report(id, DisplayEvent::CloseRequested),
            WindowEvent::Resized(size) => {
                // A maximize or tiled resize by the window manager changes the
                // window's position as well as its size, but X11/winit may not
                // emit a separate `Moved`. Report the current position first so
                // the guest's window origin tracks the host before the size
                // change is applied; without it, popups the guest places in
                // screen coordinates land offset by the stale origin.
                if let Some(at) = self
                    .windows
                    .get(&id)
                    .and_then(|s| s.window.inner_position().ok())
                {
                    self.report(id, DisplayEvent::Moved { x: at.x, y: at.y });
                }
                self.report(
                    id,
                    DisplayEvent::Resized {
                        width: size.width,
                        height: size.height,
                    },
                );
                if let Some(s) = self.windows.get(&id) {
                    s.window.request_redraw();
                }
            }
            WindowEvent::Focused(focused) => {
                if let Some(s) = self.windows.get_mut(&id) {
                    s.last_focus_change = Some(std::time::Instant::now());
                }
                self.report(id, DisplayEvent::Focus { focused });
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let guarded = self.windows.get(&id).is_some_and(|s| {
                    s.last_focus_change
                        .is_some_and(|t| t.elapsed() < FOCUS_KEY_GUARD)
                });
                if guarded {
                    return;
                }
                let key = key_of(event.physical_key);
                self.report(
                    id,
                    DisplayEvent::Key {
                        key,
                        scancode: scancode_of(event.physical_key, key),
                        pressed: event.state == ElementState::Pressed,
                        text: event.text.as_ref().and_then(|t| t.chars().next()),
                    },
                );
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.report(
                    id,
                    DisplayEvent::PointerMoved {
                        x: position.x.floor() as i32,
                        y: position.y.floor() as i32,
                    },
                );
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let (button, slot) = match button {
                    MouseButton::Left => (PointerButton::Left, 0),
                    MouseButton::Right => (PointerButton::Right, 1),
                    MouseButton::Middle => (PointerButton::Middle, 2),
                    _ => return,
                };
                let pressed = state == ElementState::Pressed;
                // Drop a host event that does not change the button's state: a
                // real click always flips it, so a repeat (e.g. X11's duplicate
                // ButtonRelease when a popup maps under the cursor) is spurious
                // and, delivered to the guest, reads as an extra click that
                // dismisses the popup the first release just opened.
                if let Some(s) = self.windows.get_mut(&id) {
                    if s.buttons_down[slot] == pressed {
                        return;
                    }
                    s.buttons_down[slot] = pressed;
                }
                self.report(id, DisplayEvent::PointerButton { button, pressed });
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let delta = match delta {
                    MouseScrollDelta::LineDelta(_, y) => (y * 120.0) as i32,
                    MouseScrollDelta::PixelDelta(p) => p.y as i32, // no notches: pixels as-is
                };
                if delta != 0 {
                    self.report(id, DisplayEvent::Wheel { delta });
                }
            }
            WindowEvent::Moved(outer) => {
                let at = self
                    .windows
                    .get(&id)
                    .and_then(|s| s.window.inner_position().ok())
                    .unwrap_or(outer);
                self.report(id, DisplayEvent::Moved { x: at.x, y: at.y });
            }
            // The window went to a monitor of another scale, or the desktop's
            // setting changed. Tequila does not model a live DPI change (the
            // guest was already told the DPI it has; reporting a new one
            // mid-session has no path to reach it), so just keep showing the
            // window at its current size and content.
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(s) = self.windows.get(&id) {
                    s.window.request_redraw();
                }
            }
            _ => {}
        }
    }
}

/// winit's key, as the host API names it.
fn key_of(key: PhysicalKey) -> Key {
    let PhysicalKey::Code(code) = key else {
        return Key::Other;
    };
    use KeyCode::*;
    let letters = [
        (KeyA, 'A'),
        (KeyB, 'B'),
        (KeyC, 'C'),
        (KeyD, 'D'),
        (KeyE, 'E'),
        (KeyF, 'F'),
        (KeyG, 'G'),
        (KeyH, 'H'),
        (KeyI, 'I'),
        (KeyJ, 'J'),
        (KeyK, 'K'),
        (KeyL, 'L'),
        (KeyM, 'M'),
        (KeyN, 'N'),
        (KeyO, 'O'),
        (KeyP, 'P'),
        (KeyQ, 'Q'),
        (KeyR, 'R'),
        (KeyS, 'S'),
        (KeyT, 'T'),
        (KeyU, 'U'),
        (KeyV, 'V'),
        (KeyW, 'W'),
        (KeyX, 'X'),
        (KeyY, 'Y'),
        (KeyZ, 'Z'),
    ];
    if let Some((_, c)) = letters.iter().find(|(k, _)| *k == code) {
        return Key::Letter(*c);
    }
    let digits = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    if let Some(d) = digits.iter().position(|k| *k == code) {
        return Key::Digit(d as u8);
    }
    let numpad = [
        Numpad0, Numpad1, Numpad2, Numpad3, Numpad4, Numpad5, Numpad6, Numpad7, Numpad8, Numpad9,
    ];
    if let Some(d) = numpad.iter().position(|k| *k == code) {
        return Key::Numpad(d as u8);
    }
    let functions = [
        F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17, F18, F19, F20,
        F21, F22, F23, F24,
    ];
    if let Some(f) = functions.iter().position(|k| *k == code) {
        return Key::Function(f as u8 + 1);
    }
    match code {
        Enter | NumpadEnter => Key::Enter,
        Escape => Key::Escape,
        Backspace => Key::Backspace,
        Tab => Key::Tab,
        Space => Key::Space,
        ArrowLeft => Key::Left,
        ArrowUp => Key::Up,
        ArrowRight => Key::Right,
        ArrowDown => Key::Down,
        Insert => Key::Insert,
        Delete => Key::Delete,
        Home => Key::Home,
        End => Key::End,
        PageUp => Key::PageUp,
        PageDown => Key::PageDown,
        CapsLock => Key::CapsLock,
        ShiftLeft | ShiftRight => Key::Shift,
        ControlLeft | ControlRight => Key::Control,
        AltLeft | AltRight => Key::Alt,
        Semicolon => Key::Semicolon,
        Equal => Key::Equal,
        Comma => Key::Comma,
        Minus => Key::Minus,
        Period => Key::Period,
        Slash => Key::Slash,
        Backquote => Key::Backquote,
        BracketLeft => Key::BracketLeft,
        Backslash => Key::Backslash,
        BracketRight => Key::BracketRight,
        Quote => Key::Quote,
        _ => Key::Other,
    }
}

/// The PC (set 1) scan code: Linux's key numbers are the same for the main
/// keyboard, and the navigation keys are the `E0`-prefixed ones.
fn scancode_of(physical: PhysicalKey, key: Key) -> u32 {
    let extended = |code: u32| code | 0x100;
    match key {
        Key::Up => extended(0x48),
        Key::Down => extended(0x50),
        Key::Left => extended(0x4B),
        Key::Right => extended(0x4D),
        Key::Insert => extended(0x52),
        Key::Delete => extended(0x53),
        Key::Home => extended(0x47),
        Key::End => extended(0x4F),
        Key::PageUp => extended(0x49),
        Key::PageDown => extended(0x51),
        _ => match physical.to_scancode() {
            Some(code) if code < 0x59 => code,
            _ => 0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_is_the_desktops_factor_rounded_and_at_least_one() {
        // (TEQUILA_SCALE is not set in the tests' environment.)
        assert_eq!(scale_for(1.0), 1);
        assert_eq!(scale_for(1.25), 1);
        assert_eq!(scale_for(1.5), 2);
        assert_eq!(scale_for(2.0), 2);
        assert_eq!(scale_for(3.0), 3);
        assert_eq!(scale_for(0.5), 1, "never smaller than the program's pixels");
        assert_eq!(scale_for(f64::NAN), 1);
        assert_eq!(scale_for(1000.0), 16, "and not absurdly large");
    }

    /// A 2x2 frame of four different ARGB pixels (stored as BGRA8 bytes).
    fn frame() -> [u32; 4] {
        [0xFF30_2010, 0xFF31_2111, 0xFF32_2212, 0xFF33_2313]
    }

    #[test]
    fn a_frame_is_copied_pixel_for_pixel() {
        let mut out = vec![0xDEAD; 2 * 2];
        copy_into(&mut out, 2, 2, &frame(), 2, 2);
        assert_eq!(out, [0x0030_2010, 0x0031_2111, 0x0032_2212, 0x0033_2313]);
    }

    #[test]
    fn a_frame_is_clipped_to_the_buffer_and_the_rest_is_left_alone() {
        // A 3 by 3 buffer is wider than the frame's 2 columns and taller than its 2 rows.
        let mut out = vec![0xDEAD; 3 * 3];
        copy_into(&mut out, 3, 3, &frame(), 2, 2);
        assert_eq!(&out[..3], &[0x0030_2010, 0x0031_2111, 0xDEAD]);
        assert_eq!(
            &out[3..6],
            &[0x0032_2212, 0x0033_2313, 0xDEAD],
            "the second buffer row is the frame's second row"
        );
        assert_eq!(out[6], 0xDEAD, "past the frame's last row");
    }
}
