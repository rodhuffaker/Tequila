//! Moving and resizing windows (TQ22e), whether the program asks
//! (`MoveWindow`, `SetWindowPos`) or the user does it through the display
//! host, and the other things a display host reports (a close request).
//!
//! The display host calls back on its own thread, which is not a guest
//! thread, so its events are only queued there (and the dispatcher is
//! woken). The next guest thread to look at its message queue turns them
//! into Windows behavior ([`pump_host_events`]): new window geometry,
//! repainting, and `WM_SIZE`/`WM_MOVE`/`WM_SYSCOMMAND` sent to the owning
//! thread as notifications, the way Windows sends them.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tequila_abi::ImportCall;
use tequila_gdi::Rect;
use tequila_host::{DisplayEvent, Host, SurfaceId};
use tequila_window::{metrics, Sent};

use super::input;
use super::paint;
use super::state::ProcessState;
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::registry::Registry;

pub const WINDOW_PLACE: &str = "WINDOW.PLACE";

const USER32: &[&str] = &["user32.dll"];

pub(super) const WM_MOVE: u32 = 0x0003;
pub(super) const WM_SIZE: u32 = 0x0005;
pub(super) const WM_SYSCOMMAND: u32 = 0x0112;
pub(super) const SC_CLOSE: u64 = 0xF060;
const SIZE_RESTORED: u64 = 0;

const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_SHOWWINDOW: u32 = 0x0040;
const SWP_HIDEWINDOW: u32 = 0x0080;

const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOACCESS: u32 = 998;
const WINDOWPLACEMENT_SIZE: usize = 44;

/// Events from the display host, waiting for a guest thread to act on them.
pub(crate) type HostEvents = Arc<Mutex<VecDeque<(SurfaceId, DisplayEvent)>>>;

type State<'h, H> = ProcessState<'h, H>;

/// `MAKELPARAM(low, high)`, each half a 16-bit signed coordinate.
fn make_lparam(low: i32, high: i32) -> u64 {
    u64::from(low as u16) | (u64::from(high as u16) << 16)
}

/// Queues `message` for `hwnd`'s thread as a sent message nobody waits for
/// (`SendNotifyMessage`): run the next time that thread looks at its queue,
/// ahead of anything posted.
pub(super) fn notify<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) {
    state.message_signal.signal(|| {
        let mut ws = state.windows.lock().expect("windows mutex");
        let Some(owner) = ws.window(hwnd).map(|w| w.thread) else {
            return;
        };
        let unicode = ws.window(hwnd).is_some_and(|w| w.unicode);
        ws.send_to(
            owner,
            Sent {
                id: 0,
                hwnd,
                message,
                wparam,
                lparam,
                from: guest_thread::current_id(),
                wide: unicode,
                wants_reply: false,
            },
        );
    });
}

/// `WM_SIZE` and `WM_MOVE` for `hwnd` as it is now: its client size, and
/// its client area's position in its parent's client coordinates (the
/// screen's, for a top-level window).
fn size_and_move<H: Host>(state: &State<'_, H>, hwnd: u64) -> Option<(u64, u64)> {
    let ws = state.windows.lock().expect("windows mutex");
    let client = ws.client_rect(hwnd)?;
    let w = ws.window(hwnd)?;
    let inset = metrics::insets(w.style, w.ex_style, ws.dpi());
    let size = make_lparam(client.width(), client.height());
    let origin = make_lparam(w.rect.left + inset.left, w.rect.top + inset.top);
    Some((size, origin))
}

/// Sends `WM_SIZE` with the window's client size as it is now (its client
/// area changed because a scroll bar came or went).
pub(super) fn send_size<H: Host>(state: &State<'_, H>, hwnd: u64) -> Result<(), u64> {
    if let Some((size, _)) = size_and_move(state, hwnd) {
        super::window::send_here(state, hwnd, WM_SIZE, SIZE_RESTORED, size)?;
    }
    Ok(())
}

