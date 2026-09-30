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
//! # Scaling
//!
//! The program's pixels are *logical* pixels: a window it makes 240 by 260 is
//! 240 by 260 of them, whatever the screen. On a high-resolution desktop that
//! would be a tiny window, so each surface has a whole-number scale (the
//! desktop's scale factor rounded, or `TEQUILA_SCALE` if set): its window is
//! that many times bigger, each pixel of its frames is shown as a square of
//! that many, and everything that crosses this crate in either direction is
//! converted (sizes, positions, the pointer, the screen's size). Nothing
//! above the [`DisplayHost`] trait sees the scale.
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
    SurfaceSpec,
};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::scancode::PhysicalKeyExtScancode;
use winit::platform::x11::EventLoopBuilderExtX11;
use winit::window::{Window, WindowAttributes, WindowId};

/// The whole-number scale for a desktop scale factor: rounded, and never
/// less than 1 (a factor of 1.5 gives 2, 1.25 gives 1). `TEQUILA_SCALE`
/// overrides what the desktop says, for a display that reports it wrongly or
/// a person who wants a different size.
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

/// A length in logical pixels, as physical ones.
fn physical(logical: u32, scale: u32) -> u32 {
    logical.saturating_mul(scale)
}

/// A physical length as logical pixels (at least 1, so a window is never
/// reported as empty).
fn logical(physical: u32, scale: u32) -> u32 {
    (physical / scale.max(1)).max(1)
}

