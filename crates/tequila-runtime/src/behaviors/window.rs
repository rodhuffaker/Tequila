//! Windows and messages (Phase 10 / TQ21, Campaign 2): window classes,
//! creating and destroying windows, their text and "long" values, and each
//! thread's message queue. `tequila_window` is the pure model (classes,
//! the window tree, queued messages); this adapter is the Win32 encoding on
//! top of it — `WNDCLASSEX`, `CREATESTRUCT`, `MSG`, `GWLP_*` indexes, ANSI
//! versus wide text — and the one place a window procedure is called.
//!
//! Nothing is drawn. There is no display, input, painting or
//! non-client area yet, so the messages Windows sends to size, show,
//! activate and paint a window are not sent; see docs/BEHAVIOR_LEDGER.md.
//!
//! Calling a window procedure is a nested call into the guest from inside
//! an import handler, on the guest's own stack (`tequila_abi::call`
//! supports exactly that). Two things follow. The window system's lock is
//! never held while guest code runs, since the procedure may call right
//! back in. And if the guest stops inside the procedure (`ExitProcess`, or
//! an unimplemented import), the nested call returns "exited" and that is
//! passed outward ([`GuestExit`]) until the handler that started it asks to
//! exit in turn, so no guest frame is ever resumed after an exit.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tequila_abi::{Arg, ImportCall};
use tequila_host::Host;
use tequila_objects::{Poll, WaitOutcome, Waitable};
use tequila_window::{
    Class, ClassKey, Filter, Message, Next, Placement, Sent, WindowError, WindowFilter, WindowSpec,
    WindowSystem, DESKTOP_WINDOW,
};

use super::guest::{read_ansi, read_wide};
use super::input;
use super::paint;
use super::place;
use super::state::ProcessState;
use super::sync::resolve_waitables;
use super::win32::*;
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::registry::Registry;

pub const WINDOW_CLASS_REGISTER: &str = "WINDOW.CLASS.REGISTER";
pub const WINDOW_CLASS_UNREGISTER: &str = "WINDOW.CLASS.UNREGISTER";
pub const WINDOW_CREATE: &str = "WINDOW.CREATE";
pub const WINDOW_DESTROY: &str = "WINDOW.DESTROY";
pub const WINDOW_QUERY: &str = "WINDOW.QUERY";
pub const WINDOW_SHOW: &str = "WINDOW.SHOW";
pub const WINDOW_PARENT_SET: &str = "WINDOW.PARENT.SET";
pub const WINDOW_LONG_GET: &str = "WINDOW.LONG.GET";
pub const WINDOW_LONG_SET: &str = "WINDOW.LONG.SET";
pub const WINDOW_TEXT_GET: &str = "WINDOW.TEXT.GET";
pub const WINDOW_TEXT_SET: &str = "WINDOW.TEXT.SET";
pub const WINDOW_PROC_DEFAULT: &str = "WINDOW.PROC.DEFAULT";
pub const WINDOW_PROC_CALL: &str = "WINDOW.PROC.CALL";
pub const MESSAGE_SEND: &str = "MESSAGE.SEND";
pub const MESSAGE_POST: &str = "MESSAGE.POST";
pub const MESSAGE_QUIT: &str = "MESSAGE.QUIT";
pub const MESSAGE_GET: &str = "MESSAGE.GET";
pub const MESSAGE_PEEK: &str = "MESSAGE.PEEK";
pub const MESSAGE_TRANSLATE: &str = "MESSAGE.TRANSLATE";
pub const MESSAGE_DISPATCH: &str = "MESSAGE.DISPATCH";
pub const MESSAGE_REPLY: &str = "MESSAGE.REPLY";
pub const TIMER_SET: &str = "TIMER.SET";
pub const TIMER_KILL: &str = "TIMER.KILL";
pub const MESSAGE_WAIT: &str = "MESSAGE.WAIT";

const DLLS: &[&str] = &["user32.dll"];

const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;
const WM_SETTEXT: u32 = 0x000C;
const WM_GETTEXT: u32 = 0x000D;
const WM_GETTEXTLENGTH: u32 = 0x000E;
const WM_CLOSE: u32 = 0x0010;
const WM_COMMAND: u32 = 0x0111;
const EM_REPLACESEL: u32 = 0x00C2;
const WM_QUIT: u32 = 0x0012;
const WM_NCCREATE: u32 = 0x0081;
const WM_NCDESTROY: u32 = 0x0082;

const GWLP_WNDPROC: i32 = -4;
const GWLP_HINSTANCE: i32 = -6;
const GWLP_HWNDPARENT: i32 = -8;
const GWLP_ID: i32 = -12;
const GWL_STYLE: i32 = -16;
const GWL_EXSTYLE: i32 = -20;
const GWLP_USERDATA: i32 = -21;

const SW_HIDE: u32 = 0;
const PM_REMOVE: u32 = 0x0001;
const MWMO_WAITALL: u32 = 0x0001;
const MWMO_INPUTAVAILABLE: u32 = 0x0004;
const INFINITE: u32 = 0xFFFF_FFFF;
const WAIT_ABANDONED_0: u64 = 0x80;
const WAIT_TIMEOUT: u64 = 0x102;
const WAIT_FAILED: u64 = 0xFFFF_FFFF;
/// `MAXIMUM_WAIT_OBJECTS`, less the slot the queue itself takes.
const MAX_MSG_WAIT_HANDLES: usize = 63;
/// `GetMessage`/`PeekMessage`'s `hWnd` of `-1`: thread messages only.
const HWND_THREAD_ONLY: u64 = u64::MAX;
const HWND_BROADCAST: u64 = 0xFFFF;

const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
pub(super) const ERROR_CANNOT_FIND_WND_CLASS: u32 = 1407;
const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;
const ERROR_CLASS_DOES_NOT_EXIST: u32 = 1411;
const ERROR_CLASS_HAS_WINDOWS: u32 = 1412;
const ERROR_INVALID_INDEX: u32 = 1413;
const ERROR_INVALID_THREAD_ID: u32 = 1444;
const ERROR_TIMEOUT: u32 = 1460;

/// `sizeof(WNDCLASSEXA/W)`, `sizeof(WNDCLASSA/W)`, `sizeof(CREATESTRUCTA/W)`
/// and `sizeof(MSG)` on x64.
const WNDCLASSEX_SIZE: usize = 80;
const WNDCLASS_SIZE: usize = 72;
const CREATESTRUCT_SIZE: usize = 80;
const MSG_SIZE: usize = 48;

/// Longest string read from the guest: `UNICODE_STRING`'s limit, as for
/// paths and environment variables.
const MAX_CHARS: usize = 32_767;
/// Maximum single guest-memory copy; keeps malformed lengths from allocating
/// arbitrarily large temporary host buffers.
const MAX_GUEST_READ_BYTES: usize = 128 << 20;
/// A guard on `cbClsExtra`/`cbWndExtra`, not a Windows limit.
const MAX_EXTRA: i32 = 0x1_0000;

/// Pointers below this are atoms (`MAKEINTATOM`), not strings.
const ATOM_LIMIT: u64 = 0x1_0000;

/// The guest stopped inside a window procedure, with this exit code.
pub(super) struct GuestExit(pub(super) u64);

/// Why a message could not be sent.
pub(super) enum SendError {
    InvalidWindow,
    /// `SendMessageTimeout`'s time ran out first.
    Timeout,
    Exit(GuestExit),
}

impl From<GuestExit> for SendError {
    fn from(e: GuestExit) -> Self {
        SendError::Exit(e)
    }
}

type State<'h, H> = ProcessState<'h, H>;

fn trace_switch<H: Host>(state: &State<'_, H>, name: &str) -> bool {
    std::env::var_os(name).is_some()
        || state.env_get(name).is_some_and(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "" | "0" | "false" | "off"
            )
        })
}

pub(super) fn window_trace_enabled<H: Host>(state: &State<'_, H>) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| trace_switch(state, "TEQUILA_WINDOW_TRACE"))
}

pub(super) fn trace_visibility_api<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    api: &str,
    action: &str,
    caller: u64,
) {
    if !window_trace_enabled(state) {
        return;
    }
    let class = state
        .windows
        .lock()
        .ok()
        .and_then(|windows| {
            windows.window(hwnd).map(|window| {
                windows
                    .class(&ClassKey::Atom(window.class_atom))
                    .map(|class| class.name.as_str())
                    .unwrap_or("<unknown>")
                    .to_owned()
            })
        });
    if class.as_deref() == Some("FMTEditPersonForm") {
        eprintln!(
            "WINDOW-VISIBILITY-API api={api} hwnd={hwnd:#x} class={class:?} action={action} caller={caller:#x}"
        );
    }
}

pub(super) fn trace_placement_api<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    current: tequila_gdi::Rect,
    request: (i32, i32, i32, i32),
    flags: u32,
    caller: u64,
) {
    if !window_trace_enabled(state) {
        return;
    }
    let class = state
        .windows
        .lock()
        .ok()
        .and_then(|windows| {
            windows.window(hwnd).map(|window| {
                windows
                    .class(&ClassKey::Atom(window.class_atom))
                    .map(|class| class.name.as_str())
                    .unwrap_or("<unknown>")
                    .to_owned()
            })
        });
    if class.as_deref() == Some("FMTCustomPopupForm") {
        eprintln!(
            "WINDOW-PLACE-API api=SetWindowPos hwnd={hwnd:#x} class={class:?} current={current:?} request={request:?} flags={flags:#x} caller={caller:#x}"
        );
    }
}

pub(super) fn fail<H: Host>(state: &State<'_, H>, call: &mut ImportCall, result: u64, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(result);
}

pub(super) fn error_code(e: WindowError) -> u32 {
    match e {
        WindowError::ClassExists => ERROR_CLASS_ALREADY_EXISTS,
        WindowError::ClassNotFound => ERROR_CLASS_DOES_NOT_EXIST,
        WindowError::ClassHasWindows => ERROR_CLASS_HAS_WINDOWS,
        WindowError::InvalidWindow => ERROR_INVALID_WINDOW_HANDLE,
        WindowError::TooManyClasses | WindowError::TooManyWindows => ERROR_NOT_ENOUGH_MEMORY,
    }
}

// ---- guest memory -------------------------------------------------------------

pub(super) fn read_bytes<H: Host>(state: &State<'_, H>, ptr: u64, len: usize) -> Option<Vec<u8>> {
    if len > MAX_GUEST_READ_BYTES {
        return None;
    }
    let mut bytes = vec![0u8; len];
    read_bytes_into(state, ptr, &mut bytes).then_some(bytes)
}

pub(super) fn read_bytes_into<H: Host>(state: &State<'_, H>, ptr: u64, bytes: &mut [u8]) -> bool {
    if bytes.len() > MAX_GUEST_READ_BYTES {
        return false;
    }
    if ptr == 0 {
        return false;
    }
    // `state.space` knows about every heap/VirtualAlloc'd range without a
    // syscall; a hit skips straight to `Some`. A miss (an invalid guest
    // pointer, or memory `state.space` doesn't own, like the main PE
    // image) falls back to the always-safe syscall-based host read.
    state.space.try_read(ptr as usize, bytes) || state.host.read(ptr as usize, bytes).is_ok()
}

/// Writes `data` to the guest at `ptr`. The write counterpart to
/// [`read_bytes`]: see it for the fast-path/fallback split.
pub(super) fn write_bytes<H: Host>(state: &State<'_, H>, ptr: u64, data: &[u8]) -> bool {
    ptr != 0
        && (state.space.try_write(ptr as usize, data)
            || state.host.write(ptr as usize, data).is_ok())
}

pub(super) fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

pub(super) fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

pub(super) fn read_text<H: Host>(state: &State<'_, H>, wide: bool, ptr: u64) -> Option<String> {
    let read = if wide {
        read_wide(state.host, ptr as usize, MAX_CHARS)
    } else {
        read_ansi(state.host, ptr as usize, MAX_CHARS)
    };
    read.ok()
}

/// A class named by a string or an atom (`MAKEINTATOM`), as `lpClassName`
/// arguments are.
pub(super) fn class_name<H: Host>(state: &State<'_, H>, wide: bool, ptr: u64) -> Option<ClassName> {
    if ptr == 0 {
        None
    } else if ptr < ATOM_LIMIT {
        Some(ClassName::Atom(ptr as u16))
    } else {
        read_text(state, wide, ptr).map(ClassName::Name)
    }
}

pub(super) enum ClassName {
    Name(String),
    Atom(u16),
}