/// Sends `WM_SIZE` then `WM_MOVE`, as `CreateWindowEx` does after
/// `WM_CREATE` so a window lays itself out before it is first shown.
pub(super) fn send_initial_size<H: Host>(state: &State<'_, H>, hwnd: u64) -> Result<(), u64> {
    if let Some((size, origin)) = size_and_move(state, hwnd) {
        super::window::send_here(state, hwnd, WM_SIZE, SIZE_RESTORED, size)?;
        super::window::send_here(state, hwnd, WM_MOVE, 0, origin)?;
    }
    Ok(())
}

/// Puts `hwnd` at `rect` (its whole window, parent-client coordinates).
/// A top-level window's surface and bitmap follow. `WM_SIZE`/`WM_MOVE`
/// report what changed: sent right away when the calling thread owns the
/// window (as `SetWindowPos` sends them), queued for its thread otherwise.
/// `from_host` means the host already made the change on its side.
pub(super) fn place<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    rect: Rect,
    from_host: bool,
) -> Result<bool, u64> {
    let placed = state.message_signal.signal(|| {
        let mut ws = state.windows.lock().expect("windows mutex");
        let placed = ws.place_window(hwnd, rect)?;
        let w = ws.window(hwnd)?;
        let client = ws.client_rect(hwnd)?;
        let origin = ws.client_origin(hwnd)?;
        Some((placed, w.parent == 0, w.thread, client, origin))
    });
    let Some((placed, top_level, owner, client, origin)) = placed else {
        return Ok(false);
    };
    if top_level {
        if placed.resized {
            paint::resize_surface(
                state,
                hwnd,
                client.width() as u32,
                client.height() as u32,
                from_host,
            );
        }
        if placed.moved && !from_host {
            paint::move_surface(state, hwnd, origin.0, origin.1);
        }
    }
    let Some((size, origin)) = size_and_move(state, hwnd) else {
        return Ok(true);
    };
    let here = owner == guest_thread::current_id() && !from_host;
    for (changed, message, wparam, lparam) in [
        (placed.moved, WM_MOVE, 0, origin),
        (placed.resized, WM_SIZE, SIZE_RESTORED, size),
    ] {
        if !changed {
            continue;
        }
        if here {
            super::window::send_here(state, hwnd, message, wparam, lparam)?;
        } else {
            notify(state, hwnd, message, wparam, lparam);
        }
    }
    Ok(true)
}

