//! Keyboard, mouse, focus and activation (TQ22f).
//!
//! What the display host reports (a key, the pointer, a button, the wheel,
//! focus) becomes the messages Windows would produce: `WM_KEYDOWN` and
//! friends with Windows' `lParam` bit layout, mouse messages addressed to
//! the window under the cursor (or the one that captured the mouse) in its
//! own client coordinates, and `WM_ACTIVATE`/`WM_SETFOCUS`/`WM_KILLFOCUS`
//! as windows gain and lose the focus. `TranslateMessage` turns a key into
//! `WM_CHAR` using the text the host said the key typed, since the host
//! knows the user's keyboard layout and Tequila does not.
//!
//! Keyboard and mouse messages go into a thread's *input* messages, which
//! come after posted messages and before `WM_PAINT`, as on Windows. They are
//! routed when a thread looks at its queue, one host event at a time while
//! earlier input is still unretrieved. That means `SetCapture` in a
//! `WM_LBUTTONDOWN` handler decides where the very next mouse move goes, as
//! it does on Windows.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_host::{DisplayEvent, Host, Key, PointerButton};
use tequila_window::Message;

use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::registry::Registry;

pub const INPUT_FOCUS: &str = "INPUT.FOCUS";
pub const INPUT_ACTIVATE: &str = "INPUT.ACTIVATE";
pub const INPUT_CAPTURE: &str = "INPUT.CAPTURE";
pub const INPUT_KEY_STATE: &str = "INPUT.KEY_STATE";
pub const INPUT_CURSOR: &str = "INPUT.CURSOR";
pub const INPUT_ENABLE: &str = "INPUT.ENABLE";

const USER32: &[&str] = &["user32.dll"];
static NEXT_HOOK_HANDLE: AtomicU64 = AtomicU64::new(0x7000_0000);

pub(super) const WM_ENABLE: u32 = 0x000A;
pub(super) const WM_ACTIVATE: u32 = 0x0006;
pub(super) const WM_SETFOCUS: u32 = 0x0007;
pub(super) const WM_KILLFOCUS: u32 = 0x0008;
pub(super) const WM_KEYDOWN: u32 = 0x0100;
pub(super) const WM_KEYUP: u32 = 0x0101;
pub(super) const WM_CHAR: u32 = 0x0102;
pub(super) const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSKEYUP: u32 = 0x0105;
const WM_SYSCHAR: u32 = 0x0106;
pub(super) const WM_MOUSEMOVE: u32 = 0x0200;
pub(super) const WM_LBUTTONDOWN: u32 = 0x0201;
pub(super) const WM_LBUTTONUP: u32 = 0x0202;
pub(super) const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONDBLCLK: u32 = 0x0206;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_MBUTTONDBLCLK: u32 = 0x0209;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONUP: u32 = 0x0208;
pub(super) const WM_MOUSEWHEEL: u32 = 0x020A;
pub(super) const WM_CAPTURECHANGED: u32 = 0x0215;

const WA_INACTIVE: u64 = 0;
const WA_ACTIVE: u64 = 1;

const VK_LBUTTON: u8 = 0x01;
const VK_RBUTTON: u8 = 0x02;
const VK_MBUTTON: u8 = 0x04;
pub(super) const VK_SHIFT: u8 = 0x10;
pub(super) const VK_CONTROL: u8 = 0x11;
pub(super) const VK_MENU: u8 = 0x12;
pub(super) const VK_F4: u64 = 0x73;
const VK_F10: u8 = 0x79;

const MK_LBUTTON: u64 = 0x0001;
const MK_RBUTTON: u64 = 0x0002;
pub(super) const MK_SHIFT: u64 = 0x0004;
const MK_CONTROL: u64 = 0x0008;
const MK_MBUTTON: u64 = 0x0010;

const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;

type State<'h, H> = ProcessState<'h, H>;