impl ClassName {
    pub(super) fn key(&self) -> ClassKey<'_> {
        match self {
            ClassName::Name(n) => ClassKey::Name(n),
            ClassName::Atom(a) => ClassKey::Atom(*a),
        }
    }
}

/// `text` in the guest's encoding, without a terminator: Latin-1 bytes
/// (anything past U+00FF becomes `?`) or UTF-16LE units.
pub(super) fn encode(text: &str, wide: bool) -> Vec<u8> {
    if wide {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    } else {
        text.chars()
            .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
            .collect()
    }
}

/// How many characters (`char`s or `WCHAR`s) `text` is in that encoding:
/// what `WM_GETTEXTLENGTH` answers.
pub(super) fn text_units(text: &str, wide: bool) -> u64 {
    if wide {
        text.encode_utf16().count() as u64
    } else {
        text.chars().count() as u64
    }
}

/// Copies as much of `text` as fits in a `capacity`-character buffer at
/// `buffer`, always terminated; returns the characters copied, not counting
/// the terminator (`WM_GETTEXT`'s and `GetWindowText`'s documented result).
/// `None` if the buffer is not writable.
pub(super) fn write_truncated<H: Host>(
    state: &State<'_, H>,
    wide: bool,
    text: &str,
    buffer: u64,
    capacity: u64,
) -> Option<u64> {
    if capacity == 0 {
        return Some(0);
    }
    let unit = if wide { 2 } else { 1 };
    let mut bytes = encode(text, wide);
    let room = (capacity - 1).min(MAX_CHARS as u64) as usize * unit;
    bytes.truncate(room);
    let copied = (bytes.len() / unit) as u64;
    bytes.extend(std::iter::repeat_n(0, unit));
    state.host.write(buffer as usize, &bytes).ok()?;
    Some(copied)
}

/// A buffer on the process heap for the length of one call: a
/// `CREATESTRUCT`, or text converted between ANSI and wide.
pub(super) struct Scratch<'s, 'h, H: Host> {
    state: &'s State<'h, H>,
    ptr: usize,
}

impl<'s, 'h, H: Host> Scratch<'s, 'h, H> {
    pub(super) fn new(state: &'s State<'h, H>, bytes: &[u8]) -> Result<Self, u32> {
        let heap = state.heaps.process_heap().map_err(|e| error_of_heap(&e))?;
        let ptr = state
            .heaps
            .alloc(heap, bytes.len().max(1), true)
            .map_err(|e| error_of_heap(&e))?;
        let scratch = Self { state, ptr };
        state.host.write(ptr, bytes).map_err(|_| ERROR_NOACCESS)?;
        Ok(scratch)
    }

    /// `text`, terminated, in the encoding `wide` asks for.
    pub(super) fn text(state: &'s State<'h, H>, text: &str, wide: bool) -> Result<Self, u32> {
        let mut bytes = encode(text, wide);
        bytes.extend(if wide { &[0, 0][..] } else { &[0][..] });
        Self::new(state, &bytes)
    }

    pub(super) fn addr(&self) -> u64 {
        self.ptr as u64
    }
}

impl<H: Host> Drop for Scratch<'_, '_, H> {
    fn drop(&mut self) {
        if let Ok(heap) = self.state.heaps.process_heap() {
            let _ = self.state.heaps.free(heap, self.ptr);
        }
    }
}

// ---- calling window procedures ------------------------------------------------

/// Calls the window procedure `proc` with one message. Import calls the
/// guest makes from inside it are recorded as children of the call that
/// is sending the message, so the trace shows what the message caused.
pub(super) fn call_proc<H: Host>(
    state: &State<'_, H>,
    proc: u64,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    if super::controls::is_native(proc) {
        return super::controls::call(state, proc, hwnd, message, wparam, lparam);
    }
    call_guest(proc, &[hwnd, u64::from(message), wparam, lparam]).map_err(GuestExit)
}

/// Calls a guest callback (a window procedure, `TIMERPROC`, `WNDENUMPROC`,
/// …) with integer arguments, from inside an import handler on this guest
/// thread's own stack. Import calls the guest makes from inside it are
/// recorded as children of the call that is calling it. `Err` is a guest
/// exit's code.
pub(super) fn call_guest(proc: u64, args: &[u64]) -> Result<u64, u64> {
    if proc == 0 {
        return Ok(0);
    }
    let outer = guest_thread::parent();
    guest_thread::set_parent(guest_thread::call_event().or(outer));
    let args: Vec<Arg> = args.iter().map(|&a| Arg::Int(a)).collect();
    // Safety: `proc` is a callback the guest handed Tequila for exactly
    // this (a window procedure it registered, a TIMERPROC, an enumeration
    // callback), a Win64 function taking these integer arguments, called
    // on this guest thread's own stack from inside an import handler, the
    // nesting `tequila_abi::call` documents.
    let returned = unsafe { tequila_abi::call(proc as usize, &args) };
    guest_thread::set_parent(outer);
    match returned {
        Ok(r) if r.exited() => Err(r.as_u64()),
        Ok(r) => Ok(r.as_u64()),
        Err(_) => Ok(0),
    }
}

/// Runs `message` through `hwnd`'s window procedure on this thread, as a
/// same-thread `SendMessage` does, and returns its result. `wide` is the
/// sender's encoding; text messages crossing between an ANSI sender and a
/// Unicode window (or back) are converted, as Windows converts them.
fn deliver<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
    wide: bool,
) -> Result<u64, GuestExit> {
    let Some((proc, unicode)) = ({
        let ws = state.windows.lock().expect("windows mutex");
        ws.window(hwnd).map(|w| (w.wndproc, w.unicode))
    }) else {
        return Ok(0);
    };
    if message == WM_COMMAND && super::state::input_trace_enabled(state) {
        let control = lparam;
        let (window_desc, control_desc) = {
            let ws = state.windows.lock().expect("windows mutex");
            let describe = |handle| {
                ws.window(handle).map(|w| {
                    let class = ws
                        .class(&ClassKey::Atom(w.class_atom))
                        .map(|class| class.name.as_str())
                        .unwrap_or("<unknown>");
                    format!(
                        "{handle:#x} class={class:?} style={:#x} id={:#x}",
                        w.style, w.id
                    )
                })
            };
            (describe(hwnd), describe(control))
        };
        eprintln!(
            "WINDOW-COMMAND target={window_desc:?} control={control_desc:?} code={} id={:#x} lparam={lparam:#x}",
            (wparam >> 16) & 0xffff,
            wparam & 0xffff,
        );
    }
    if unicode == wide {
        return call_proc(state, proc, hwnd, message, wparam, lparam);
    }
    match message {
        m if lparam != 0
            && (m == WM_SETTEXT
                || m == EM_REPLACESEL
                || super::listbox::takes_string(m)
                || super::combobox::takes_string(m)) =>
        {
            let text = read_text(state, wide, lparam).unwrap_or_default();
            let Ok(converted) = Scratch::text(state, &text, unicode) else {
                return Ok(0);
            };
            call_proc(state, proc, hwnd, message, wparam, converted.addr())
        }
        // A list item's text comes back in the caller's encoding; how much
        // room the caller's buffer has is not told, so ask how long it is.
        m if lparam != 0 && super::listbox::text_getter(m).is_some() => {
            let length_message = super::listbox::text_getter(m).expect("checked");
            let length = call_proc(state, proc, hwnd, length_message, wparam, 0)?;
            if length as i64 <= 0 && length != 0 {
                return Ok(length);
            }
            if length > MAX_CHARS as u64 {
                return Ok(u64::MAX);
            }
            let unit = if unicode { 2 } else { 1 };
            let Some(buffer_size) = (length as usize + 1).checked_mul(unit) else {
                return Ok(u64::MAX);
            };
            let Ok(buffer) = Scratch::new(state, &vec![0; buffer_size]) else {
                return Ok(u64::MAX);
            };
            call_proc(state, proc, hwnd, message, wparam, buffer.addr())?;
            let text = read_text(state, unicode, buffer.addr()).unwrap_or_default();
            Ok(write_truncated(state, wide, &text, lparam, length + 1).unwrap_or(u64::MAX))
        }
        WM_GETTEXT if lparam != 0 && wparam != 0 => {
            let unit = if unicode { 2 } else { 1 };
            let capacity = wparam.min(MAX_CHARS as u64 + 1);
            let Ok(buffer) = Scratch::new(state, &vec![0; capacity as usize * unit]) else {
                return Ok(0);
            };
            call_proc(state, proc, hwnd, message, capacity, buffer.addr())?;
            let text = read_text(state, unicode, buffer.addr()).unwrap_or_default();
            Ok(write_truncated(state, wide, &text, lparam, wparam).unwrap_or(0))
        }
        _ => call_proc(state, proc, hwnd, message, wparam, lparam),
    }
}

/// Sends `message` to `hwnd`, a window of this thread, in its own
/// encoding, as `BeginPaint` sends `WM_ERASEBKGND` and `UpdateWindow`
/// sends `WM_PAINT`. `Err` is a guest exit's code.
pub(super) fn send_here<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, u64> {
    let unicode = {
        let ws = state.windows.lock().expect("windows mutex");
        ws.window(hwnd).is_some_and(|w| w.unicode)
    };
    deliver(state, hwnd, message, wparam, lparam, unicode).map_err(|GuestExit(code)| code)
}

/// `SendMessage`, in the encoding `wide` says the caller's text is in.
pub(super) fn send_message<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
    wide: bool,
) -> Result<u64, SendError> {
    send(
        state,
        hwnd,
        message,
        wparam,
        lparam,
        wide,
        SendWait::Forever,
    )
}

/// Synchronous non-text notification, routed to the window's owning thread.
pub(super) fn send_notice<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, u64> {
    match send(
        state,
        hwnd,
        message,
        wparam,
        lparam,
        true,
        SendWait::Forever,
    ) {
        Ok(value) => Ok(value),
        Err(SendError::Exit(GuestExit(code))) => Err(code),
        _ => Ok(0),
    }
}

/// How a send to another thread's window waits for its answer.
#[derive(Clone, Copy)]
pub(super) enum SendWait {
    /// `SendMessage`: until it is answered.
    Forever,
    /// `SendMessageTimeout`: until it is answered or this passes.
    Until(Instant),
    /// `SendNotifyMessage`: not at all.
    NoReply,
}

/// `SendMessage` and its variants. On this thread the window procedure runs
/// now. For another thread's window the message is queued for that thread,
/// which runs it the next time it looks at its queue. Meanwhile this thread
/// waits, and runs any message sent *to it* in the meantime, which is
/// what keeps two threads sending to each other from deadlocking (Windows
/// does the same).
pub(super) fn send<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
    wide: bool,
    wait: SendWait,
) -> Result<u64, SendError> {
    let me = guest_thread::current_id();
    let owner = {
        let ws = state.windows.lock().expect("windows mutex");
        ws.window(hwnd).ok_or(SendError::InvalidWindow)?.thread
    };
    if owner == me {
        return Ok(deliver(state, hwnd, message, wparam, lparam, wide)?);
    }
    let wants_reply = !matches!(wait, SendWait::NoReply);
    let sent = Sent {
        id: 0,
        hwnd,
        message,
        wparam,
        lparam,
        from: me,
        wide,
        wants_reply,
    };
    let id = state
        .message_signal
        .signal(|| {
            state
                .windows
                .lock()
                .expect("windows mutex")
                .send_to(owner, sent)
        })
        .ok_or(SendError::InvalidWindow)?;
    if !wants_reply {
        return Ok(1);
    }
    let deadline = match wait {
        SendWait::Until(d) => Some(d),
        _ => None,
    };
    loop {
        let reply = RefCell::new(None);
        let incoming = RefCell::new(None);
        let outcome = state.message_signal.wait_until(
            || {
                let mut ws = state.windows.lock().expect("windows mutex");
                if let Some(r) = ws.take_reply(id) {
                    *reply.borrow_mut() = Some(r);
                } else if let Some(s) = ws.take_sent(me) {
                    *incoming.borrow_mut() = Some(s);
                } else {
                    return false;
                }
                true
            },
            deadline,
        );
        match outcome {
            WaitOutcome::Timeout => {
                state
                    .message_signal
                    .signal(|| state.windows.lock().expect("windows mutex").abandon(id));
                return Err(SendError::Timeout);
            }
            WaitOutcome::Shutdown => {
                return Err(SendError::Exit(GuestExit(u64::from(
                    state.exiting().unwrap_or(0),
                ))))
            }
            _ => {}
        }
        if let Some(r) = reply.into_inner() {
            return Ok(r);
        }
        if let Some(s) = incoming.into_inner() {
            run_sent(state, s)?;
        }
    }
}