/// Shows a BGRA8 frame of `fw` by `fh` logical pixels in `out`, a
/// `width` by `height` buffer of physical pixels (`0x00RRGGBB`), each pixel
/// of the frame as a `scale` by `scale` square. What the frame does not
/// cover, or what does not fit, is left as it is.
fn scale_into(
    out: &mut [u32],
    width: usize,
    height: usize,
    frame: &[u8],
    fw: usize,
    fh: usize,
    scale: usize,
) {
    let scale = scale.max(1);
    let (cols, rows) = ((fw * scale).min(width), (fh * scale).min(height));
    for y in 0..rows {
        let source = (y / scale) * fw;
        let row = &mut out[y * width..y * width + cols];
        for (x, pixel) in row.iter_mut().enumerate() {
            let at = (source + x / scale) * 4;
            // BGRA8 as 0xAARRGGBB; softbuffer wants 0x00RRGGBB.
            let p = u32::from_le_bytes([frame[at], frame[at + 1], frame[at + 2], frame[at + 3]]);
            *pixel = p & 0x00FF_FFFF;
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
    /// A frame to show: its size and BGRA8 pixels.
    Present(u64, u32, u32, Vec<u8>),
    Shutdown,
}

pub struct LinuxDisplay {
    proxy: Mutex<EventLoopProxy<Command>>,
    screen: (u32, u32),
    next: AtomicU64,
    handler: Arc<Mutex<Option<EventHandler>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl LinuxDisplay {
    /// Connects to the session's display (`WAYLAND_DISPLAY` or `DISPLAY`)
    /// and starts the event-loop thread. Fails if there is no display to
    /// connect to.
    pub fn new() -> Result<Self, DisplayError> {
        let handler: Arc<Mutex<Option<EventHandler>>> = Arc::default();
        let (ready_tx, ready_rx) = mpsc::channel();
        let for_loop = handler.clone();
        let thread = std::thread::Builder::new()
            .name("tequila-display".into())
            .spawn(move || run_loop(ready_tx, for_loop))
            .map_err(|e| DisplayError::Host(e.to_string()))?;
        let (proxy, screen) = ready_rx
            .recv()
            .map_err(|_| DisplayError::Host("the display thread ended".into()))??;
        Ok(Self {
            proxy: Mutex::new(proxy),
            screen,
            next: AtomicU64::new(0),
            handler,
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

    fn set_event_handler(&self, handler: EventHandler) {
        *self.handler.lock().expect("handler mutex") = Some(handler);
    }

    fn present(&self, id: SurfaceId, frame: Frame<'_>) -> Result<(), DisplayError> {
        if frame.pixels.len() != frame.width as usize * frame.height as usize * 4 {
            return Err(DisplayError::BadFrame);
        }
        self.send(Command::Present(
            id.0,
            frame.width,
            frame.height,
            frame.pixels.to_vec(),
        ))
    }
}

type Ready = mpsc::Sender<Result<(EventLoopProxy<Command>, (u32, u32)), DisplayError>>;

/// The event-loop thread: builds the loop, reports back, and runs until
/// told to shut down.
fn run_loop(ready: Ready, handler: Arc<Mutex<Option<EventHandler>>>) {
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
    };
    let _ = event_loop.run_app(&mut app);
}

/// One surface: its window, the framebuffer behind it, and the last frame
/// presented, which it shows again whenever the window needs redrawing.
struct Surface {
    window: Arc<Window>,
    buffer: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    frame: Option<(u32, u32, Vec<u8>)>,
    /// Physical pixels per logical one (see the crate docs).
    scale: u32,
}

struct App {
    /// Until the loop is running: where to report that it is.
    ready: Option<(Ready, EventLoopProxy<Command>)>,
    windows: HashMap<u64, Surface>,
    ids: HashMap<WindowId, u64>,
    handler: Arc<Mutex<Option<EventHandler>>>,
}

impl App {
    fn report(&self, id: u64, event: DisplayEvent) {
        let handler = self.handler.lock().expect("handler mutex").clone();
        if let Some(handler) = handler {
            handler(SurfaceId(id), event);
        }
    }

    fn create(&mut self, event_loop: &ActiveEventLoop, id: u64, spec: SurfaceSpec) {
        // The scale of the monitor it will most likely open on; corrected
        // below if the window turns out to be on another.
        let guess = event_loop
            .primary_monitor()
            .map_or(1, |m| scale_for(m.scale_factor()));
        let attributes = WindowAttributes::default()
            .with_title(spec.title)
            .with_inner_size(PhysicalSize::new(
                physical(spec.width.max(1), guess),
                physical(spec.height.max(1), guess),
            ))
            .with_position(PhysicalPosition::new(
                spec.x * guess as i32,
                spec.y * guess as i32,
            ))
            .with_visible(spec.visible);
        let Ok(window) = event_loop.create_window(attributes) else {
            return; // no window: this surface's commands will find nothing
        };
        let window = Arc::new(window);
        let scale = scale_for(window.scale_factor());
        if scale != guess {
            let _ = window.request_inner_size(PhysicalSize::new(
                physical(spec.width.max(1), scale),
                physical(spec.height.max(1), scale),
            ));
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
                scale,
            },
        );
    }

    /// Shows the surface's last frame, scaled up and clipped or padded with
    /// black to the window's current size.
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
            scale_into(
                &mut buffer,
                size.width as usize,
                size.height as usize,
                pixels,
                *fw as usize,
                *fh as usize,
                s.scale as usize,
            );
        }
        let _ = buffer.present();
    }
}

impl ApplicationHandler<Command> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Some((ready, proxy)) = self.ready.take() {
            let monitor = event_loop
                .primary_monitor()
                .or_else(|| event_loop.available_monitors().next());
            // The screen as the program sees it: in logical pixels.
            let scale = monitor.as_ref().map_or(1, |m| scale_for(m.scale_factor()));
            let screen = monitor
                .map(|m| {
                    (
                        logical(m.size().width, scale),
                        logical(m.size().height, scale),
                    )
                })
                .unwrap_or((1024, 768));
            let _ = ready.send(Ok((proxy, screen)));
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
                    let _ = s.window.request_inner_size(PhysicalSize::new(
                        physical(w.max(1), s.scale),
                        physical(h.max(1), s.scale),
                    ));
                }
            }
            Command::Move(id, x, y) => {
                if let Some(s) = self.windows.get(&id) {
                    let k = s.scale as i32;
                    s.window
                        .set_outer_position(PhysicalPosition::new(x * k, y * k));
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
                }
            }
            Command::Focus(id) => {
                if let Some(s) = self.windows.get(&id) {
                    s.window.focus_window();
                }
            }
            Command::Present(id, w, h, pixels) => {
                if let Some(s) = self.windows.get_mut(&id) {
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
                let scale = self.windows.get(&id).map_or(1, |s| s.scale);
                self.report(
                    id,
                    DisplayEvent::Resized {
                        width: logical(size.width, scale),
                        height: logical(size.height, scale),
                    },
                );
                if let Some(s) = self.windows.get(&id) {
                    s.window.request_redraw();
                }
            }
            WindowEvent::Focused(focused) => self.report(id, DisplayEvent::Focus { focused }),
            WindowEvent::KeyboardInput { event, .. } => {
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
                let scale = f64::from(self.windows.get(&id).map_or(1, |s| s.scale));
                self.report(
                    id,
                    DisplayEvent::PointerMoved {
                        x: (position.x / scale).floor() as i32,
                        y: (position.y / scale).floor() as i32,
                    },
                );
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => PointerButton::Left,
                    MouseButton::Right => PointerButton::Right,
                    MouseButton::Middle => PointerButton::Middle,
                    _ => return,
                };
                let pressed = state == ElementState::Pressed;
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
                let k = self.windows.get(&id).map_or(1, |s| s.scale as i32);
                self.report(
                    id,
                    DisplayEvent::Moved {
                        x: at.x.div_euclid(k),
                        y: at.y.div_euclid(k),
                    },
                );
            }
            // The window went to a monitor of another scale (or the desktop's
            // setting changed): keep the logical size, and show it at the new
            // scale.
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                mut inner_size_writer,
            } => {
                let Some(s) = self.windows.get_mut(&id) else {
                    return;
                };
                let now = s.window.inner_size();
                let (w, h) = (logical(now.width, s.scale), logical(now.height, s.scale));
                s.scale = scale_for(scale_factor);
                let _ = inner_size_writer.request_inner_size(PhysicalSize::new(
                    physical(w, s.scale),
                    physical(h, s.scale),
                ));
                s.window.request_redraw();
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

    #[test]
    fn sizes_convert_both_ways_without_ever_being_empty() {
        assert_eq!((physical(240, 2), physical(260, 2)), (480, 520));
        assert_eq!(
            (logical(480, 2), logical(521, 2)),
            (240, 260),
            "a partial pixel is dropped"
        );
        assert_eq!(logical(1, 2), 1, "a window is never reported as empty");
        assert_eq!(logical(10, 0), 10, "a scale of 0 is treated as 1");
    }

    /// A 2x2 frame of four different colors (BGRA8).
    fn frame() -> Vec<u8> {
        [
            [0x10, 0x20, 0x30, 0xFF], // 0x00302010 after masking
            [0x11, 0x21, 0x31, 0xFF],
            [0x12, 0x22, 0x32, 0xFF],
            [0x13, 0x23, 0x33, 0xFF],
        ]
        .concat()
    }

    #[test]
    fn each_pixel_of_a_frame_becomes_a_square() {
        let (a, b, c, d) = (0x0030_2010, 0x0031_2111, 0x0032_2212, 0x0033_2313);
        let mut out = vec![0xDEAD; 4 * 4];
        scale_into(&mut out, 4, 4, &frame(), 2, 2, 2);
        #[rustfmt::skip]
        let want = [
            a, a, b, b,
            a, a, b, b,
            c, c, d, d,
            c, c, d, d,
        ];
        assert_eq!(out, want);
    }

    #[test]
    fn a_frame_is_clipped_to_the_buffer_and_the_rest_is_left_alone() {
        // A 5 by 3 buffer is wider than the frame's 4 columns and shorter than its 4 rows.
        let mut out = vec![0xDEAD; 5 * 3];
        scale_into(&mut out, 5, 3, &frame(), 2, 2, 2);
        assert_eq!(
            &out[..4],
            &[0x0030_2010, 0x0030_2010, 0x0031_2111, 0x0031_2111]
        );
        assert_eq!(out[4], 0xDEAD, "past the frame's last column");
        assert_eq!(
            out[2 * 5],
            0x0032_2212,
            "the third row is the second frame row"
        );
        // Scale 1 is a plain copy.
        let mut same = vec![0; 4];
        scale_into(&mut same, 2, 2, &frame(), 2, 2, 1);
        assert_eq!(same, [0x0030_2010, 0x0031_2111, 0x0032_2212, 0x0033_2313]);
    }
}