/// The Windows virtual-key code for a key.
pub(super) fn vk_of(key: Key) -> u8 {
    match key {
        Key::Letter(c) => c.to_ascii_uppercase() as u8,
        Key::Digit(d) => b'0' + d.min(9),
        Key::Numpad(d) => 0x60 + d.min(9),
        Key::Function(n) => 0x6F + n.clamp(1, 24),
        Key::Enter => 0x0D,
        Key::Escape => 0x1B,
        Key::Backspace => 0x08,
        Key::Tab => 0x09,
        Key::Space => 0x20,
        Key::Left => 0x25,
        Key::Up => 0x26,
        Key::Right => 0x27,
        Key::Down => 0x28,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        Key::Home => 0x24,
        Key::End => 0x23,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::CapsLock => 0x14,
        Key::Shift => VK_SHIFT,
        Key::Control => VK_CONTROL,
        Key::Alt => VK_MENU,
        Key::Semicolon => 0xBA,
        Key::Equal => 0xBB,
        Key::Comma => 0xBC,
        Key::Minus => 0xBD,
        Key::Period => 0xBE,
        Key::Slash => 0xBF,
        Key::Backquote => 0xC0,
        Key::BracketLeft => 0xDB,
        Key::Backslash => 0xDC,
        Key::BracketRight => 0xDD,
        Key::Quote => 0xDE,
        Key::Other => 0,
    }
}

/// `MAKELPARAM(x, y)` with each half a signed 16-bit coordinate.
fn point_lparam(x: i32, y: i32) -> u64 {
    u64::from(x as u16) | (u64::from(y as u16) << 16)
}

/// Delivers a focus or activation message: right away if this thread owns
/// the window (as SetFocus sends them), queued for its thread otherwise.
fn tell<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<(), u64> {
    let owner = state
        .windows
        .lock()
        .expect("windows mutex")
        .window(hwnd)
        .map(|w| w.thread);
    match owner {
        Some(t) if t == guest_thread::current_id() => {
            super::window::send_here(state, hwnd, message, wparam, lparam).map(|_| ())
        }
        Some(_) => {
            super::place::notify(state, hwnd, message, wparam, lparam);
            Ok(())
        }
        None => Ok(()),
    }
}

/// Makes `hwnd` (or the top-level window it is in) the active window:
/// `WM_ACTIVATE(WA_INACTIVE)` to the one that was, then
/// `WM_ACTIVATE(WA_ACTIVE)` to it, whose `DefWindowProc` gives it the focus.
/// Returns the window that was active.
pub(super) fn activate<H: Host>(state: &State<'_, H>, hwnd: u64) -> Result<u64, u64> {
    let (top, old) = {
        let mut ws = state.windows.lock().expect("windows mutex");
        let Some(top) = ws.top_level(hwnd) else {
            return Ok(0);
        };
        let old = std::mem::replace(&mut ws.input.active, top);
        (top, old)
    };
    if old == top {
        return Ok(old);
    }
    if old != 0 {
        tell(state, old, WM_ACTIVATE, WA_INACTIVE, top)?;
    }
    tell(state, top, WM_ACTIVATE, WA_ACTIVE, old)?;
    Ok(old)
}

/// The host took the focus away from `top`: it stops being active, and
/// the focus goes with it.
fn deactivate<H: Host>(state: &State<'_, H>, top: u64) -> Result<(), u64> {
    let focus = {
        let mut ws = state.windows.lock().expect("windows mutex");
        if ws.input.active != top {
            return Ok(());
        }
        ws.input.active = 0;
        std::mem::replace(&mut ws.input.focus, 0)
    };
    tell(state, top, WM_ACTIVATE, WA_INACTIVE, 0)?;
    if focus != 0 {
        tell(state, focus, WM_KILLFOCUS, 0, 0)?;
    }
    Ok(())
}

/// `SetFocus`: gives `hwnd` (0: nobody) the keyboard focus, activating its
/// top-level window first if need be. `WM_KILLFOCUS` goes to the window
/// that had it, then `WM_SETFOCUS` to the one that has it. Returns the
/// window that had it.
pub(super) fn set_focus<H: Host>(state: &State<'_, H>, hwnd: u64) -> Result<u64, u64> {
    if hwnd != 0 {
        let active = {
            let ws = state.windows.lock().expect("windows mutex");
            ws.top_level(hwnd) == Some(ws.input.active)
        };
        if !active {
            activate(state, hwnd)?;
        }
    }
    let old = std::mem::replace(
        &mut state.windows.lock().expect("windows mutex").input.focus,
        hwnd,
    );
    if old == hwnd {
        return Ok(old);
    }
    if old != 0 {
        tell(state, old, WM_KILLFOCUS, hwnd, 0)?;
    }
    if hwnd != 0 {
        tell(state, hwnd, WM_SETFOCUS, old, 0)?;
    }
    Ok(old)
}