/// Runs a message another thread sent this one, and answers it. A window
/// destroyed (or no longer this thread's) since it was sent answers 0.
fn run_sent<H: Host>(state: &State<'_, H>, sent: Sent) -> Result<(), GuestExit> {
    let me = guest_thread::current_id();
    let ours = {
        let ws = state.windows.lock().expect("windows mutex");
        ws.window(sent.hwnd).is_some_and(|w| w.thread == me)
    };
    state.emit(
        "MESSAGE.RECEIVE",
        guest_thread::call_event(),
        serde_json::json!({
            "hwnd": format!("{:#x}", sent.hwnd),
            "message": format!("{:#x}", sent.message),
            "from_thread": sent.from,
            "wants_reply": sent.wants_reply,
        }),
        serde_json::json!({ "delivered": ours }),
    );
    let result = if ours {
        deliver(
            state,
            sent.hwnd,
            sent.message,
            sent.wparam,
            sent.lparam,
            sent.wide,
        )?
    } else {
        0
    };
    state.message_signal.signal(|| {
        state
            .windows
            .lock()
            .expect("windows mutex")
            .finish_sent(me, result)
    });
    Ok(())
}

/// Runs every message sent to this thread that is waiting.
fn run_all_sent<H: Host>(state: &State<'_, H>) -> Result<(), GuestExit> {
    let me = guest_thread::current_id();
    loop {
        let next = state.windows.lock().expect("windows mutex").take_sent(me);
        match next {
            Some(s) => run_sent(state, s)?,
            None => return Ok(()),
        }
    }
}

/// Reports a failed send the way each message function does: zero, with
/// the last error saying why, or a stop if the guest exited.
pub(super) fn report_send<H: Host>(
    state: &State<'_, H>,
    call: &mut ImportCall,
    result: Result<u64, SendError>,
) {
    match result {
        Ok(value) => call.set_return_u64(value),
        Err(SendError::InvalidWindow) => fail(state, call, 0, ERROR_INVALID_WINDOW_HANDLE),
        Err(SendError::Timeout) => fail(state, call, 0, ERROR_TIMEOUT),
        Err(SendError::Exit(GuestExit(code))) => call.request_exit(code),
    }
}

// ---- default processing -------------------------------------------------------

/// `DefWindowProcA`/`W`: what a window does with a message its own
/// procedure passes on. `wide` is which of the two was called, and so how
/// text in `lparam` is encoded.
pub(super) fn default_proc<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
    wide: bool,
) -> Result<u64, GuestExit> {
    match message {
        WM_NCCREATE => {
            // The window's initial text is set here, from the
            // CREATESTRUCT's lpszName: documented, which is why a window
            // whose procedure swallows WM_NCCREATE has no title.
            let name = read_bytes(state, lparam, CREATESTRUCT_SIZE)
                .map(|cs| u64_at(&cs, 56))
                .filter(|&p| p >= ATOM_LIMIT)
                .and_then(|p| read_text(state, wide, p));
            if let Some(name) = name {
                set_window_text(state, hwnd, name);
            }
            Ok(1)
        }
        WM_SETTEXT => {
            let text = if lparam == 0 {
                String::new()
            } else {
                read_text(state, wide, lparam).unwrap_or_default()
            };
            Ok(u64::from(set_window_text(state, hwnd, text)))
        }
        WM_GETTEXT => {
            let text = window_text(state, hwnd).unwrap_or_default();
            Ok(write_truncated(state, wide, &text, lparam, wparam).unwrap_or(0))
        }
        WM_GETTEXTLENGTH => Ok(window_text(state, hwnd).map_or(0, |t| text_units(&t, wide))),
        WM_CLOSE => destroy(state, hwnd).map(|_| 0),
        // The window menu's (or the host's) close: WM_CLOSE, which the
        // program may refuse. Other system commands do nothing yet.
        // Activated: the window takes the keyboard focus (documented).
        input::WM_ACTIVATE if wparam & 0xFFFF != 0 => {
            input::set_focus(state, hwnd).map_err(GuestExit)?;
            Ok(0)
        }
        // Alt+F4: the window menu's Close.
        input::WM_SYSKEYDOWN if wparam == input::VK_F4 => {
            send_here(state, hwnd, place::WM_SYSCOMMAND, place::SC_CLOSE, 0).map_err(GuestExit)?;
            Ok(0)
        }
        place::WM_SYSCOMMAND if wparam & 0xFFF0 == place::SC_CLOSE => {
            send_here(state, hwnd, WM_CLOSE, 0, 0).map_err(GuestExit)?;
            Ok(0)
        }
        paint::WM_PAINT => {
            let send_erase = |h: u64, hdc: u64| send_here(state, h, paint::WM_ERASEBKGND, hdc, 0);
            paint::default_paint(state, hwnd, &send_erase).map_err(GuestExit)?;
            Ok(0)
        }
        paint::WM_ERASEBKGND => Ok(paint::erase_background(state, hwnd, wparam)),
        _ => Ok(0),
    }
}

/// Sets a window's text; a top-level window's surface shows it as its
/// title.
/// Sets a window's text (`WM_SETTEXT`'s work).
pub(super) fn set_window_text<H: Host>(state: &State<'_, H>, hwnd: u64, text: String) -> bool {
    let top_level = {
        let mut ws = state.windows.lock().expect("windows mutex");
        let Some(w) = ws.window_mut(hwnd) else {
            return false;
        };
        w.text = text.clone();
        w.parent == 0
    };
    if top_level {
        paint::set_surface_title(state, hwnd, &text);
    }
    true
}

pub(super) fn window_text<H: Host>(state: &State<'_, H>, hwnd: u64) -> Option<String> {
    let ws = state.windows.lock().expect("windows mutex");
    ws.window(hwnd).map(|w| w.text.clone())
}

// ---- creation and destruction -------------------------------------------------

/// Why `DestroyWindow` refused.
pub(super) enum DestroyError {
    InvalidWindow,
    OtherThread,
}

/// Destroys `hwnd` and every window under it: `WM_DESTROY` to each, parent
/// first, then `WM_NCDESTROY` to each, children first, then each is gone
/// (documented order). Destroying a window already being destroyed does
/// nothing more. The outer `Result` is a guest exit; the inner one a
/// refusal.
pub(super) fn destroy<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
) -> Result<Result<(), DestroyError>, GuestExit> {
    let (tree, owned) = {
        let mut ws = state.windows.lock().expect("windows mutex");
        let Some(w) = ws.window(hwnd) else {
            return Ok(Err(DestroyError::InvalidWindow));
        };
        if w.thread != guest_thread::current_id() {
            return Ok(Err(DestroyError::OtherThread));
        }
        if w.destroying {
            return Ok(Ok(()));
        }
        let tree: Vec<u64> = ws
            .subtree(hwnd)
            .into_iter()
            .filter(|h| ws.window(*h).is_some_and(|w| !w.destroying))
            .collect();
        for h in &tree {
            ws.window_mut(*h).expect("in the subtree").destroying = true;
        }
        let owned: Vec<u64> = tree.iter().flat_map(|h| ws.owned_by(*h)).collect();
        (tree, owned)
    };
    // Windows a destroyed window owns go first (documented).
    for o in owned {
        let _ = destroy(state, o)?;
    }
    for &h in &tree {
        if let Some(proc) = wndproc_of(state, h) {
            call_proc(state, proc, h, WM_DESTROY, 0, 0)?;
        }
    }
    for &h in tree.iter().rev() {
        if let Some(proc) = wndproc_of(state, h) {
            call_proc(state, proc, h, WM_NCDESTROY, 0, 0)?;
        }
        super::menu_ui::destroy_attached(state, h);
        super::dialog::forget(state, h);
        super::controls::forget(state, h);
        state
            .windows
            .lock()
            .expect("windows mutex")
            .remove_window(h);
        paint::destroy_surface(state, h);
    }
    Ok(Ok(()))
}

pub(super) fn wndproc_of<H: Host>(state: &State<'_, H>, hwnd: u64) -> Option<u64> {
    let ws = state.windows.lock().expect("windows mutex");
    ws.window(hwnd).map(|w| w.wndproc)
}

/// What `CreateWindowEx` asks for, decoded: the arguments of
/// `CreateWindowExA`/`W`, and what a dialog's template stands in for them.
pub(super) struct NewWindow {
    pub ex_style: u32,
    pub class: ClassName,
    /// The class argument as the guest's `CREATESTRUCT` shows it: a pointer
    /// in the caller's encoding, or an atom.
    pub class_ptr: u64,
    pub name: Option<String>,
    pub name_ptr: u64,
    pub style: u32,
    pub rect: Placement,
    pub parent: u64,
    pub menu: u64,
    pub instance: u64,
    pub param: u64,
    /// The caller's encoding (the `W` functions', or a dialog's).
    pub wide: bool,
    /// Make the window expect this encoding whatever its class was
    /// registered with, as the system's own classes do.
    pub unicode: Option<bool>,
}

/// Why creating a window failed.
pub(super) enum CreateError {
    /// `GetLastError`'s value.
    Code(u32),
    /// Its procedure refused it (`WM_NCCREATE` returned FALSE, or
    /// `WM_CREATE` returned -1): no error is set.
    Refused,
    /// The guest stopped inside a window procedure.
    Exit(u64),
}

impl From<GuestExit> for CreateError {
    fn from(e: GuestExit) -> Self {
        CreateError::Exit(e.0)
    }
}

/// `CreateWindowExA`/`W`. Sends `WM_NCCREATE` then `WM_CREATE`, each with
/// a `CREATESTRUCT` in the window's own encoding; `FALSE` from the first or
/// `-1` from the second destroys the window and fails the call.
fn create_window<H: Host>(state: &State<'_, H>, call: &mut ImportCall, wide: bool) {
    let (ex_style, class_ptr, name_ptr, style) = (
        call.u64(0) as u32,
        call.u64(1),
        call.u64(2),
        call.u64(3) as u32,
    );
    let rect = Placement {
        x: call.u64(4) as i32,
        y: call.u64(5) as i32,
        width: call.u64(6) as i32,
        height: call.u64(7) as i32,
    };
    let (parent, menu, instance, param) = (call.u64(8), call.u64(9), call.u64(10), call.u64(11));

    let Some(class) = class_name(state, wide, class_ptr) else {
        return fail(state, call, 0, ERROR_CANNOT_FIND_WND_CLASS);
    };
    let name = if name_ptr == 0 {
        None
    } else if name_ptr < ATOM_LIMIT {
        return fail(state, call, 0, ERROR_INVALID_PARAMETER); // resource ordinals: not implemented
    } else {
        match read_text(state, wide, name_ptr) {
            Some(n) => Some(n),
            None => return fail(state, call, 0, ERROR_NOACCESS),
        }
    };
    let class_label = match &class {
        ClassName::Name(name) => name.clone(),
        ClassName::Atom(atom) => format!("#{atom}"),
    };
    let created = create_window_with(
        state,
        NewWindow {
            ex_style,
            class,
            class_ptr,
            name,
            name_ptr,
            style,
            rect,
            parent,
            menu,
            instance,
            param,
            wide,
            unicode: None,
        },
    );
    match created {
        Ok(hwnd) => call.set_return_u64(hwnd),
        Err(CreateError::Code(code)) => {
            state.emit(
                "WINDOW.CREATE.FAILURE",
                guest_thread::call_event(),
                serde_json::json!({"class": class_label, "parent": format!("0x{parent:x}")}),
                serde_json::json!({"error": code, "reason": "error"}),
            );
            fail(state, call, 0, code);
        }
        Err(CreateError::Refused) => {
            state.emit(
                "WINDOW.CREATE.FAILURE",
                guest_thread::call_event(),
                serde_json::json!({"class": class_label, "parent": format!("0x{parent:x}")}),
                serde_json::json!({"reason": "window procedure refused creation"}),
            );
            call.set_return_u64(0);
        }
        Err(CreateError::Exit(code)) => call.request_exit(code),
    }
}