/// Acts on every event the display host has reported since the last time.
/// Called by any guest thread looking at its queue; what each event means
/// is sent to the thread that owns the window.
pub(super) fn pump_host_events<H: Host>(state: &State<'_, H>) -> Result<(), u64> {
    while let Some((surface, event)) = next_host_event(state) {
        let Some(hwnd) = paint::window_of_surface(state, surface) else {
            continue; // a window already gone
        };
        state.emit(
            "DISPLAY.EVENT",
            guest_thread::call_event(),
            serde_json::json!({ "surface": surface.0, "hwnd": format!("{hwnd:#x}"), "event": format!("{event:?}") }),
            serde_json::Value::Null,
        );
        match event {
            DisplayEvent::CloseRequested => notify(state, hwnd, WM_SYSCOMMAND, SC_CLOSE, 0),
            DisplayEvent::Resized { width, height } => {
                let rect = {
                    let ws = state.windows.lock().expect("windows mutex");
                    let (Some(w), Some(client)) = (ws.window(hwnd), ws.client_rect(hwnd)) else {
                        continue;
                    };
                    // The surface is the client area, its scroll bars and its
                    // menu bar.
                    let (bars_w, bars_h) = super::winbars::extra_of(w.style);
                    if (
                        (client.width() + bars_w) as u32,
                        (client.height() + w.menu_height() + bars_h) as u32,
                    ) == (width, height)
                    {
                        continue; // an echo of a size the program set
                    }
                    let inset = metrics::insets(w.style, w.ex_style, ws.dpi());
                    let new = Rect::new(
                        w.rect.left,
                        w.rect.top,
                        w.rect.left + inset.left + (width as i32 - bars_w) + inset.right,
                        w.rect.top + inset.top + (height as i32 - bars_h) + inset.bottom,
                    );
                    if super::window::window_trace_enabled(state) {
                        eprintln!(
                            "HOST-RESIZE hwnd={hwnd:#x} host=({width},{height}) old={:?} new={new:?}",
                            w.rect
                        );
                    }
                    new
                };
                let _ = place(state, hwnd, rect, true);
            }
            DisplayEvent::Moved { x, y } => {
                let rect = {
                    let ws = state.windows.lock().expect("windows mutex");
                    let (Some(w), Some(origin)) = (ws.window(hwnd), ws.client_origin(hwnd)) else {
                        continue;
                    };
                    let origin = (origin.0, origin.1 - w.menu_height());
                    if origin == (x, y) {
                        continue;
                    }
                    let new = w.rect.offset(x - origin.0, y - origin.1);
                    if super::window::window_trace_enabled(state) {
                        eprintln!(
                            "HOST-MOVE hwnd={hwnd:#x} host=({x},{y}) client_origin={origin:?} old={:?} new={new:?}",
                            w.rect
                        );
                    }
                    new
                };
                let _ = place(state, hwnd, rect, true);
            }
            other => {
                let input = input::is_input(&other);
                input::host_event(state, hwnd, other)?;
                if input {
                    return Ok(()); // one input event at a time (see next_host_event)
                }
            }
        }
    }
    Ok(())
}

/// The oldest host event, unless it is keyboard or mouse input while input
/// posted earlier has not been retrieved yet. Input is routed one event at
/// a time, as the program takes it, so that what the program does with one
/// (a `SetCapture`, a `SetFocus`) decides where the next goes.
fn next_host_event<H: Host>(state: &State<'_, H>) -> Option<(SurfaceId, DisplayEvent)> {
    let mut queue = state.host_events.lock().expect("host events mutex");
    let (_, front) = queue.front()?;
    let popup_active = !state
        .tracked_menus
        .lock()
        .expect("tracked menus mutex")
        .is_empty();
    if input::is_input(front)
        && state.windows.lock().expect("windows mutex").input_pending()
        && !popup_active
    {
        return None;
    }
    queue.pop_front()
}

/// Whether the display host has reported anything that can be acted on
/// now (see [`next_host_event`]).
pub(super) fn host_events_pending<H: Host>(state: &State<'_, H>) -> bool {
    let queue = state.host_events.lock().expect("host events mutex");
    match queue.front() {
        None => false,
        Some((_, e)) => {
            !input::is_input(e) || !state.windows.lock().expect("windows mutex").input_pending()
        }
    }
}