/// `EnableWindow`: enables or disables `hwnd` (`WS_DISABLED`), telling it
/// with `WM_ENABLE` if that changed anything. A window that is disabled
/// loses the keyboard focus and the mouse capture if it, or a window under
/// it, had them (documented). Returns whether it *was* disabled.
pub(super) fn set_enabled<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    enable: bool,
) -> Result<bool, u64> {
    let (was_disabled, lost_focus, lost_capture) = {
        let mut ws = state.windows.lock().expect("windows mutex");
        let Some(w) = ws.window_mut(hwnd) else {
            return Ok(false);
        };
        let was_disabled = w.style & tequila_window::metrics::WS_DISABLED != 0;
        if enable {
            w.style &= !tequila_window::metrics::WS_DISABLED;
        } else {
            w.style |= tequila_window::metrics::WS_DISABLED;
        }
        let changed = was_disabled == enable;
        let inside = |h: u64| h != 0 && (h == hwnd || ws.descendants(hwnd).contains(&h));
        (
            was_disabled,
            changed && !enable && inside(ws.input.focus),
            changed && !enable && inside(ws.input.capture),
        )
    };
    if was_disabled == enable {
        if lost_capture {
            let old = std::mem::replace(
                &mut state.windows.lock().expect("windows mutex").input.capture,
                0,
            );
            tell(state, old, WM_CAPTURECHANGED, 0, 0)?;
        }
        if lost_focus {
            set_focus(state, 0)?;
        }
        tell(state, hwnd, WM_ENABLE, u64::from(enable), 0)?;
    }
    Ok(was_disabled)
}

/// `SetCapture`: sends the mouse to `hwnd` (0: back to the window under
/// it), telling the window that had it. Returns that window.
pub(super) fn set_capture<H: Host>(state: &State<'_, H>, hwnd: u64) -> Result<u64, u64> {
    let old = std::mem::replace(
        &mut state.windows.lock().expect("windows mutex").input.capture,
        hwnd,
    );
    if old != 0 && old != hwnd {
        tell(state, old, WM_CAPTURECHANGED, 0, hwnd)?;
    }
    Ok(old)
}

/// The `MK_*` flags: which buttons and modifier keys are down.
fn mouse_keys(input: &tequila_window::InputState) -> u64 {
    [
        (VK_LBUTTON, MK_LBUTTON),
        (VK_RBUTTON, MK_RBUTTON),
        (VK_MBUTTON, MK_MBUTTON),
        (VK_SHIFT, MK_SHIFT),
        (VK_CONTROL, MK_CONTROL),
    ]
    .into_iter()
    .filter(|(vk, _)| input.is_down(*vk))
    .fold(0, |flags, (_, mk)| flags | mk)
}

/// Whether a host event is keyboard or mouse input (routed one at a time).
pub(super) fn is_input(event: &DisplayEvent) -> bool {
    matches!(
        event,
        DisplayEvent::Key { .. }
            | DisplayEvent::PointerMoved { .. }
            | DisplayEvent::PointerButton { .. }
            | DisplayEvent::Wheel { .. }
    )
}