/// Creates a window and runs its creation messages; see [`create_window`].
pub(super) fn create_window_with<H: Host>(
    state: &State<'_, H>,
    new: NewWindow,
) -> Result<u64, CreateError> {
    let NewWindow {
        ex_style,
        class,
        class_ptr,
        name,
        name_ptr,
        style,
        rect,
        parent,
        menu,
        instance,
        param,
        wide,
        unicode: unicode_override,
    } = new;
    let (class_menu_name, class_menu_wide) = {
        let ws = state.windows.lock().expect("windows mutex");
        ws.class(&class.key())
            .map(|c| (c.menu_name, c.unicode))
            .unwrap_or((0, wide))
    };
    let menu = if parent == 0 && menu == 0 && class_menu_name != 0 {
        super::menu::class_menu(state, instance, class_menu_name, class_menu_wide)
            .map_err(CreateError::Code)?
    } else {
        menu
    };
    if style & tequila_window::metrics::WS_CHILD == 0
        && menu != 0
        && state.menus.lock().expect("menus mutex").get(menu).is_none()
    {
        return Err(CreateError::Code(1401));
    }
    let spec = WindowSpec {
        class: class.key(),
        style,
        ex_style,
        placement: rect,
        parent,
        id: menu,
        instance,
    };
    let created = state
        .windows
        .lock()
        .expect("windows mutex")
        .create_window(spec, guest_thread::current_id());
    let hwnd = match created {
        Ok(h) => h,
        Err(WindowError::ClassNotFound) => {
            return Err(CreateError::Code(ERROR_CANNOT_FIND_WND_CLASS))
        }
        Err(e) => return Err(CreateError::Code(error_code(e))),
    };
    if window_trace_enabled(state) {
        let details = state
            .windows
            .lock()
            .ok()
            .and_then(|windows| {
                windows.window(hwnd).map(|window| {
                    let class = windows
                        .class(&ClassKey::Atom(window.class_atom))
                        .map(|class| class.name.as_str())
                        .unwrap_or("<unknown>")
                        .to_owned();
                    (class, window.style, window.owner, window.parent, window.rect)
                })
            });
        if let Some((class, style, owner, parent, rect)) = details {
            if matches!(
                class.as_str(),
                "FMTEditPersonForm" | "FMTapiMessageDialog" | "FMTCustomPopupForm"
            ) {
                eprintln!(
                    "WINDOW-CREATE hwnd={hwnd:#x} class={class:?} style={style:#x} owner={owner:#x} parent={parent:#x} rect={rect:?}"
                );
            }
        }
    }
    // Visible top-level windows get host surfaces immediately. Hidden
    // utility windows acquire one if they are later shown or resized.
    let top_level = state
        .windows
        .lock()
        .expect("windows mutex")
        .window(hwnd)
        .is_some_and(|w| w.parent == 0);
    let visible = state
        .windows
        .lock()
        .expect("windows mutex")
        .window(hwnd)
        .is_some_and(|w| w.style & tequila_window::metrics::WS_VISIBLE != 0);
    if top_level && visible {
        paint::create_surface(state, hwnd);
    }
    let (proc, unicode) = {
        let mut ws = state.windows.lock().expect("windows mutex");
        let w = ws.window_mut(hwnd).expect("just created");
        // The system's own classes take the encoding of the function that
        // made the window, as Windows' do.
        let native = super::controls::is_native(w.wndproc);
        if let Some(unicode) = unicode_override.or(native.then_some(wide)) {
            w.unicode = unicode;
        }
        (w.wndproc, w.unicode)
    };

    // The CREATESTRUCT's strings, in the window's encoding: the caller's
    // own pointers when the encodings agree, converted copies otherwise.
    let converted_name = match (&name, unicode == wide) {
        (Some(n), false) => Scratch::text(state, n, unicode).ok(),
        _ => None,
    };
    let converted_class = match (&class, unicode == wide) {
        (ClassName::Name(n), false) => Scratch::text(state, n, unicode).ok(),
        _ => None,
    };
    let name_arg = converted_name.as_ref().map_or(name_ptr, Scratch::addr);
    let class_arg = converted_class.as_ref().map_or(class_ptr, Scratch::addr);
    let mut cs = Vec::with_capacity(CREATESTRUCT_SIZE);
    cs.extend(param.to_le_bytes());
    cs.extend(instance.to_le_bytes());
    cs.extend(menu.to_le_bytes());
    cs.extend(parent.to_le_bytes());
    // The position and size as placed, CW_USEDEFAULT resolved.
    let placed = state
        .windows
        .lock()
        .expect("windows mutex")
        .window(hwnd)
        .map(|w| w.rect)
        .unwrap_or_default();
    cs.extend(placed.height().to_le_bytes());
    cs.extend(placed.width().to_le_bytes());
    cs.extend(placed.top.to_le_bytes());
    cs.extend(placed.left.to_le_bytes());
    cs.extend(style.to_le_bytes());
    cs.extend(0u32.to_le_bytes()); // padding
    cs.extend(name_arg.to_le_bytes());
    cs.extend(class_arg.to_le_bytes());
    cs.extend(ex_style.to_le_bytes());
    cs.extend(0u32.to_le_bytes()); // padding
    let cs = match Scratch::new(state, &cs) {
        Ok(cs) => cs,
        Err(code) => {
            state
                .windows
                .lock()
                .expect("windows mutex")
                .remove_window(hwnd);
            return Err(CreateError::Code(code));
        }
    };

    if call_proc(state, proc, hwnd, WM_NCCREATE, 0, cs.addr())? == 0 {
        call_proc(state, proc, hwnd, WM_NCDESTROY, 0, 0)?;
        state
            .windows
            .lock()
            .expect("windows mutex")
            .remove_window(hwnd);
        paint::destroy_surface(state, hwnd);
        return Err(CreateError::Refused);
    }
    // WM_NCCREATE's procedure may have replaced the window procedure.
    let proc = wndproc_of(state, hwnd).unwrap_or(proc);
    if call_proc(state, proc, hwnd, WM_CREATE, 0, cs.addr())? as i64 == -1 {
        let _ = destroy(state, hwnd)?;
        return Err(CreateError::Refused);
    }
    // WM_SIZE and WM_MOVE, so it lays itself out before it shows.
    place::send_initial_size(state, hwnd).map_err(GuestExit)?;
    // Created visible: shown now, so it needs painting all over.
    state.message_signal.signal(|| {
        let mut ws = state.windows.lock().expect("windows mutex");
        if ws.is_visible(hwnd) {
            ws.invalidate_shown(hwnd);
        }
    });
    if state.windows.lock().expect("windows mutex").is_window(hwnd) {
        Ok(hwnd)
    } else {
        Err(CreateError::Refused)
    }
}

// ---- the message queue ----------------------------------------------------------

/// `GetMessage`/`PeekMessage`'s `hWnd` filter, or `None` for a handle that
/// is not a window.
fn window_filter<H: Host>(state: &State<'_, H>, hwnd: u64) -> Option<WindowFilter> {
    match hwnd {
        0 => Some(WindowFilter::Any),
        HWND_THREAD_ONLY => Some(WindowFilter::ThreadOnly),
        h if state.windows.lock().expect("windows mutex").is_window(h) => {
            Some(WindowFilter::Window(h))
        }
        _ => None,
    }
}

/// Writes a `MSG`. The cursor position is always (0, 0): there is no
/// cursor yet.
fn write_msg<H: Host>(state: &State<'_, H>, ptr: u64, m: &Message) -> bool {
    let mut bytes = Vec::with_capacity(MSG_SIZE);
    bytes.extend(m.hwnd.to_le_bytes());
    bytes.extend(u64::from(m.message).to_le_bytes()); // message + padding
    bytes.extend(m.wparam.to_le_bytes());
    bytes.extend(m.lparam.to_le_bytes());
    bytes.extend(m.time.to_le_bytes());
    bytes.extend(m.pt.0.to_le_bytes());
    bytes.extend(m.pt.1.to_le_bytes());
    bytes.extend([0u8; 4]); // lPrivate
    ptr != 0 && state.host.write(ptr as usize, &bytes).is_ok()
}

fn quit_message<H: Host>(state: &State<'_, H>, code: i32) -> Message {
    Message {
        hwnd: 0,
        message: WM_QUIT,
        wparam: code as i64 as u64,
        lparam: 0,
        time: state.tick_count() as u32,
        pt: state.windows.lock().expect("windows mutex").input.cursor,
    }
}

/// Shows or hides `hwnd` (`ShowWindow`, `SetWindowPos`'s show/hide
/// flags); returns whether it was visible, or `None` for a window that is
/// gone. Under the message signal lock: a shown window needs painting, which
/// wakes its thread's GetMessage.
pub(super) fn show<H: Host>(state: &State<'_, H>, hwnd: u64, visible: bool) -> Option<bool> {
    let (was_visible, top_level) = state.message_signal.signal(|| {
        let mut ws = state.windows.lock().expect("windows mutex");
        let was = ws.set_visible(hwnd, visible)?;
        Some((was, ws.window(hwnd).is_some_and(|w| w.parent == 0)))
    })?;
    if top_level {
        if visible {
            paint::create_surface(state, hwnd);
        }
        paint::set_surface_visible(state, hwnd, visible);
        if visible && super::state::render_timing_enabled() {
            let title = state
                .windows
                .lock()
                .ok()
                .and_then(|windows| windows.window(hwnd).map(|window| window.text.clone()))
                .unwrap_or_default();
            eprintln!(
                "RENDER-TIMING show elapsed_ms={} hwnd={hwnd:#x} title={title:?}",
                super::state::render_timing_ms()
            );
        }
    }
    if window_trace_enabled(state) {
        let (class, style, owner, rect) = state
            .windows
            .lock()
            .ok()
            .and_then(|windows| {
                windows.window(hwnd).map(|window| {
                    let class = windows
                        .class(&ClassKey::Atom(window.class_atom))
                        .map(|class| class.name.as_str())
                        .unwrap_or("<unknown>")
                        .to_owned();
                    (class, window.style, window.owner, window.rect)
                })
            })
            .unwrap_or_default();
        let has_surface = state
            .surfaces
            .lock()
            .is_ok_and(|surfaces| surfaces.contains_key(&hwnd));
        eprintln!(
            "WINDOW-SHOW hwnd={hwnd:#x} class={class:?} visible={visible} was_visible={was_visible} top_level={top_level} style={style:#x} owner={owner:#x} rect={rect:?} has_surface={has_surface}"
        );
    }
    Some(was_visible)
}

/// `WM_PAINT` for `hwnd`: made up when asked for, never queued.
fn paint_message<H: Host>(state: &State<'_, H>, hwnd: u64) -> Message {
    Message {
        hwnd,
        message: paint::WM_PAINT,
        wparam: 0,
        lparam: 0,
        time: state.tick_count() as u32,
        pt: state.windows.lock().expect("windows mutex").input.cursor,
    }
}

fn post<H: Host>(
    state: &State<'_, H>,
    thread: u32,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) {
    let m = Message {
        hwnd,
        message,
        wparam,
        lparam,
        time: state.tick_count() as u32,
        pt: state.windows.lock().expect("windows mutex").input.cursor,
    };
    // Under the message signal lock, so a thread blocked in GetMessage wakes.
    state
        .message_signal
        .signal(|| state.windows.lock().expect("windows mutex").post(thread, m));
}

fn message_filter<H: Host>(state: &State<'_, H>, call: &ImportCall) -> Option<Filter> {
    Some(Filter {
        window: window_filter(state, call.u64(1))?,
        min: call.u64(2) as u32,
        max: call.u64(3) as u32,
    })
}

/// `GetMessageA`/`W`: waits for a message the filter accepts, running any
/// messages other threads send this one while it waits (sent messages are
/// never returned, only run). Returns nonzero for a message, `0` for
/// `WM_QUIT`, `-1` for an error.
fn get_message<H: Host>(state: &State<'_, H>, call: &mut ImportCall) {
    let msg_ptr = call.u64(0);
    let Some(filter) = message_filter(state, call) else {
        return fail(state, call, u64::MAX, ERROR_INVALID_WINDOW_HANDLE);
    };
    match wait_message_for(state, &filter, &|| false) {
        Waited::Message(message, result) => {
            if !write_msg(state, msg_ptr, &message) {
                return fail(state, call, u64::MAX, ERROR_NOACCESS);
            }
            call.set_return_u64(result);
        }
        // The process is ending; this thread stops here.
        Waited::Stop(Some(code)) => call.request_exit(code),
        Waited::Stop(None) => {}
    }
}

/// What waiting for a message came to.
pub(super) enum Waited {
    /// A message, and `GetMessage`'s result for it: 1, or 0 for `WM_QUIT`.
    Message(Message, u64),
    /// The thread must stop, with this exit code if the process has one.
    Stop(Option<u64>),
}