fn fail<H: Host>(state: &State<'_, H>, call: &mut ImportCall, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(0);
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // BOOL GetWindowPlacement(HWND, WINDOWPLACEMENT *). The guest ABI uses
    // the 44-byte layout in its Windows headers; minimize/maximize state is
    // not modeled yet, so the reported show command is SW_SHOWNORMAL.
    let s = state.clone();
    registry.register(
        WINDOW_PLACE,
        Evidence::Documented,
        USER32,
        "GetWindowPlacement",
        2,
        move |call| {
            let (hwnd, out) = (call.u64(0), call.u64(1));
            let Some(rect) = s.windows.lock().expect("windows mutex").window_rect(hwnd) else {
                return fail(&s, call, ERROR_INVALID_WINDOW_HANDLE);
            };
            let mut length = [0u8; 4];
            if out == 0 || s.host.read(out as usize, &mut length).is_err() {
                return fail(&s, call, ERROR_NOACCESS);
            }
            if u32::from_le_bytes(length) as usize != WINDOWPLACEMENT_SIZE {
                return fail(&s, call, ERROR_INVALID_PARAMETER);
            }
            let mut bytes = [0u8; WINDOWPLACEMENT_SIZE];
            bytes[..4].copy_from_slice(&length);
            bytes[8..12].copy_from_slice(&1u32.to_le_bytes()); // SW_SHOWNORMAL
            for (offset, value) in [rect.left, rect.top, rect.right, rect.bottom]
                .into_iter()
                .enumerate()
            {
                bytes[28 + offset * 4..32 + offset * 4].copy_from_slice(&value.to_le_bytes());
            }
            if s.host.write(out as usize, &bytes).is_err() {
                return fail(&s, call, ERROR_NOACCESS);
            }
            call.set_return_u64(1);
        },
    );

    // BOOL MoveWindow(HWND, int X, int Y, int nWidth, int nHeight, BOOL
    // bRepaint). bRepaint is not honored: what is newly exposed is always
    // invalidated.
    let s = state.clone();
    registry.register(
        WINDOW_PLACE,
        Evidence::Documented,
        USER32,
        "MoveWindow",
        6,
        move |call| {
            let hwnd = call.u64(0);
            let (x, y, w, h) = (
                call.u64(1) as i32,
                call.u64(2) as i32,
                call.u64(3) as i32,
                call.u64(4) as i32,
            );
            match place(&s, hwnd, Rect::new(x, y, x + w.max(0), y + h.max(0)), false) {
                Ok(true) => call.set_return_u64(1),
                Ok(false) => fail(&s, call, ERROR_INVALID_WINDOW_HANDLE),
                Err(code) => call.request_exit(code),
            }
        },
    );

    // BOOL SetWindowPos(HWND, HWND hWndInsertAfter, int X, int Y, int cx,
    // int cy, UINT uFlags): SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW and
    // SWP_HIDEWINDOW are honored. Z-order is not modeled, so
    // hWndInsertAfter and SWP_NOZORDER change nothing, and nor do the
    // activation and frame flags.
    let s = state.clone();
    registry.register(
        WINDOW_PLACE,
        Evidence::Documented,
        USER32,
        "SetWindowPos",
        7,
        move |call| {
            let hwnd = call.u64(0);
            let (x, y, cx, cy) = (
                call.u64(2) as i32,
                call.u64(3) as i32,
                call.u64(4) as i32,
                call.u64(5) as i32,
            );
            let flags = call.u64(6) as u32;
            let Some(current) = s
                .windows
                .lock()
                .expect("windows mutex")
                .window(hwnd)
                .map(|window| window.rect)
            else {
                return fail(&s, call, ERROR_INVALID_WINDOW_HANDLE);
            };
            super::window::trace_placement_api(
                &s,
                hwnd,
                current,
                (x, y, cx, cy),
                flags,
                call.return_address(),
            );
            let (left, top) = if flags & SWP_NOMOVE != 0 {
                (current.left, current.top)
            } else {
                (x, y)
            };
            let (width, height) = if flags & SWP_NOSIZE != 0 {
                (current.width(), current.height())
            } else {
                (cx.max(0), cy.max(0))
            };
            if let Err(code) = place(
                &s,
                hwnd,
                Rect::new(left, top, left + width, top + height),
                false,
            ) {
                return call.request_exit(code);
            }
            if flags & (SWP_SHOWWINDOW | SWP_HIDEWINDOW) != 0 {
                super::window::trace_visibility_api(
                    &s,
                    hwnd,
                    "SetWindowPos",
                    if flags & SWP_SHOWWINDOW != 0 {
                        "show"
                    } else {
                        "hide"
                    },
                    call.return_address(),
                );
                super::window::show(&s, hwnd, flags & SWP_SHOWWINDOW != 0);
            }
            call.set_return_u64(1);
        },
    );
}