/// Acts on one host event about focus or input for top-level window `top`.
pub(super) fn host_event<H: Host>(
    state: &State<'_, H>,
    top: u64,
    event: DisplayEvent,
) -> Result<(), u64> {
    if super::menu_ui::host_event(state, top, &event)? {
        return Ok(());
    }
    let event = match event {
        DisplayEvent::PointerMoved { x, y } => DisplayEvent::PointerMoved {
            x,
            y: y - super::menu_ui::height(state, top),
        },
        other => other,
    };
    let time = state.tick_count() as u32;
    match event {
        DisplayEvent::Focus { focused: true } => {
            if std::env::var_os("TEQUILA_CAPTURE_TRACE").is_some() {
                eprintln!("HOST-FOCUS top={top:#x} focused=true");
            }
            let _ = activate(state, top);
        }
        DisplayEvent::Focus { focused: false } => {
            if std::env::var_os("TEQUILA_CAPTURE_TRACE").is_some() {
                eprintln!("HOST-FOCUS top={top:#x} focused=false");
            }
            let _ = deactivate(state, top);
        }
        DisplayEvent::Key {
            key,
            scancode,
            pressed,
            text,
        } => {
            let (owner, m) = {
                let mut ws = state.windows.lock().expect("windows mutex");
                let vk = vk_of(key);
                let was_down = if vk != 0 {
                    ws.input.set_key(vk, pressed)
                } else {
                    !pressed
                };
                let target = if ws.input.focus != 0 {
                    ws.input.focus
                } else {
                    ws.input.active
                };
                let Some(owner) = ws.window(target).map(|w| w.thread) else {
                    return Ok(()); // nobody has the focus: the key goes nowhere
                };
                if !ws.is_enabled(target) {
                    return Ok(()); // a disabled window gets no input
                }
                let alt = ws.input.is_down(VK_MENU);
                let system = alt || vk == VK_F10;
                let message = match (pressed, system) {
                    (true, false) => WM_KEYDOWN,
                    (true, true) => WM_SYSKEYDOWN,
                    (false, false) => WM_KEYUP,
                    (false, true) => WM_SYSKEYUP,
                };
                // Repeat count 1; scan code; extended key; context (Alt);
                // previous state; transition.
                let lparam = 1
                    | (u64::from(scancode & 0xFF) << 16)
                    | (u64::from(scancode & 0x100 != 0) << 24)
                    | (u64::from(alt) << 29)
                    | (u64::from(was_down) << 30)
                    | (u64::from(!pressed) << 31);
                let m = Message {
                    hwnd: target,
                    message,
                    wparam: u64::from(vk),
                    lparam,
                    time,
                    pt: ws.input.cursor,
                };
                if let (true, Some(c)) = (pressed, text) {
                    ws.remember_key_text(&m, c);
                }
                (owner, m)
            };
            // Message signal lock first, then a fresh `windows mutex` lock
            // inside it — the order every other poster uses, so this
            // can't invert against a caller that still holds `windows
            // mutex` while waiting for the message signal lock.
            state.message_signal.signal(|| {
                state
                    .windows
                    .lock()
                    .expect("windows mutex")
                    .post_input(owner, m)
            });
        }
        DisplayEvent::PointerMoved { x, y } => {
            let mut pending = Vec::new();
            let (redraw, to_post) = {
                let mut ws = state.windows.lock().expect("windows mutex");
                let Some((ox, oy)) = ws.client_origin(top) else {
                    return Ok(());
                };
                ws.input.cursor = (ox + x, oy + y);
                post_mouse(state, &mut ws, top, WM_MOUSEMOVE, time, &mut pending)
            };
            post_resolved(state, to_post, pending, time);
            if redraw {
                super::paint::invalidate_presentation(state, top);
                super::paint::present(state, top);
            }
        }
        DisplayEvent::PointerButton { button, pressed } => {
            if std::env::var_os("TEQUILA_CAPTURE_TRACE").is_some() {
                eprintln!("HOST-BUTTON button={button:?} pressed={pressed} top={top:#x}");
            }
            let (vk, down, up, double_click) = match button {
                PointerButton::Left => (VK_LBUTTON, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK),
                PointerButton::Right => {
                    (VK_RBUTTON, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_RBUTTONDBLCLK)
                }
                PointerButton::Middle => {
                    (VK_MBUTTON, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MBUTTONDBLCLK)
                }
            };
            let mut pending = Vec::new();
            let (redraw, to_post) = {
                let mut ws = state.windows.lock().expect("windows mutex");
                ws.input.set_key(vk, pressed);
                let message = if pressed {
                    let point = ws.input.cursor;
                    let target = if ws.input.capture != 0 {
                        ws.input.capture
                    } else {
                        ws.window_at(top, point.0, point.1)
                    };
                    let class_style = ws
                        .window(target)
                        .and_then(|window| {
                            ws.class(&tequila_window::ClassKey::Atom(window.class_atom))
                        })
                        .map_or(0, |class| class.style);
                    // SM_CXDOUBLECLK/SM_CYDOUBLECLK: 4 pixels at 96 DPI,
                    // scaled to the host's real DPI.
                    let tolerance = tequila_window::metrics::at(4, ws.dpi()).max(1) as u32;
                    if ws.input.double_click(
                        target,
                        vk,
                        point,
                        time,
                        class_style & tequila_window::metrics::CS_DBLCLKS != 0,
                        tolerance,
                    ) {
                        double_click
                    } else {
                        down
                    }
                } else {
                    up
                };
                post_mouse(state, &mut ws, top, message, time, &mut pending)
            };
            post_resolved(state, to_post, pending, time);
            if redraw {
                super::paint::invalidate_presentation(state, top);
                super::paint::present(state, top);
            }
        }
        DisplayEvent::Wheel { delta } => {
            // To the focus window, with the cursor in screen coordinates.
            let (owner, m) = {
                let ws = state.windows.lock().expect("windows mutex");
                let target = if ws.input.focus != 0 {
                    ws.input.focus
                } else {
                    ws.input.active
                };
                let Some(owner) = ws.window(target).map(|w| w.thread) else {
                    return Ok(());
                };
                if !ws.is_enabled(target) {
                    return Ok(());
                }
                let (cx, cy) = ws.input.cursor;
                let m = Message {
                    hwnd: target,
                    message: WM_MOUSEWHEEL,
                    wparam: (u64::from(delta as i16 as u16) << 16) | mouse_keys(&ws.input),
                    lparam: point_lparam(cx, cy),
                    time,
                    pt: ws.input.cursor,
                };
                (owner, m)
            };
            state.message_signal.signal(|| {
                state
                    .windows
                    .lock()
                    .expect("windows mutex")
                    .post_input(owner, m)
            });
        }
        _ => {}
    }
    Ok(())
}