/// Waits for a message `filter` accepts, running whatever other threads
/// send this one, and pumping the host's events, meanwhile: `GetMessage`,
/// and the loops that stand in for one (a modal dialog's). `stop` is asked
/// each time the wait wakes; once it says so the wait ends with
/// `Waited::Stop(None)`, whatever else is queued.
pub(super) fn wait_message_for<H: Host>(
    state: &State<'_, H>,
    filter: &Filter,
    stop: &dyn Fn() -> bool,
) -> Waited {
    let thread = guest_thread::current_id();
    state
        .windows
        .lock()
        .expect("windows mutex")
        .ensure_queue(thread);
    let next = loop {
        let found = RefCell::new(None);
        let incoming = RefCell::new(None);
        if let Err(code) = place::pump_host_events(state) {
            return Waited::Stop(Some(code));
        }
        let host = RefCell::new(false);
        let stopped = RefCell::new(false);
        let arrived = wait_with_timers(state, thread, || {
            if stop() {
                *stopped.borrow_mut() = true;
                return true;
            }
            if place::host_events_pending(state) {
                *host.borrow_mut() = true;
                return true;
            }
            let mut ws = state.windows.lock().expect("windows mutex");
            if let Some(s) = ws.take_sent(thread) {
                *incoming.borrow_mut() = Some(s);
                return true;
            }
            let next = ws.next(thread, filter, true, state.tick_count());
            let got = next.is_some();
            *found.borrow_mut() = next;
            got
        });
        if !arrived {
            return Waited::Stop(state.exiting().map(u64::from));
        }
        if stopped.into_inner() {
            return Waited::Stop(None);
        }
        if host.into_inner() {
            continue; // pumped at the top of the loop
        }
        if let Some(s) = incoming.into_inner() {
            if let Err(GuestExit(code)) = run_sent(state, s) {
                return Waited::Stop(Some(code));
            }
            continue;
        }
        break found.into_inner().expect("arrived");
    };
    match next {
        Next::Message(m) => Waited::Message(m, 1),
        Next::Quit(code) => Waited::Message(quit_message(state, code), 0),
        Next::Paint(hwnd) => Waited::Message(paint_message(state, hwnd), 1),
    }
}

/// `DispatchMessage`: calls the message's window procedure and returns its
/// result. A `WM_TIMER` with a `TIMERPROC` calls that instead, window or
/// not, as long as it really is that timer's (Windows checks, so a forged
/// `WM_TIMER` cannot call arbitrary code). Posted messages are not
/// converted between ANSI and wide.
pub(super) fn dispatch<H: Host>(state: &State<'_, H>, m: &Message) -> Result<u64, CreateError> {
    let timing_started = super::state::render_timing_enabled().then(std::time::Instant::now);
    let Message {
        hwnd,
        message,
        wparam,
        lparam,
        ..
    } = *m;
    if (message == WM_COMMAND
        || message == input::WM_LBUTTONDOWN
        || message == input::WM_LBUTTONUP
        || message == input::WM_LBUTTONDBLCLK)
        && super::state::input_trace_enabled(state)
    {
        let description = {
            let ws = state.windows.lock().expect("windows mutex");
            ws.window(hwnd).map(|window| {
                let class = ws
                    .class(&ClassKey::Atom(window.class_atom))
                    .map(|class| class.name.as_str())
                    .unwrap_or("<unknown>");
                format!(
                    "class={class:?} style={:#x} id={:#x}",
                    window.style, window.id
                )
            })
        };
        if message == WM_COMMAND {
            eprintln!(
                "WINDOW-DISPATCH hwnd={hwnd:#x} {description:?} message=WM_COMMAND code={} id={:#x} control={lparam:#x}",
                (wparam >> 16) & 0xffff,
                wparam & 0xffff,
            );
        } else {
            eprintln!(
                "WINDOW-DISPATCH hwnd={hwnd:#x} {description:?} message={message:#x} wparam={wparam:#x} lparam={lparam:#x}"
            );
        }
    }
    if message == tequila_window::TIMER_MESSAGE && lparam != 0 {
        let known = state
            .windows
            .lock()
            .expect("windows mutex")
            .has_timer_proc(hwnd, wparam, lparam);
        if !known {
            return Ok(0);
        }
        let now = state.tick_count() & 0xFFFF_FFFF;
        return call_guest(lparam, &[hwnd, u64::from(message), wparam, now])
            .map(|_| 0)
            .map_err(CreateError::Exit);
    }
    if hwnd == 0 {
        return Ok(0); // a thread message: no window to go to
    }
    let Some(proc) = wndproc_of(state, hwnd) else {
        return Err(CreateError::Code(ERROR_INVALID_WINDOW_HANDLE));
    };
    let paint_profile = if message == paint::WM_PAINT && timing_started.is_some() {
        Some(crate::imports::PaintProfileGuard::start(hwnd))
    } else {
        None
    };
    let input_trace = (super::state::input_trace_enabled(state)
        && matches!(message, input::WM_LBUTTONDOWN | input::WM_LBUTTONUP))
    .then(crate::imports::InputMessageImportTrace::start);
    let result = call_proc(state, proc, hwnd, message, wparam, lparam)?;
    drop(input_trace);
    drop(paint_profile);
    if let Some(started) = timing_started {
        let elapsed = started.elapsed();
        if elapsed >= std::time::Duration::from_millis(20) {
            let title = state
                .windows
                .lock()
                .ok()
                .and_then(|windows| windows.window(hwnd).map(|w| w.text.clone()))
                .unwrap_or_default();
            eprintln!("RENDER-SLOW dispatch hwnd={hwnd:#x} title={title:?} message={message:#x} elapsed_us={}", elapsed.as_micros());
        }
    }
    Ok(result)
}

/// `PeekMessageA`/`W`: runs any messages sent to this thread, then looks
/// for a posted one without waiting.
fn peek_message<H: Host>(state: &State<'_, H>, call: &mut ImportCall) {
    let (msg_ptr, flags) = (call.u64(0), call.u64(4) as u32);
    let Some(filter) = message_filter(state, call) else {
        return fail(state, call, 0, ERROR_INVALID_WINDOW_HANDLE);
    };
    let thread = guest_thread::current_id();
    state
        .windows
        .lock()
        .expect("windows mutex")
        .ensure_queue(thread);
    if let Err(code) = place::pump_host_events(state) {
        return call.request_exit(code);
    }
    if let Err(GuestExit(code)) = run_all_sent(state) {
        return call.request_exit(code);
    }
    let next = state.windows.lock().expect("windows mutex").next(
        thread,
        &filter,
        flags & PM_REMOVE != 0,
        state.tick_count(),
    );
    let message = match next {
        None => return call.set_return_u64(0),
        Some(Next::Message(m)) => m,
        Some(Next::Quit(code)) => quit_message(state, code),
        Some(Next::Paint(hwnd)) => paint_message(state, hwnd),
    };
    if !write_msg(state, msg_ptr, &message) {
        return fail(state, call, 0, ERROR_NOACCESS);
    }
    call.set_return_u64(1);
}

/// Waits (through the dispatcher) until `condition` holds, waking in time
/// for `thread`'s next timer to fall due, and whenever its timers change,
/// so `condition` sees it. `false` if the process is ending.
fn wait_with_timers<H: Host>(
    state: &State<'_, H>,
    thread: u32,
    condition: impl Fn() -> bool,
) -> bool {
    loop {
        let due = state
            .windows
            .lock()
            .expect("windows mutex")
            .next_timer_due(thread);
        let deadline = due.map(|due| {
            Instant::now() + Duration::from_millis(due.saturating_sub(state.tick_count()))
        });
        // `condition` may take what it finds (GetMessage's does), so it is
        // asked once per wake-up and its answer remembered, never asked
        // again to find out why the wait ended.
        let held = std::cell::Cell::new(false);
        let outcome = state.message_signal.wait_until(
            || {
                held.set(condition());
                held.get()
                    || state
                        .windows
                        .lock()
                        .expect("windows mutex")
                        .next_timer_due(thread)
                        != due
            },
            deadline,
        );
        match outcome {
            WaitOutcome::Shutdown => return false,
            _ if held.get() => return true,
            // A timer fell due, or the timers changed: look again.
            _ => continue,
        }
    }
}

/// `WaitMessage`: waits until something new arrives in this thread's queue
/// (running sent messages as they come), then marks it seen.
fn wait_message<H: Host>(state: &State<'_, H>, call: &mut ImportCall) {
    let thread = guest_thread::current_id();
    state
        .windows
        .lock()
        .expect("windows mutex")
        .ensure_queue(thread);
    let incoming = RefCell::new(None);
    if let Err(code) = place::pump_host_events(state) {
        return call.request_exit(code);
    }
    let arrived = wait_with_timers(state, thread, || {
        if place::host_events_pending(state) {
            return true; // the caller's next look at its queue acts on it
        }
        let mut ws = state.windows.lock().expect("windows mutex");
        if let Some(s) = ws.take_sent(thread) {
            *incoming.borrow_mut() = Some(s);
            return true;
        }
        let fresh = ws.has_input(thread, true, state.tick_count());
        if fresh {
            ws.mark_seen(thread);
        }
        fresh
    });
    if !arrived {
        if let Some(code) = state.exiting() {
            call.request_exit(u64::from(code));
        }
        return;
    }
    if let Some(s) = incoming.into_inner() {
        if let Err(GuestExit(code)) = run_sent(state, s) {
            return call.request_exit(code);
        }
    }
    call.set_return_u64(1);
}

/// A thread's message queue as something a kernel wait can include: what
/// `MsgWaitForMultipleObjects` adds after the handles. Signaled when the
/// queue has new input (or, with `MWMO_INPUTAVAILABLE`, any input). Being
/// waited on changes nothing.
struct QueueInput<'a> {
    windows: &'a Mutex<WindowSystem>,
    host_events: &'a place::HostEvents,
    thread: u32,
    only_new: bool,
    /// The tick count the wait started at: a timer due by then counts.
    now: u64,
}

impl Waitable for QueueInput<'_> {
    fn poll(&self, _waiter: u32) -> Poll {
        if !self
            .host_events
            .lock()
            .expect("host events mutex")
            .is_empty()
        {
            return Poll::Signaled;
        }
        let ws = self.windows.lock().expect("windows mutex");
        if ws.has_input(self.thread, self.only_new, self.now) {
            Poll::Signaled
        } else {
            Poll::NotSignaled
        }
    }

    fn acquire(&self, _waiter: u32) {}
}

/// `MsgWaitForMultipleObjects[Ex]`: a kernel wait on `handles` plus this
/// thread's queue. The queue satisfies it as index `handles.len()`.
fn msg_wait<H: Host>(
    state: &State<'_, H>,
    call: &mut ImportCall,
    handles: &[u64],
    milliseconds: u32,
    wake_mask: u32,
    flags: u32,
) {
    let resolved = match resolve_waitables(state, handles, flags & MWMO_WAITALL != 0) {
        Ok(r) => r,
        Err(code) => return fail(state, call, WAIT_FAILED, code),
    };
    let thread = guest_thread::current_id();
    state
        .windows
        .lock()
        .expect("windows mutex")
        .ensure_queue(thread);
    // Waited for in slices that end when the thread's next timer falls due,
    // so a due timer counts as input like anything else.
    let deadline = (milliseconds != INFINITE)
        .then(|| Instant::now() + Duration::from_millis(u64::from(milliseconds)));
    let outcome = loop {
        let now = state.tick_count();
        let queue = QueueInput {
            windows: &state.windows,
            host_events: &state.host_events,
            thread,
            only_new: flags & MWMO_INPUTAVAILABLE == 0,
            now,
        };
        let mut objects: Vec<&dyn Waitable> = resolved
            .iter()
            .map(|r| r.object.object().as_waitable().expect("checked"))
            .collect();
        // A wake mask of 0 asks for no kind of input, so the queue never
        // satisfies the wait (INFERRED).
        if wake_mask != 0 {
            objects.push(&queue);
        }
        let timer = (wake_mask != 0)
            .then(|| {
                state
                    .windows
                    .lock()
                    .expect("windows mutex")
                    .next_timer_due(thread)
            })
            .flatten()
            .map(|due| Instant::now() + Duration::from_millis(due.saturating_sub(now).max(1)));
        let until = match (deadline, timer) {
            (Some(d), Some(t)) => Some(d.min(t)),
            (d, t) => d.or(t),
        };
        let slice = until.map(|u| u.saturating_duration_since(Instant::now()));
        match state
            .dispatcher
            .wait(&objects, flags & MWMO_WAITALL != 0, slice, thread)
        {
            WaitOutcome::Timeout if deadline.is_none_or(|d| Instant::now() < d) => continue,
            outcome => break outcome,
        }
    };
    match outcome {
        WaitOutcome::Signaled(i) => call.set_return_u64(i as u64),
        WaitOutcome::Abandoned(i) => call.set_return_u64(WAIT_ABANDONED_0 + i as u64),
        WaitOutcome::Timeout => call.set_return_u64(WAIT_TIMEOUT),
        WaitOutcome::Shutdown => {
            call.request_exit(u64::from(state.exiting().unwrap_or(0)));
        }
    }
}

