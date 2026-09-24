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
        let attributes = WindowAttributes::default()
            .with_title(spec.title)
            .with_inner_size(PhysicalSize::new(spec.width.max(1), spec.height.max(1)))
            .with_position(PhysicalPosition::new(spec.x, spec.y))
            .with_visible(spec.visible);
        let Ok(window) = event_loop.create_window(attributes) else {
            return; // no window: this surface's commands will find nothing
        };
        let window = Arc::new(window);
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
            },
        );
    }

    /// Shows the surface's last frame, clipped or padded with black to the
    /// window's current size.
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
            let (cw, ch) = (
                (*fw).min(size.width) as usize,
                (*fh).min(size.height) as usize,
            );
            for y in 0..ch {
                for x in 0..cw {
                    let at = (y * *fw as usize + x) * 4;
                    let p = u32::from_le_bytes([
                        pixels[at],
                        pixels[at + 1],
                        pixels[at + 2],
                        pixels[at + 3],
                    ]);
                    // BGRA8 as 0xAARRGGBB; softbuffer wants 0x00RRGGBB.
                    buffer[y * size.width as usize + x] = p & 0x00FF_FFFF;
                }
            }
        }
        let _ = buffer.present();
    }
}

impl ApplicationHandler<Command> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Some((ready, proxy)) = self.ready.take() {
            let screen = event_loop
                .primary_monitor()
                .or_else(|| event_loop.available_monitors().next())
                .map(|m| (m.size().width, m.size().height))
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
            WindowEvent::CursorMoved { position, .. } => self.report(
                id,
                DisplayEvent::PointerMoved {
                    x: position.x.floor() as i32,
                    y: position.y.floor() as i32,
                },
            ),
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
                self.report(id, DisplayEvent::Moved { x: at.x, y: at.y });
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