/// A mouse message to the window that captured the mouse, or else the one
/// under the cursor, in that window's client coordinates. A press on a
/// window's own scroll bar, and what follows it, is the scroll bar's and
/// never reaches the program as a mouse message (see `winbars.rs`); any
/// `WM_VSCROLL`/`WM_HSCROLL` that triggers is collected into `pending`
/// instead of posted here, same reason as this function's own return:
/// `ws` is locked by the caller for this whole call, and posting needs the
/// message signal lock taken *before* `windows mutex`, so the caller posts
/// everything only after dropping `ws` (see `host_event`'s callers). The
/// `bool` says whether a bar's look changed, so the frame must be
/// presented again.
fn post_mouse<H: Host>(
    state: &State<'_, H>,
    ws: &mut tequila_window::WindowSystem,
    top: u64,
    message: u32,
    time: u32,
    pending: &mut Vec<(u64, usize, u64, i32)>,
) -> (bool, Option<(u32, Message)>) {
    if let super::winbars::Route::Taken { redraw } =
        super::winbars::route(state, ws, top, message, time, pending)
    {
        return (redraw, None);
    }
    let (cx, cy) = ws.input.cursor;
    let target = if ws.input.capture != 0 {
        ws.input.capture
    } else {
        ws.window_at(top, cx, cy)
    };
    if (message == WM_LBUTTONDOWN || message == WM_LBUTTONDBLCLK)
        && super::state::input_trace_enabled(state)
    {
        let window = ws.window(target);
        let class = window
            .and_then(|w| ws.class(&tequila_window::ClassKey::Atom(w.class_atom)))
            .map(|class| class.name.as_str())
            .unwrap_or("<unknown>");
        eprintln!(
            "INPUT-CLICK top={top:#x} target={target:#x} class={class:?} id={:#x} point=({cx},{cy}) capture={:#x} enabled={}",
            window.map(|w| w.id).unwrap_or(0),
            ws.input.capture,
            ws.is_enabled(target),
        );
    }
    let (Some(owner), Some((ox, oy))) = (
        ws.window(target).map(|w| w.thread),
        ws.client_origin(target),
    ) else {
        return (false, None);
    };
    if !ws.is_enabled(target) {
        return (false, None); // a disabled window gets no mouse input
    }
    let m = Message {
        hwnd: target,
        message,
        wparam: mouse_keys(&ws.input),
        lparam: point_lparam(cx - ox, cy - oy),
        time,
        pt: (cx, cy),
    };
    (false, Some((owner, m)))
}