// ---- window longs ---------------------------------------------------------------

/// `Get`/`SetWindowLong[Ptr]`: `pointer` is whether it is the `Ptr` form
/// (64-bit values) or the 32-bit one; `wide` is only consulted when the
/// window procedure is replaced, which makes the window ANSI or Unicode to
/// match. `value` is `None` to read. Returns the old value, or the Windows
/// error to fail with.
fn window_long<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    index: i32,
    value: Option<u64>,
    pointer: bool,
    wide: bool,
) -> Result<u64, u32> {
    let mut ws = state.windows.lock().expect("windows mutex");
    let w = ws.window_mut(hwnd).ok_or(ERROR_INVALID_WINDOW_HANDLE)?;
    // The pointer-sized indexes have no 32-bit form on 64-bit Windows,
    // except GWLP_USERDATA, which GetWindowLong reads (truncated) anyway.
    if !pointer && matches!(index, GWLP_WNDPROC | GWLP_HINSTANCE | GWLP_HWNDPARENT) {
        return Err(ERROR_INVALID_INDEX);
    }
    let old = match index {
        i if i >= 0 => {
            let size = if pointer { 8 } else { 4 };
            let offset = i as usize;
            match value {
                None => w.extra_get(offset, size),
                Some(v) => w.extra_set(offset, size, v),
            }
            .ok_or(ERROR_INVALID_INDEX)?
        }
        GWLP_WNDPROC => {
            let old = w.wndproc;
            if let Some(v) = value {
                w.wndproc = v;
                w.unicode = wide;
            }
            old
        }
        GWLP_HINSTANCE => swap(&mut w.instance, value),
        GWLP_HWNDPARENT if value.is_none() => w.parent,
        GWLP_ID => swap(&mut w.id, value),
        GWL_STYLE => {
            let old = w.style;
            w.style = value.map_or(old, |v| v as u32);
            u64::from(old)
        }
        GWL_EXSTYLE => {
            let old = w.ex_style;
            w.ex_style = value.map_or(old, |v| v as u32);
            u64::from(old)
        }
        GWLP_USERDATA => swap(&mut w.user_data, value),
        _ => return Err(ERROR_INVALID_INDEX),
    };
    // A LONG result is sign-extended, as the 32-bit functions return it.
    Ok(if pointer {
        old
    } else {
        old as i32 as i64 as u64
    })
}

/// Replaces `field` with `value`, if there is one; returns what it was.
fn swap(field: &mut u64, value: Option<u64>) -> u64 {
    let old = *field;
    *field = value.unwrap_or(old);
    old
}

// ---- registration -----------------------------------------------------------------