/// Posts `to_post` and every scroll message in `pending` (`hwnd, which,
/// code, pos`, from `winbars::route`) under the message signal lock, re-locking
/// `windows mutex` fresh inside it — never while a caller's own `windows
/// mutex` guard from before this call is still held, which would take the
/// two locks in the opposite order `window::post`/everything else does and
/// deadlock.
fn post_resolved<H: Host>(
    state: &State<'_, H>,
    to_post: Option<(u32, Message)>,
    pending: Vec<(u64, usize, u64, i32)>,
    time: u32,
) {
    if to_post.is_none() && pending.is_empty() {
        return;
    }
    state.message_signal.signal(|| {
        let mut ws = state.windows.lock().expect("windows mutex");
        for (hwnd, which, code, pos) in pending {
            super::winbars::scroll_message(&mut ws, hwnd, which, code, pos, time);
        }
        if let Some((owner, m)) = to_post {
            ws.post_input(owner, m);
        }
    });
}

/// `TranslateMessage`'s work: for a key-down message whose key typed
/// something, posts `WM_CHAR` (or `WM_SYSCHAR`) with that character, in the
/// window's own encoding. Returns whether `m` was a keyboard message,
/// which is `TranslateMessage`'s documented result either way.
pub(super) fn translate<H: Host>(state: &State<'_, H>, m: &Message) -> bool {
    let char_message = match m.message {
        WM_KEYDOWN => WM_CHAR,
        WM_SYSKEYDOWN => WM_SYSCHAR,
        WM_KEYUP | WM_SYSKEYUP => return true,
        _ => return false,
    };
    let (owner, units) = {
        let mut ws = state.windows.lock().expect("windows mutex");
        let Some(c) = ws.take_key_text(m) else {
            return true;
        };
        let Some((owner, unicode)) = ws.window(m.hwnd).map(|w| (w.thread, w.unicode)) else {
            return true;
        };
        let units: Vec<u64> = if unicode {
            c.encode_utf16(&mut [0; 2])
                .iter()
                .map(|&u| u64::from(u))
                .collect()
        } else {
            vec![u64::from(u8::try_from(u32::from(c)).unwrap_or(b'?'))]
        };
        (owner, units)
    };
    // Message signal lock first, then a fresh `windows mutex` lock inside it —
    // see the comment on the `Key` handler in `host_event`.
    state.message_signal.signal(|| {
        let mut ws = state.windows.lock().expect("windows mutex");
        for unit in units {
            ws.post(
                owner,
                Message {
                    message: char_message,
                    wparam: unit,
                    ..*m
                },
            );
        }
    });
    true
}

fn fail<H: Host>(state: &State<'_, H>, call: &mut ImportCall, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(0);
}

pub(super) fn read_point<H: Host>(state: &State<'_, H>, ptr: u64) -> Option<(i32, i32)> {
    let mut b = [0u8; 8];
    if ptr == 0 || state.host.read(ptr as usize, &mut b).is_err() {
        return None;
    }
    Some((
        i32::from_le_bytes(b[..4].try_into().expect("4")),
        i32::from_le_bytes(b[4..].try_into().expect("4")),
    ))
}

pub(super) fn write_point<H: Host>(state: &State<'_, H>, ptr: u64, (x, y): (i32, i32)) -> bool {
    let mut b = [0u8; 8];
    b[..4].copy_from_slice(&x.to_le_bytes());
    b[4..].copy_from_slice(&y.to_le_bytes());
    ptr != 0 && state.host.write(ptr as usize, &b).is_ok()
}