/// Reads a `WNDCLASSEX` (`ex`) or `WNDCLASS` into a [`Class`]; the error is
/// the one `RegisterClass[Ex]` fails with.
fn read_class<H: Host>(state: &State<'_, H>, ptr: u64, ex: bool, wide: bool) -> Result<Class, u32> {
    let size = if ex { WNDCLASSEX_SIZE } else { WNDCLASS_SIZE };
    let b = read_bytes(state, ptr, size).ok_or(ERROR_NOACCESS)?;
    // WNDCLASSEX begins with cbSize, and is otherwise WNDCLASS shifted by
    // nothing: both put style at 4 (EX) / 0, then the procedure at 8.
    if ex && u32_at(&b, 0) as usize != WNDCLASSEX_SIZE {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let style = if ex { u32_at(&b, 4) } else { u32_at(&b, 0) };
    let (class_extra, window_extra) = (u32_at(&b, 16) as i32, u32_at(&b, 20) as i32);
    if !(0..=MAX_EXTRA).contains(&class_extra) || !(0..=MAX_EXTRA).contains(&window_extra) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name_ptr = u64_at(&b, 64);
    if name_ptr < ATOM_LIMIT {
        return Err(ERROR_INVALID_PARAMETER); // registering by a global atom: not implemented
    }
    let name = read_text(state, wide, name_ptr).ok_or(ERROR_NOACCESS)?;
    Ok(Class {
        name,
        atom: 0,
        style,
        wndproc: u64_at(&b, 8),
        class_extra: class_extra as u32,
        window_extra: window_extra as u32,
        instance: u64_at(&b, 24),
        icon: u64_at(&b, 32),
        cursor: u64_at(&b, 40),
        background: u64_at(&b, 48),
        menu_name: u64_at(&b, 56),
        small_icon: if ex { u64_at(&b, 72) } else { 0 },
        extra_bytes: Vec::new(), // zeroed by register_class
        unicode: wide,
    })
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for (name, argc) in [
        ("RegisterTouchWindow", 2usize),
        ("UnregisterTouchWindow", 1),
    ] {
        let s = state.clone();
        registry.register(
            "WINDOW.TOUCH.REGISTER",
            Evidence::Documented,
            DLLS,
            name,
            argc,
            move |call| {
                if !s
                    .windows
                    .lock()
                    .expect("windows mutex")
                    .is_window(call.u64(0))
                {
                    return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
                }
                // Tequila has no touch input backend; keep the API's
                // registration lifecycle successful for apps that probe it.
                call.set_return_u64(1);
            },
        );
    }

    for (name, wide, operation) in [
        ("GetPropA", false, 0u8),
        ("GetPropW", true, 0),
        ("SetPropA", false, 1),
        ("SetPropW", true, 1),
        ("RemovePropA", false, 2),
        ("RemovePropW", true, 2),
    ] {
        let s = state.clone();
        let (behavior, argc) = match operation {
            0 => ("WINDOW.PROPERTY.GET", 2),
            1 => ("WINDOW.PROPERTY.SET", 3),
            _ => ("WINDOW.PROPERTY.REMOVE", 2),
        };
        registry.register(
            behavior,
            Evidence::Documented,
            DLLS,
            name,
            argc,
            move |call| {
                let hwnd = call.u64(0);
                let name_ptr = call.u64(1);
                let property = if name_ptr >> 16 == 0 {
                    format!("#{:04x}", name_ptr as u16)
                } else if wide {
                    match read_wide(s.host, name_ptr as usize, 32_767) {
                        Ok(value) => value,
                        Err(_) => return call.set_return_u64(0),
                    }
                } else {
                    match read_ansi(s.host, name_ptr as usize, 32_767) {
                        Ok(value) => value,
                        Err(_) => return call.set_return_u64(0),
                    }
                };
                if !s.windows.lock().expect("windows mutex").is_window(hwnd) {
                    return call.set_return_u64(0);
                }
                let key = (hwnd, property);
                let result = match operation {
                    0 => *s
                        .window_properties
                        .lock()
                        .expect("window properties mutex")
                        .get(&key)
                        .unwrap_or(&0),
                    1 => {
                        let value = call.u64(2);
                        s.window_properties
                            .lock()
                            .expect("window properties mutex")
                            .insert(key, value);
                        1
                    }
                    _ => s
                        .window_properties
                        .lock()
                        .expect("window properties mutex")
                        .remove(&key)
                        .unwrap_or(0),
                };
                call.set_return_u64(result);
            },
        );
    }
    for (name, argc) in [
        ("ChangeWindowMessageFilterEx", 4),
        ("ChangeWindowMessageFilter", 3),
    ] {
        registry.register(
            "WINDOW.MESSAGE.FILTER",
            Evidence::Documented,
            DLLS,
            name,
            argc,
            |call| call.set_return_u64(1),
        );
    }
    let s = state.clone();
    registry.register(
        "WINDOW.COMPOSITION.DWM",
        Evidence::Documented,
        &["dwmapi.dll"],
        "DwmIsCompositionEnabled",
        1,
        move |call| {
            let output = call.u64(0) as usize;
            if output == 0 || s.host.write(output, &1u32.to_le_bytes()).is_err() {
                return call.set_return_u64(0x8007_0057);
            }
            call.set_return_u64(0);
        },
    );
    for (name, argc) in [
        ("DwmSetWindowAttribute", 4),
        ("DwmGetWindowAttribute", 4),
        ("DwmFlush", 0),
    ] {
        registry.register(
            "WINDOW.COMPOSITION.DWM",
            Evidence::Inferred,
            &["dwmapi.dll"],
            name,
            argc,
            |call| call.set_return_u64(0),
        );
    }
    registry.register(
        "WINDOW.DESKTOP.GET",
        Evidence::Documented,
        DLLS,
        "GetDesktopWindow",
        0,
        |call| call.set_return_u64(DESKTOP_WINDOW),
    );
    // void DragAcceptFiles(HWND, BOOL): accepts the shell's drop enablement
    // request. Tequila has no host file-drop event source yet.
    let s = state.clone();
    registry.register(
        "WINDOW.DRAG.ACCEPT",
        Evidence::Documented,
        &["shell32.dll"],
        "DragAcceptFiles",
        2,
        move |call| {
            if call.u64(0) != 0
                && s.windows
                    .lock()
                    .expect("windows mutex")
                    .window(call.u64(0))
                    .is_none()
            {
                return;
            }
        },
    );

    // ATOM RegisterClassExA/W(const WNDCLASSEX *), RegisterClassA/W(const WNDCLASS *)
    for (function, ex, wide) in [
        ("RegisterClassExA", true, false),
        ("RegisterClassExW", true, true),
        ("RegisterClassA", false, false),
        ("RegisterClassW", false, true),
    ] {
        let s = state.clone();
        registry.register(
            WINDOW_CLASS_REGISTER,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let class = match read_class(&s, call.u64(0), ex, wide) {
                    Ok(c) => c,
                    Err(code) => return fail(&s, call, 0, code),
                };
                match s
                    .windows
                    .lock()
                    .expect("windows mutex")
                    .register_class(class)
                {
                    Ok(atom) => call.set_return_u64(u64::from(atom)),
                    Err(e) => fail(&s, call, 0, error_code(e)),
                }
            },
        );
    }

    // BOOL GetClassInfo[Ex]A/W(HINSTANCE, class name or atom, WNDCLASS*)
    for (function, ex, wide) in [
        ("GetClassInfoA", false, false),
        ("GetClassInfoW", false, true),
        ("GetClassInfoExA", true, false),
        ("GetClassInfoExW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            "WINDOW.CLASS.INFO",
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let instance = call.u64(0);
                let name_ptr = call.u64(1);
                let output = call.u64(2) as usize;
                let Some(name) = class_name(&s, wide, name_ptr) else {
                    return call.set_return_u64(0);
                };
                let class = {
                    let windows = s.windows.lock().expect("windows mutex");
                    windows
                        .class(&name.key())
                        .filter(|class| instance == 0 || class.instance == instance)
                        .cloned()
                };
                let Some(class) = class else {
                    return call.set_return_u64(0);
                };
                if output == 0 {
                    return call.set_return_u64(0);
                }
                let mut bytes = vec![0u8; if ex { WNDCLASSEX_SIZE } else { WNDCLASS_SIZE }];
                if ex {
                    bytes[0..4].copy_from_slice(&(WNDCLASSEX_SIZE as u32).to_le_bytes());
                }
                let base = usize::from(ex) * 4;
                bytes[base..base + 4].copy_from_slice(&class.style.to_le_bytes());
                bytes[base + 8..base + 16].copy_from_slice(&class.wndproc.to_le_bytes());
                bytes[base + 16..base + 20].copy_from_slice(&class.class_extra.to_le_bytes());
                bytes[base + 20..base + 24].copy_from_slice(&class.window_extra.to_le_bytes());
                bytes[base + 24..base + 32].copy_from_slice(&class.instance.to_le_bytes());
                bytes[base + 32..base + 40].copy_from_slice(&class.icon.to_le_bytes());
                bytes[base + 40..base + 48].copy_from_slice(&class.cursor.to_le_bytes());
                bytes[base + 48..base + 56].copy_from_slice(&class.background.to_le_bytes());
                bytes[base + 56..base + 64].copy_from_slice(&class.menu_name.to_le_bytes());
                bytes[base + 64..base + 72].copy_from_slice(&name_ptr.to_le_bytes());
                if ex {
                    bytes[72..80].copy_from_slice(&class.small_icon.to_le_bytes());
                }
                call.set_return_u64(u64::from(s.host.write(output, &bytes).is_ok()));
            },
        );
    }

    // UINT RegisterWindowMessageA/W(LPCTSTR): a stable process-unique
    // message identifier in the registered-message range.
    for (function, wide) in [
        ("RegisterWindowMessageA", false),
        ("RegisterWindowMessageW", true),
    ] {
        let s = state.clone();
        registry.register(
            "WINDOW.MESSAGE.REGISTER",
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let Some(name) = read_text(&s, wide, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                let mut messages = s
                    .registered_messages
                    .lock()
                    .expect("registered messages mutex");
                let key = name.to_lowercase();
                if let Some(&id) = messages.0.get(&key) {
                    return call.set_return_u64(u64::from(id));
                }
                if messages.1 > 0xffff {
                    return call.set_return_u64(0);
                }
                let id = messages.1;
                messages.1 += 1;
                messages.0.insert(key, id);
                call.set_return_u64(u64::from(id));
            },
        );
    }

    // BOOL UnregisterClassA/W(LPCSTR lpClassName, HINSTANCE)
    for (function, wide) in [("UnregisterClassA", false), ("UnregisterClassW", true)] {
        let s = state.clone();
        registry.register(
            WINDOW_CLASS_UNREGISTER,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let Some(name) = class_name(&s, wide, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_CLASS_DOES_NOT_EXIST);
                };
                let result = s
                    .windows
                    .lock()
                    .expect("windows mutex")
                    .unregister_class(&name.key());
                match result {
                    Ok(()) => call.set_return_u64(1),
                    Err(e) => fail(&s, call, 0, error_code(e)),
                }
            },
        );
    }

    // HWND CreateWindowExA/W(DWORD, LPCSTR, LPCSTR, DWORD, int, int, int,
    //                        int, HWND, HMENU, HINSTANCE, LPVOID)
    for (function, wide) in [("CreateWindowExA", false), ("CreateWindowExW", true)] {
        let s = state.clone();
        registry.register(
            WINDOW_CREATE,
            Evidence::Documented,
            DLLS,
            function,
            12,
            move |call| create_window(&s, call, wide),
        );
    }

    // BOOL DestroyWindow(HWND)
    let s = state.clone();
    registry.register(
        WINDOW_DESTROY,
        Evidence::Documented,
        DLLS,
        "DestroyWindow",
        1,
        move |call| {
            match destroy(&s, call.u64(0)) {
                Ok(Ok(())) => call.set_return_u64(1),
                Ok(Err(DestroyError::InvalidWindow)) => {
                    fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE)
                }
                // Documented: a thread cannot destroy another thread's window.
                Ok(Err(DestroyError::OtherThread)) => fail(&s, call, 0, ERROR_ACCESS_DENIED),
                Err(GuestExit(code)) => call.request_exit(code),
            }
        },
    );

    // BOOL IsWindow(HWND)
    let s = state.clone();
    registry.register(
        WINDOW_QUERY,
        Evidence::Documented,
        DLLS,
        "IsWindow",
        1,
        move |call| {
            let exists = call.u64(0) == DESKTOP_WINDOW
                || s.windows
                    .lock()
                    .expect("windows mutex")
                    .is_window(call.u64(0));
            call.set_return_u64(u64::from(exists));
        },
    );

    // DWORD GetWindowThreadProcessId(HWND, LPDWORD): the creating thread
    // for a known window and this process's ID when the optional output is
    // supplied.
    let s = state.clone();
    registry.register(
        WINDOW_QUERY,
        Evidence::Documented,
        DLLS,
        "GetWindowThreadProcessId",
        2,
        move |call| {
            let hwnd = call.u64(0);
            let thread = s
                .windows
                .lock()
                .expect("windows mutex")
                .window(hwnd)
                .map(|window| window.thread);
            let Some(thread) = thread else {
                return call.set_return_u64(0);
            };
            let process_id = call.u64(1);
            if process_id != 0
                && s.host
                    .write(process_id as usize, &guest_thread::PROCESS_ID.to_le_bytes())
                    .is_err()
            {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(u64::from(thread));
        },
    );

    // BOOL ShowWindow(HWND, int nCmdShow): whether it was visible before.
    // Only WS_VISIBLE changes; see docs/BEHAVIOR_LEDGER.md.
    let s = state.clone();
    registry.register(
        WINDOW_SHOW,
        Evidence::Documented,
        DLLS,
        "ShowWindow",
        2,
        move |call| {
            let (hwnd, command) = (call.u64(0), call.u64(1) as u32);
            trace_visibility_api(
                &s,
                hwnd,
                "ShowWindow",
                if command == SW_HIDE { "hide" } else { "show" },
                call.return_address(),
            );
            let Some(was_visible) = show(&s, hwnd, command != SW_HIDE) else {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            };
            // SW_SHOWNORMAL, SW_SHOWMAXIMIZED, SW_SHOW, SW_RESTORE and
            // SW_SHOWDEFAULT also activate a top-level window (documented);
            // the NA/NOACTIVATE forms do not.
            let top_level = s
                .windows
                .lock()
                .expect("windows mutex")
                .window(hwnd)
                .is_some_and(|w| w.parent == 0);
            if top_level && matches!(command, 1 | 3 | 5 | 9 | 10) {
                if let Err(code) = input::activate(&s, hwnd) {
                    return call.request_exit(code);
                }
                paint::focus_surface(&s, hwnd);
            }
            call.set_return_u64(u64::from(was_visible));
        },
    );

    // HWND SetParent(HWND child, HWND new_parent): update the parent
    // relationship without changing WS_CHILD/WS_POPUP, as the Win32 API
    // requires. The caller is responsible for making style changes when it
    // wants child-window behavior as well.
    let s = state.clone();
    registry.register(
        WINDOW_PARENT_SET,
        Evidence::Documented,
        DLLS,
        "SetParent",
        2,
        move |call| {
            let (hwnd, new_parent) = (call.u64(0), call.u64(1));
            let mut windows = s.windows.lock().expect("windows mutex");
            if !windows.is_window(hwnd) || (new_parent != 0 && !windows.is_window(new_parent)) {
                drop(windows);
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            }
            if new_parent != 0 && windows.subtree(hwnd).contains(&new_parent) {
                drop(windows);
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            let Some(window) = windows.window_mut(hwnd) else {
                drop(windows);
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            };
            let (style, old_parent) = (
                window.style,
                std::mem::replace(&mut window.parent, new_parent),
            );
            drop(windows);
            if window_trace_enabled(&s) {
                eprintln!(
                    "WINDOW-SET-PARENT hwnd={hwnd:#x} new_parent={new_parent:#x} old_parent={old_parent:#x} style={style:#x}"
                );
            }
            // SetParent can return NULL on success when the old parent was
            // NULL. Clear last error in that case so callers can distinguish
            // it from failure, as the Win32 API requires.
            if old_parent == 0 {
                s.set_last_error(0);
            }
            call.set_return_u64(old_parent);
        },
    );

    // LONG_PTR GetWindowLongPtrA/W(HWND, int), LONG GetWindowLongA/W(HWND, int)
    // LONG_PTR SetWindowLongPtrA/W(HWND, int, LONG_PTR), LONG SetWindowLongA/W(HWND, int, LONG)
    for (function, set, pointer, wide) in [
        ("GetWindowLongPtrA", false, true, false),
        ("GetWindowLongPtrW", false, true, true),
        ("GetWindowLongA", false, false, false),
        ("GetWindowLongW", false, false, true),
        ("SetWindowLongPtrA", true, true, false),
        ("SetWindowLongPtrW", true, true, true),
        ("SetWindowLongA", true, false, false),
        ("SetWindowLongW", true, false, true),
    ] {
        let s = state.clone();
        let (behavior, arity) = if set {
            (WINDOW_LONG_SET, 3)
        } else {
            (WINDOW_LONG_GET, 2)
        };
        registry.register(
            behavior,
            Evidence::Documented,
            DLLS,
            function,
            arity,
            move |call| {
                let value = set.then(|| {
                    let v = call.u64(2);
                    if pointer {
                        v
                    } else {
                        v as u32 as u64
                    }
                });
                // Success leaves the last error alone: a zero result from a
                // successful call is told apart by clearing it first, as
                // SetWindowLongPtr's documentation tells callers to.
                match window_long(&s, call.u64(0), call.u64(1) as i32, value, pointer, wide) {
                    Ok(old) => call.set_return_u64(old),
                    Err(code) => fail(&s, call, 0, code),
                }
            },
        );
    }

    // BOOL SetWindowTextA/W(HWND, LPCSTR): sends WM_SETTEXT.
    for (function, wide) in [("SetWindowTextA", false), ("SetWindowTextW", true)] {
        let s = state.clone();
        registry.register(
            WINDOW_TEXT_SET,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let result = send(
                    &s,
                    call.u64(0),
                    WM_SETTEXT,
                    0,
                    call.u64(1),
                    wide,
                    SendWait::Forever,
                );
                report_send(&s, call, result.map(|r| u64::from(r != 0)));
            },
        );
    }

    // int GetWindowTextA/W(HWND, LPSTR, int), int GetWindowTextLengthA/W(HWND).
    // A window of this thread is asked (WM_GETTEXT / WM_GETTEXTLENGTH); one
    // of another thread's has its text read directly, as documented.
    for (function, length, wide) in [
        ("GetWindowTextA", false, false),
        ("GetWindowTextW", false, true),
        ("GetWindowTextLengthA", true, false),
        ("GetWindowTextLengthW", true, true),
    ] {
        let s = state.clone();
        let arity = if length { 1 } else { 3 };
        registry.register(
            WINDOW_TEXT_GET,
            Evidence::Documented,
            DLLS,
            function,
            arity,
            move |call| {
                let hwnd = call.u64(0);
                let (buffer, capacity) = if length {
                    (0, 0)
                } else {
                    // nMaxCount is an int; zero or less copies nothing.
                    (call.u64(1), (call.u64(2) as i32).max(0) as u64)
                };
                let owner = {
                    let ws = s.windows.lock().expect("windows mutex");
                    ws.window(hwnd).map(|w| (w.thread, w.text.clone()))
                };
                let Some((thread, text)) = owner else {
                    return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
                };
                if thread != guest_thread::current_id() {
                    let result = if length {
                        text_units(&text, wide)
                    } else {
                        write_truncated(&s, wide, &text, buffer, capacity).unwrap_or(0)
                    };
                    return call.set_return_u64(result);
                }
                let result = if length {
                    send(&s, hwnd, WM_GETTEXTLENGTH, 0, 0, wide, SendWait::Forever)
                } else if buffer == 0 || capacity == 0 {
                    Ok(0)
                } else {
                    send(
                        &s,
                        hwnd,
                        WM_GETTEXT,
                        capacity,
                        buffer,
                        wide,
                        SendWait::Forever,
                    )
                };
                report_send(&s, call, result);
            },
        );
    }

    // LRESULT DefWindowProcA/W(HWND, UINT, WPARAM, LPARAM)
    for (function, wide) in [("DefWindowProcA", false), ("DefWindowProcW", true)] {
        let s = state.clone();
        registry.register(
            WINDOW_PROC_DEFAULT,
            Evidence::Documented,
            DLLS,
            function,
            4,
            move |call| {
                let (hwnd, message, wparam, lparam) =
                    (call.u64(0), call.u64(1) as u32, call.u64(2), call.u64(3));
                match default_proc(&s, hwnd, message, wparam, lparam, wide) {
                    Ok(r) => call.set_return_u64(r),
                    Err(GuestExit(code)) => call.request_exit(code),
                }
            },
        );
    }

    // LRESULT CallWindowProcA/W(WNDPROC, HWND, UINT, WPARAM, LPARAM)
    for function in ["CallWindowProcA", "CallWindowProcW"] {
        let s = state.clone();
        registry.register(
            WINDOW_PROC_CALL,
            Evidence::Documented,
            DLLS,
            function,
            5,
            move |call| {
                let (proc, hwnd, message, wparam, lparam) = (
                    call.u64(0),
                    call.u64(1),
                    call.u64(2) as u32,
                    call.u64(3),
                    call.u64(4),
                );
                match call_proc(&s, proc, hwnd, message, wparam, lparam) {
                    Ok(r) => call.set_return_u64(r),
                    Err(GuestExit(code)) => call.request_exit(code),
                }
            },
        );
    }

    // LRESULT SendMessageA/W(HWND, UINT, WPARAM, LPARAM)
    for (function, wide) in [("SendMessageA", false), ("SendMessageW", true)] {
        let s = state.clone();
        registry.register(
            MESSAGE_SEND,
            Evidence::Documented,
            DLLS,
            function,
            4,
            move |call| {
                let result = send(
                    &s,
                    call.u64(0),
                    call.u64(1) as u32,
                    call.u64(2),
                    call.u64(3),
                    wide,
                    SendWait::Forever,
                );
                report_send(&s, call, result);
            },
        );
    }

    // LRESULT SendMessageTimeoutA/W(HWND, UINT, WPARAM, LPARAM, UINT fuFlags,
    //     UINT uTimeout, PDWORD_PTR lpdwResult): nonzero on success, with the
    // result stored through lpdwResult. On the window's own thread the
    // procedure is simply called and the timeout does not apply
    // (documented). The SMTO_* flags are accepted and have no effect.
    for (function, wide) in [
        ("SendMessageTimeoutA", false),
        ("SendMessageTimeoutW", true),
    ] {
        let s = state.clone();
        registry.register(
            MESSAGE_SEND,
            Evidence::Documented,
            DLLS,
            function,
            7,
            move |call| {
                let (hwnd, message, wparam, lparam) =
                    (call.u64(0), call.u64(1) as u32, call.u64(2), call.u64(3));
                let (timeout, out) = (call.u64(5) as u32, call.u64(6));
                let deadline = Instant::now() + Duration::from_millis(u64::from(timeout));
                let result = send(
                    &s,
                    hwnd,
                    message,
                    wparam,
                    lparam,
                    wide,
                    SendWait::Until(deadline),
                );
                if let Ok(value) = result {
                    if out != 0 && s.host.write(out as usize, &value.to_le_bytes()).is_err() {
                        return fail(&s, call, 0, ERROR_NOACCESS);
                    }
                }
                report_send(&s, call, result.map(|_| 1));
            },
        );
    }

    // BOOL SendNotifyMessageA/W(HWND, UINT, WPARAM, LPARAM): like
    // SendMessage on the window's own thread; to another thread's window it
    // is queued as a sent message and returns at once.
    for (function, wide) in [("SendNotifyMessageA", false), ("SendNotifyMessageW", true)] {
        let s = state.clone();
        registry.register(
            MESSAGE_SEND,
            Evidence::Documented,
            DLLS,
            function,
            4,
            move |call| {
                let (hwnd, message, wparam, lparam) =
                    (call.u64(0), call.u64(1) as u32, call.u64(2), call.u64(3));
                let result = send(&s, hwnd, message, wparam, lparam, wide, SendWait::NoReply);
                report_send(&s, call, result.map(|_| 1));
            },
        );
    }

    // BOOL ReplyMessage(LRESULT): answers the message another thread sent,
    // which is running now, so that thread resumes before the procedure
    // returns. FALSE when there is none (a message from this same thread
    // included, which has no one waiting on a queue).
    let s = state.clone();
    registry.register(
        MESSAGE_REPLY,
        Evidence::Documented,
        DLLS,
        "ReplyMessage",
        1,
        move |call| {
            let result = call.u64(0);
            let thread = guest_thread::current_id();
            let replied = s.message_signal.signal(|| {
                s.windows
                    .lock()
                    .expect("windows mutex")
                    .reply_early(thread, result)
            });
            call.set_return_u64(u64::from(replied));
        },
    );

    // BOOL InSendMessage(void): whether this thread is running a message
    // another thread sent it.
    let s = state.clone();
    registry.register(
        MESSAGE_REPLY,
        Evidence::Documented,
        DLLS,
        "InSendMessage",
        0,
        move |call| {
            let thread = guest_thread::current_id();
            let inside = s.windows.lock().expect("windows mutex").in_send(thread);
            call.set_return_u64(u64::from(inside));
        },
    );

    // BOOL WaitMessage(void)
    let s = state.clone();
    registry.register(
        MESSAGE_WAIT,
        Evidence::Documented,
        DLLS,
        "WaitMessage",
        0,
        move |call| wait_message(&s, call),
    );

    // DWORD MsgWaitForMultipleObjects(DWORD nCount, const HANDLE *, BOOL
    //     fWaitAll, DWORD dwMilliseconds, DWORD dwWakeMask), and
    // MsgWaitForMultipleObjectsEx(DWORD nCount, const HANDLE *, DWORD
    //     dwMilliseconds, DWORD dwWakeMask, DWORD dwFlags). Every QS_* kind
    // of input is one kind here: any message counts (INFERRED).
    for (function, ex) in [
        ("MsgWaitForMultipleObjects", false),
        ("MsgWaitForMultipleObjectsEx", true),
    ] {
        let s = state.clone();
        registry.register(
            MESSAGE_WAIT,
            Evidence::Documented,
            DLLS,
            function,
            5,
            move |call| {
                let (count, array) = (call.u64(0) as u32 as usize, call.u64(1));
                let (ms, mask, flags) = if ex {
                    (call.u64(2) as u32, call.u64(3) as u32, call.u64(4) as u32)
                } else {
                    let all = if call.u64(2) as u32 != 0 {
                        MWMO_WAITALL
                    } else {
                        0
                    };
                    (call.u64(3) as u32, call.u64(4) as u32, all)
                };
                if count > MAX_MSG_WAIT_HANDLES {
                    return fail(&s, call, WAIT_FAILED, ERROR_INVALID_PARAMETER);
                }
                let handles = if count == 0 {
                    Vec::new()
                } else {
                    let Some(raw) = read_bytes(&s, array, count * 8) else {
                        return fail(&s, call, WAIT_FAILED, ERROR_NOACCESS);
                    };
                    raw.chunks_exact(8).map(|c| u64_at(c, 0)).collect()
                };
                msg_wait(&s, call, &handles, ms, mask, flags);
            },
        );
    }

    // BOOL PostMessageA/W(HWND, UINT, WPARAM, LPARAM): a NULL window posts
    // to the calling thread itself, as PostThreadMessage would.
    for function in ["PostMessageA", "PostMessageW"] {
        let s = state.clone();
        registry.register(
            MESSAGE_POST,
            Evidence::Documented,
            DLLS,
            function,
            4,
            move |call| {
                let (hwnd, message, wparam, lparam) =
                    (call.u64(0), call.u64(1) as u32, call.u64(2), call.u64(3));
                if hwnd == HWND_BROADCAST {
                    return fail(&s, call, 0, ERROR_NOT_SUPPORTED); // not implemented
                }
                let thread = if hwnd == 0 {
                    guest_thread::current_id()
                } else {
                    match s.windows.lock().expect("windows mutex").window(hwnd) {
                        Some(w) => w.thread,
                        None => return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE),
                    }
                };
                post(&s, thread, hwnd, message, wparam, lparam);
                call.set_return_u64(1);
            },
        );
    }

    // BOOL PostThreadMessageA/W(DWORD idThread, UINT, WPARAM, LPARAM): the
    // thread must already have a queue (documented).
    for function in ["PostThreadMessageA", "PostThreadMessageW"] {
        let s = state.clone();
        registry.register(
            MESSAGE_POST,
            Evidence::Documented,
            DLLS,
            function,
            4,
            move |call| {
                let (thread, message, wparam, lparam) = (
                    call.u64(0) as u32,
                    call.u64(1) as u32,
                    call.u64(2),
                    call.u64(3),
                );
                if !s.windows.lock().expect("windows mutex").has_queue(thread) {
                    return fail(&s, call, 0, ERROR_INVALID_THREAD_ID);
                }
                post(&s, thread, 0, message, wparam, lparam);
                call.set_return_u64(1);
            },
        );
    }

    // VOID PostQuitMessage(int nExitCode)
    let s = state.clone();
    registry.register(
        MESSAGE_QUIT,
        Evidence::Documented,
        DLLS,
        "PostQuitMessage",
        1,
        move |call| {
            let code = call.u64(0) as i32;
            let thread = guest_thread::current_id();
            s.message_signal.signal(|| {
                s.windows
                    .lock()
                    .expect("windows mutex")
                    .post_quit(thread, code)
            });
        },
    );

    // BOOL GetMessageA/W(LPMSG, HWND, UINT, UINT)
    for function in ["GetMessageA", "GetMessageW"] {
        let s = state.clone();
        registry.register(
            MESSAGE_GET,
            Evidence::Documented,
            DLLS,
            function,
            4,
            move |call| get_message(&s, call),
        );
    }

    // BOOL PeekMessageA/W(LPMSG, HWND, UINT, UINT, UINT wRemoveMsg)
    for function in ["PeekMessageA", "PeekMessageW"] {
        let s = state.clone();
        registry.register(
            MESSAGE_PEEK,
            Evidence::Documented,
            DLLS,
            function,
            5,
            move |call| peek_message(&s, call),
        );
    }

    // BOOL TranslateMessage(const MSG *): WM_CHAR/WM_SYSCHAR for a key
    // that typed something (see behaviors/input.rs). Nonzero for any
    // keyboard message, translated or not (documented).
    let s = state.clone();
    registry.register(
        MESSAGE_TRANSLATE,
        Evidence::Documented,
        DLLS,
        "TranslateMessage",
        1,
        move |call| {
            let Some(msg) = read_bytes(&s, call.u64(0), MSG_SIZE) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let m = Message {
                hwnd: u64_at(&msg, 0),
                message: u32_at(&msg, 8),
                wparam: u64_at(&msg, 16),
                lparam: u64_at(&msg, 24),
                time: u32_at(&msg, 32),
                pt: (u32_at(&msg, 36) as i32, u32_at(&msg, 40) as i32),
            };
            call.set_return_u64(u64::from(input::translate(&s, &m)));
        },
    );

    // LRESULT DispatchMessageA/W(const MSG *): calls the message's window
    // procedure and returns its result. Posted messages are not converted
    // between ANSI and wide.
    for function in ["DispatchMessageA", "DispatchMessageW"] {
        let s = state.clone();
        registry.register(
            MESSAGE_DISPATCH,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let Some(msg) = read_bytes(&s, call.u64(0), MSG_SIZE) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let m = Message {
                    hwnd: u64_at(&msg, 0),
                    message: u32_at(&msg, 8),
                    wparam: u64_at(&msg, 16),
                    lparam: u64_at(&msg, 24),
                    time: u32_at(&msg, 32),
                    pt: (u32_at(&msg, 36) as i32, u32_at(&msg, 40) as i32),
                };
                match dispatch(&s, &m) {
                    Ok(r) => call.set_return_u64(r),
                    Err(CreateError::Code(code)) => fail(&s, call, 0, code),
                    Err(CreateError::Exit(code)) => call.request_exit(code),
                    Err(CreateError::Refused) => call.set_return_u64(0),
                }
            },
        );
    }

    // UINT_PTR SetTimer(HWND, UINT_PTR nIDEvent, UINT uElapse, TIMERPROC):
    // a window timer returns its id (1 if that is 0), a thread timer
    // (HWND NULL) a new id of its own; 0 on failure. Under the message
    // signal lock, so a thread waiting for messages wakes to wait the new
    // interval.
    let s = state.clone();
    registry.register(
        TIMER_SET,
        Evidence::Documented,
        DLLS,
        "SetTimer",
        4,
        move |call| {
            let (hwnd, id, elapse, proc) =
                (call.u64(0), call.u64(1), call.u64(2) as u32, call.u64(3));
            let thread = guest_thread::current_id();
            let now = s.tick_count();
            let set = s.message_signal.signal(|| {
                s.windows.lock().expect("windows mutex").set_timer(
                    thread,
                    hwnd,
                    id,
                    u64::from(elapse),
                    proc,
                    now,
                )
            });
            match set {
                Ok(id) => call.set_return_u64(if hwnd != 0 && id == 0 { 1 } else { id }),
                Err(e) => fail(&s, call, 0, error_code(e)),
            }
        },
    );

    // BOOL KillTimer(HWND, UINT_PTR uIDEvent)
    let s = state.clone();
    registry.register(
        TIMER_KILL,
        Evidence::Documented,
        DLLS,
        "KillTimer",
        2,
        move |call| {
            let (hwnd, id) = (call.u64(0), call.u64(1));
            let thread = guest_thread::current_id();
            let killed = s.message_signal.signal(|| {
                s.windows
                    .lock()
                    .expect("windows mutex")
                    .kill_timer(thread, hwnd, id)
            });
            if killed {
                call.set_return_u64(1);
            } else {
                fail(&s, call, 0, ERROR_INVALID_PARAMETER); // INFERRED
            }
        },
    );
}