/// Reports a focus/activation result, or stops the guest if it exited
/// inside one of the messages that sent.
fn report(call: &mut ImportCall, result: Result<u64, u64>) {
    match result {
        Ok(previous) => call.set_return_u64(previous),
        Err(code) => call.request_exit(code),
    }
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // The host does not install system-wide input hooks. Applications can
    // still install a thread-local hook and remove it; until hook procedure
    // dispatch is modeled, CallNextHookEx has no predecessor to call.
    registry.register(
        "INPUT.HOOK",
        Evidence::Inferred,
        USER32,
        "SetWindowsHookExW",
        4,
        |call| {
            call.set_return_u64(NEXT_HOOK_HANDLE.fetch_add(1, Ordering::Relaxed));
        },
    );
    registry.register(
        "INPUT.HOOK",
        Evidence::Inferred,
        USER32,
        "UnhookWindowsHookEx",
        1,
        |call| call.set_return_u64(u64::from(call.u64(0) != 0)),
    );
    registry.register(
        "INPUT.HOOK",
        Evidence::Inferred,
        USER32,
        "CallNextHookEx",
        4,
        |call| call.set_return_u64(0),
    );

    // LPARAM GetMessageExtraInfo: the modeled input path carries no extra
    // device metadata.
    registry.register(
        "INPUT.MESSAGE.EXTRA.INFO",
        Evidence::Documented,
        USER32,
        "GetMessageExtraInfo",
        0,
        |call| call.set_return_u64(0),
    );
    registry.register(
        "INPUT.MOUSE.TRACK",
        Evidence::Inferred,
        USER32,
        "TrackMouseEvent",
        1,
        |call| call.set_return_u64(u64::from(call.u64(0) != 0)),
    );

    // HWND GetFocus(void), GetActiveWindow(void), GetForegroundWindow(void)
    for (function, active) in [
        ("GetFocus", false),
        ("GetActiveWindow", true),
        ("GetForegroundWindow", true),
    ] {
        let s = state.clone();
        registry.register(
            INPUT_FOCUS,
            Evidence::Documented,
            USER32,
            function,
            0,
            move |call| {
                let ws = s.windows.lock().expect("windows mutex");
                call.set_return_u64(if active {
                    ws.input.active
                } else {
                    ws.input.focus
                });
            },
        );
    }

    // BOOL EnableWindow(HWND, BOOL): whether the window was disabled.
    // BOOL IsWindowEnabled(HWND).
    let s = state.clone();
    registry.register(
        INPUT_ENABLE,
        Evidence::Documented,
        USER32,
        "EnableWindow",
        2,
        move |call| {
            let hwnd = call.u64(0);
            if !s.windows.lock().expect("windows mutex").is_window(hwnd) {
                return fail(&s, call, ERROR_INVALID_WINDOW_HANDLE);
            }
            report(
                call,
                set_enabled(&s, hwnd, call.u64(1) as u32 != 0).map(u64::from),
            );
        },
    );
    let s = state.clone();
    registry.register(
        INPUT_ENABLE,
        Evidence::Documented,
        USER32,
        "IsWindowEnabled",
        1,
        move |call| {
            let enabled = s
                .windows
                .lock()
                .expect("windows mutex")
                .is_enabled(call.u64(0));
            call.set_return_u64(u64::from(enabled));
        },
    );

    // HWND SetFocus(HWND): the window that had the focus.
    let s = state.clone();
    registry.register(
        INPUT_FOCUS,
        Evidence::Documented,
        USER32,
        "SetFocus",
        1,
        move |call| {
            let hwnd = call.u64(0);
            if hwnd != 0 && !s.windows.lock().expect("windows mutex").is_window(hwnd) {
                return fail(&s, call, ERROR_INVALID_WINDOW_HANDLE);
            }
            report(call, set_focus(&s, hwnd));
        },
    );

    // HWND SetActiveWindow(HWND): the window that was active.
    // BOOL SetForegroundWindow(HWND): also asks the display for the focus.
    for (function, foreground) in [("SetActiveWindow", false), ("SetForegroundWindow", true)] {
        let s = state.clone();
        registry.register(
            INPUT_ACTIVATE,
            Evidence::Documented,
            USER32,
            function,
            1,
            move |call| {
                let hwnd = call.u64(0);
                if !s.windows.lock().expect("windows mutex").is_window(hwnd) {
                    return fail(&s, call, ERROR_INVALID_WINDOW_HANDLE);
                }
                let result = activate(&s, hwnd);
                if foreground {
                    super::paint::focus_surface(&s, hwnd);
                }
                report(
                    call,
                    result.map(|previous| if foreground { 1 } else { previous }),
                );
            },
        );
    }

    // HWND SetCapture(HWND), BOOL ReleaseCapture(void), HWND GetCapture(void).
    // A window losing the capture is told with WM_CAPTURECHANGED.
    let s = state.clone();
    registry.register(
        INPUT_CAPTURE,
        Evidence::Documented,
        USER32,
        "SetCapture",
        1,
        move |call| {
            let hwnd = call.u64(0);
            if std::env::var_os("TEQUILA_CAPTURE_TRACE").is_some() {
                eprintln!("SET-CAPTURE hwnd={hwnd:#x} caller={:#x}", call.return_address());
            }
            let old = std::mem::replace(
                &mut s.windows.lock().expect("windows mutex").input.capture,
                hwnd,
            );
            if old != 0 && old != hwnd {
                if let Err(code) = tell(&s, old, WM_CAPTURECHANGED, 0, hwnd) {
                    return call.request_exit(code);
                }
            }
            call.set_return_u64(old);
        },
    );
    let s = state.clone();
    registry.register(
        INPUT_CAPTURE,
        Evidence::Documented,
        USER32,
        "ReleaseCapture",
        0,
        move |call| {
            let old = std::mem::replace(
                &mut s.windows.lock().expect("windows mutex").input.capture,
                0,
            );
            if std::env::var_os("TEQUILA_CAPTURE_TRACE").is_some() {
                eprintln!("RELEASE-CAPTURE old={old:#x} caller={:#x}", call.return_address());
            }
            if old != 0 {
                if let Err(code) = tell(&s, old, WM_CAPTURECHANGED, 0, 0) {
                    return call.request_exit(code);
                }
            }
            call.set_return_u64(1);
        },
    );
    let s = state.clone();
    registry.register(
        INPUT_CAPTURE,
        Evidence::Documented,
        USER32,
        "GetCapture",
        0,
        move |call| {
            let capture = s.windows.lock().expect("windows mutex").input.capture;
            if std::env::var_os("TEQUILA_CAPTURE_TRACE").is_some() {
                eprintln!("GET-CAPTURE -> {capture:#x} caller={:#x}", call.return_address());
            }
            call.set_return_u64(capture);
        },
    );

    // SHORT GetKeyState(int), GetAsyncKeyState(int). Both read the one key
    // table; see docs/BEHAVIOR_LEDGER.md.
    for (function, asynchronous) in [("GetKeyState", false), ("GetAsyncKeyState", true)] {
        let s = state.clone();
        registry.register(
            INPUT_KEY_STATE,
            Evidence::Documented,
            USER32,
            function,
            1,
            move |call| {
                let vk = call.u64(0) as u8;
                let state = s.windows.lock().expect("windows mutex").input.key_state(vk);
                let state = if asynchronous { state & 0x8000 } else { state };
                call.set_return_u64(state as i16 as i64 as u64); // SHORT, sign-extended
            },
        );
    }

    // BOOL GetCursorPos(LPPOINT)
    let s = state.clone();
    registry.register(
        INPUT_CURSOR,
        Evidence::Documented,
        USER32,
        "GetCursorPos",
        1,
        move |call| {
            let cursor = s.windows.lock().expect("windows mutex").input.cursor;
            if !write_point(&s, call.u64(0), cursor) {
                return fail(&s, call, ERROR_NOACCESS);
            }
            call.set_return_u64(1);
        },
    );

    // BOOL ScreenToClient(HWND, LPPOINT), ClientToScreen(HWND, LPPOINT)
    for (function, to_client) in [("ScreenToClient", true), ("ClientToScreen", false)] {
        let s = state.clone();
        registry.register(
            INPUT_CURSOR,
            Evidence::Documented,
            USER32,
            function,
            2,
            move |call| {
                let (hwnd, ptr) = (call.u64(0), call.u64(1));
                let Some((ox, oy)) = s.windows.lock().expect("windows mutex").client_origin(hwnd)
                else {
                    return fail(&s, call, ERROR_INVALID_WINDOW_HANDLE);
                };
                let Some((x, y)) = read_point(&s, ptr) else {
                    return fail(&s, call, ERROR_NOACCESS);
                };
                let moved = if to_client {
                    (x - ox, y - oy)
                } else {
                    (x + ox, y + oy)
                };
                if !write_point(&s, ptr, moved) {
                    return fail(&s, call, ERROR_NOACCESS);
                }
                call.set_return_u64(1);
            },
        );
    }
}
