//! Dialog boxes (TQ45): dialog templates, the system dialog class, modal
//! and modeless dialogs, and the calls that work on a dialog's controls.
//!
//! A dialog is an ordinary window of the system class `#32770`, whose
//! window procedure is Tequila's own (a sentinel address that
//! [`super::window::call_proc`] recognizes) and which forwards every
//! message to the program's `DLGPROC` first, keeping to Windows' rules for
//! what the `DLGPROC`'s return value then means. The `DLGPROC` and the
//! program's own data live in the dialog's extra bytes at the offsets
//! Windows documents (`DWLP_MSGRESULT`, `DWLP_DLGPROC`, `DWLP_USER`), so
//! the usual `SetWindowLongPtr(hDlg, DWLP_USER, ...)` idiom works.
//!
//! A template's controls are created from their class names as
//! `CreateWindowEx` would. A template naming a class that does not exist
//! fails to create, unless it has `DS_NOFAILCREATE`; a program can use its
//! own control classes too.

use std::sync::Arc;

use tequila_host::Host;
use tequila_pe::ResourceId;
use tequila_window::{metrics, Class, Filter, Message, Placement, WindowSystem};

use super::input;
use super::state::ProcessState;
use super::win32::*;
use super::window::{
    call_guest, create_window_with, default_proc, destroy, dispatch, fail, read_bytes, read_text,
    report_send, send_here, send_message, show, wait_message_for, write_truncated, ClassName,
    CreateError, GuestExit, NewWindow, Scratch, Waited, ERROR_CANNOT_FIND_WND_CLASS,
};
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::registry::Registry;

pub const DIALOG_BOX: &str = "DIALOG.BOX";
pub const DIALOG_CREATE: &str = "DIALOG.CREATE";
pub const DIALOG_END: &str = "DIALOG.END";
pub const DIALOG_PROC_DEFAULT: &str = "DIALOG.PROC.DEFAULT";
pub const DIALOG_MESSAGE: &str = "DIALOG.MESSAGE";
pub const DIALOG_UNITS: &str = "DIALOG.UNITS";
pub const DIALOG_NAVIGATE: &str = "DIALOG.NAVIGATE";
pub const DIALOG_ITEM: &str = "DIALOG.ITEM";

const DLLS: &[&str] = &["user32.dll"];

/// The dialog class's window procedure: an address no guest can have
/// mapped, which `call_proc` answers itself.
pub(super) const DIALOG_PROC: u64 = 0x7E00_0000_0000_0032;
const DIALOG_CLASS: &str = "#32770";
/// The atom of `#32770`; system classes live below the applications' range.
const DIALOG_ATOM: u16 = 0x8002;

/// `DLGWINDOWEXTRA` on x64: `DWLP_MSGRESULT`, `DWLP_DLGPROC`, `DWLP_USER`.
const DLGWINDOWEXTRA: u32 = 48;
const DWLP_MSGRESULT: usize = 0;
const DWLP_DLGPROC: usize = 8;

const WM_NEXTDLGCTL: u32 = 0x0028;
const WM_GETDLGCODE: u32 = 0x0087;
const WM_INITDIALOG: u32 = 0x0110;
const WM_COMMAND: u32 = 0x0111;
const WM_SETTEXT: u32 = 0x000C;
const WM_GETTEXT: u32 = 0x000D;
const WM_GETTEXTLENGTH: u32 = 0x000E;
const WM_CLOSE: u32 = 0x0010;
const DM_GETDEFID: u32 = 0x0400;
const DM_SETDEFID: u32 = 0x0401;
const DC_HASDEFID: u64 = 0x534B;

const DS_ABSALIGN: u32 = 0x0001;
const DS_NOFAILCREATE: u32 = 0x0010;
const DS_SETFONT: u32 = 0x0040;
const DS_MODALFRAME: u32 = 0x0080;
const DS_CENTER: u32 = 0x0800;
const WS_EX_DLGMODALFRAME: u32 = 0x0000_0001;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_GROUP: u32 = 0x0002_0000;

const DLGC_WANTTAB: u64 = 0x0002;
const DLGC_HASSETSEL: u64 = 0x0008;
const DLGC_PUSHBUTTON: u64 = 0x0010 | 0x0020; // default or not
const EM_SETSEL: u32 = 0x00B1;
const BM_CLICK: u32 = 0x00F5;
const DLGC_WANTALLKEYS: u64 = 0x0004;

const VK_TAB: u64 = 0x09;
const VK_RETURN: u64 = 0x0D;
const VK_ESCAPE: u64 = 0x1B;
const VK_LEFT: u64 = 0x25;
const VK_UP: u64 = 0x26;
const VK_RIGHT: u64 = 0x27;
const VK_DOWN: u64 = 0x28;
const WM_SYSCHAR: u32 = 0x0106;
const DLGC_WANTARROWS: u64 = 0x0001;
const DLGC_RADIOBUTTON: u64 = 0x0040;

const IDOK: u32 = 1;
const IDCANCEL: u32 = 2;

const RT_DIALOG: u32 = 5;
const MAX_TEMPLATE: usize = 256 * 1024;
const MAX_ITEMS: usize = 4096;

/// The dialog base units (`GetDialogBaseUnits`): a dialog unit is a
/// quarter of `BASE_X` pixels across and an eighth of `BASE_Y` down.
/// Windows derives them from the dialog's font; Tequila has one font, so
/// they are fixed at the system font's classic 8 by 16.
const BASE_X: i32 = 8;
const BASE_Y: i32 = 16;

const ERROR_CONTROL_ID_NOT_FOUND: u32 = 1421;
const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;

type State<'h, H> = ProcessState<'h, H>;

fn px_x(units: i32) -> i32 {
    units * BASE_X / 4
}

fn px_y(units: i32) -> i32 {
    units * BASE_Y / 8
}

/// Registers `#32770`, the class every dialog is made from.
pub(super) fn register_class(ws: &mut WindowSystem) {
    let class = Class {
        name: DIALOG_CLASS.to_string(),
        style: 0x0808, // CS_SAVEBITS | CS_DBLCLKS
        wndproc: DIALOG_PROC,
        window_extra: DLGWINDOWEXTRA,
        background: 16, // COLOR_BTNFACE + 1
        ..Class::default()
    };
    ws.register_system_class(class, DIALOG_ATOM)
        .expect("a fresh window system has no dialog class");
}

// ---- templates ----------------------------------------------------------------

/// A menu, class or title that is a string or an ordinal (`0xFFFF`, then
/// the number), or absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NameOrId {
    None,
    Id(u16),
    Name(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Item {
    pub style: u32,
    pub ex_style: u32,
    pub x: i32,
    pub y: i32,
    pub cx: i32,
    pub cy: i32,
    pub id: u32,
    pub class: NameOrId,
    pub title: NameOrId,
    /// The creation data `lpCreateParams` points at.
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Template {
    pub style: u32,
    pub ex_style: u32,
    pub x: i32,
    pub y: i32,
    pub cx: i32,
    pub cy: i32,
    pub menu: NameOrId,
    pub class: NameOrId,
    pub title: String,
    pub items: Vec<Item>,
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], u32> {
        let end = self.at.checked_add(n).ok_or(ERROR_INVALID_PARAMETER)?;
        let out = self
            .bytes
            .get(self.at..end)
            .ok_or(ERROR_INVALID_PARAMETER)?;
        self.at = end;
        Ok(out)
    }
    fn u8(&mut self) -> Result<u8, u32> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, u32> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn i16(&mut self) -> Result<i32, u32> {
        Ok(i32::from(self.u16()? as i16))
    }
    fn u32(&mut self) -> Result<u32, u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    /// Items start on a `DWORD` boundary, counted from the template's start.
    fn align4(&mut self) {
        self.at = (self.at + 3) & !3;
    }
    fn string_from(&mut self, first: u16) -> Result<String, u32> {
        let mut units = Vec::new();
        let mut unit = first;
        while unit != 0 {
            units.push(unit);
            if units.len() > 32_767 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            unit = self.u16()?;
        }
        Ok(String::from_utf16_lossy(&units))
    }
    fn string(&mut self) -> Result<String, u32> {
        let first = self.u16()?;
        self.string_from(first)
    }
    fn name_or_id(&mut self) -> Result<NameOrId, u32> {
        match self.u16()? {
            0 => Ok(NameOrId::None),
            0xFFFF => Ok(NameOrId::Id(self.u16()?)),
            first => Ok(NameOrId::Name(self.string_from(first)?)),
        }
    }
}

/// Reads a `DLGTEMPLATE` or `DLGTEMPLATEEX`, and every item in it.
pub(super) fn parse(bytes: &[u8]) -> Result<Template, u32> {
    let mut r = Reader { bytes, at: 0 };
    let extended = bytes.len() >= 4 && bytes[0..2] == [1, 0] && bytes[2..4] == [0xFF, 0xFF];
    let (style, ex_style);
    if extended {
        r.take(4)?; // dlgVer, signature
        r.u32()?; // helpID
        ex_style = r.u32()?;
        style = r.u32()?;
    } else {
        style = r.u32()?;
        ex_style = r.u32()?;
    }
    let count = usize::from(r.u16()?);
    let (x, y, cx, cy) = (r.i16()?, r.i16()?, r.i16()?, r.i16()?);
    let menu = r.name_or_id()?;
    let class = r.name_or_id()?;
    let title = r.string()?;
    if style & DS_SETFONT != 0 {
        r.u16()?; // point size
        if extended {
            r.u16()?; // weight
            r.u8()?; // italic
            r.u8()?; // character set
        }
        r.string()?; // face name
    }
    if count > MAX_ITEMS {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        r.align4();
        let (style, ex_style);
        if extended {
            r.u32()?; // helpID
            ex_style = r.u32()?;
            style = r.u32()?;
        } else {
            style = r.u32()?;
            ex_style = r.u32()?;
        }
        let (x, y, cx, cy) = (r.i16()?, r.i16()?, r.i16()?, r.i16()?);
        let id = if extended {
            r.u32()?
        } else {
            u32::from(r.u16()?)
        };
        let class = r.name_or_id()?;
        let title = r.name_or_id()?;
        let extra = usize::from(r.u16()?);
        // In the classic layout `cbExtra` counts itself; the extended one
        // does not. Both leave `extra` bytes of data after the count.
        let extra = if extended {
            extra
        } else {
            extra.saturating_sub(2)
        };
        let data = r.take(extra)?.to_vec();
        items.push(Item {
            style,
            ex_style,
            x,
            y,
            cx,
            cy,
            id,
            class,
            title,
            data,
        });
    }
    Ok(Template {
        style,
        ex_style,
        x,
        y,
        cx,
        cy,
        menu,
        class,
        title,
        items,
    })
}

/// The names the predefined control atoms in a template stand for.
fn predefined_class(atom: u16) -> Option<&'static str> {
    Some(match atom {
        0x80 => "BUTTON",
        0x81 => "EDIT",
        0x82 => "STATIC",
        0x83 => "LISTBOX",
        0x84 => "SCROLLBAR",
        0x85 => "COMBOBOX",
        _ => return None,
    })
}

// ---- what a dialog is doing -----------------------------------------------------

/// A live dialog box's own bookkeeping, by window handle.
#[derive(Debug, Default)]
pub(super) struct DialogInfo {
    /// `EndDialog` was called.
    ended: bool,
    /// What `EndDialog` said `DialogBox` returns.
    result: i64,
    /// `DM_SETDEFID`'s id, if any was set.
    default_id: Option<u32>,
    /// The control that had the focus when the dialog was deactivated.
    last_focus: u64,
    /// The owner a modal dialog disabled, to enable again when it ends.
    disabled_owner: u64,
}

/// `EndDialog`: the dialog stops, hidden at once, and a modal one's
/// `DialogBox` will return `result`. `false` if `hwnd` is not a dialog.
pub(super) fn end<H: Host>(state: &State<'_, H>, hwnd: u64, result: i64) -> bool {
    let known = {
        let mut dialogs = state.dialogs.lock().expect("dialogs mutex");
        match dialogs.get_mut(&hwnd) {
            Some(d) => {
                d.ended = true;
                d.result = result;
                true
            }
            None => false,
        }
    };
    if known {
        show(state, hwnd, false);
        // Wakes the modal loop if it is waiting.
        state.message_signal.signal(|| {});
    }
    known
}

/// Creates a dialog from a template, runs it until it ends, and returns
/// what it was ended with.
pub(super) fn run_template_modal<H: Host>(
    state: &State<'_, H>,
    template: &Template,
    origin: &Origin,
) -> Result<i64, CreateError> {
    let hwnd = create(state, template, origin)?;
    let result = run_modal(state, hwnd);
    finish_modal(state, hwnd).map_err(CreateError::Exit)?;
    result.map_err(CreateError::Exit)
}

pub(super) fn forget<H: Host>(state: &State<'_, H>, hwnd: u64) {
    state.dialogs.lock().expect("dialogs mutex").remove(&hwnd);
}

// ---- navigating controls ----------------------------------------------------------

/// Whether a control can be tabbed to: it has `WS_TABSTOP` and is visible
/// and enabled.
fn tabbable(style: u32) -> bool {
    style & WS_TABSTOP != 0 && style & metrics::WS_VISIBLE != 0 && style & metrics::WS_DISABLED == 0
}

/// `GetNextDlgTabItem`: the next control (the previous, if `back`) after
/// `from` that can be tabbed to, wrapping around; `from` itself if it is
/// the only one, 0 if there is none. A `from` that is not a control of
/// the dialog starts from its end.
fn next_tab<H: Host>(state: &State<'_, H>, dialog: u64, from: u64, back: bool) -> u64 {
    let ws = state.windows.lock().expect("windows mutex");
    let children = ws.children(dialog);
    let n = children.len();
    // A window inside a control (a combo box's edit control) counts as the
    // control of the dialog it is in.
    let mut from = from;
    while from != 0
        && ws
            .window(from)
            .is_some_and(|w| w.parent != dialog && w.parent != 0)
    {
        from = ws.window(from).map_or(0, |w| w.parent);
    }
    let at = children.iter().position(|&h| h == from);
    for step in 1..=n {
        let i = match (at, back) {
            (Some(at), false) => (at + step) % n,
            (Some(at), true) => (at + n - step % n) % n,
            (None, false) => step - 1,
            (None, true) => n - step,
        };
        if ws.window(children[i]).is_some_and(|w| tabbable(w.style)) {
            return children[i];
        }
    }
    0
}

/// `GetNextDlgGroupItem`: the next control in `from`'s group (a run of
/// controls that starts at one with `WS_GROUP`), wrapping within it and
/// skipping any hidden or disabled.
fn next_group<H: Host>(state: &State<'_, H>, dialog: u64, from: u64, back: bool) -> u64 {
    let ws = state.windows.lock().expect("windows mutex");
    let children = ws.children(dialog);
    let Some(at) = children.iter().position(|&h| h == from) else {
        return 0;
    };
    let grouped = |i: usize| {
        ws.window(children[i])
            .is_some_and(|w| w.style & WS_GROUP != 0)
    };
    let start = (0..=at).rev().find(|&i| grouped(i)).unwrap_or(0);
    let end = (at + 1..children.len())
        .find(|&i| grouped(i))
        .unwrap_or(children.len());
    let len = end - start;
    for step in 1..=len {
        let offset = if back { len - step % len } else { step % len };
        let i = start + (at - start + offset) % len;
        let usable =
            |style: u32| style & metrics::WS_VISIBLE != 0 && style & metrics::WS_DISABLED == 0;
        if ws.window(children[i]).is_some_and(|w| usable(w.style)) {
            return children[i];
        }
    }
    from
}

fn child_with_id<H: Host>(state: &State<'_, H>, dialog: u64, id: u32) -> Option<u64> {
    let ws = state.windows.lock().expect("windows mutex");
    ws.children(dialog)
        .into_iter()
        .find(|h| ws.window(*h).is_some_and(|w| w.id as u32 == id))
}

fn inside<H: Host>(state: &State<'_, H>, dialog: u64, hwnd: u64) -> bool {
    hwnd != 0
        && state
            .windows
            .lock()
            .expect("windows mutex")
            .descendants(dialog)
            .contains(&hwnd)
}

/// Where the focus goes when a dialog is activated: the control that had
/// it last, else the first one that can be tabbed to.
fn focus_target<H: Host>(state: &State<'_, H>, dialog: u64) -> u64 {
    let last = state
        .dialogs
        .lock()
        .expect("dialogs mutex")
        .get(&dialog)
        .map_or(0, |d| d.last_focus);
    let usable = last != 0
        && state
            .windows
            .lock()
            .expect("windows mutex")
            .window(last)
            .is_some_and(|w| w.style & metrics::WS_DISABLED == 0);
    if usable {
        last
    } else {
        next_tab(state, dialog, 0, false)
    }
}

// ---- the dialog procedure ------------------------------------------------------------

/// The messages whose reply is the `DLGPROC`'s return value itself rather
/// than `DWL_MSGRESULT` (documented).
fn returns_directly(message: u32) -> bool {
    matches!(message, 0x2E | 0x2F | 0x37 | 0x39 | 0x110 | 0x132..=0x138)
}

/// The window procedure of `#32770`: the program's `DLGPROC` first; if it
/// says it handled the message, its answer (or `DWL_MSGRESULT`), else
/// [`default_dialog_proc`].
pub(super) fn proc<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    let (dlgproc, wide) = {
        let ws = state.windows.lock().expect("windows mutex");
        match ws.window(hwnd) {
            Some(w) => (w.extra_get(DWLP_DLGPROC, 8).unwrap_or(0), w.unicode),
            None => return Ok(0),
        }
    };
    if dlgproc == 0 {
        return default_dialog_proc(state, hwnd, message, wparam, lparam, wide);
    }
    let returned = if dlgproc == super::msgbox::DLGPROC {
        super::msgbox::dlgproc(state, hwnd, message, wparam, lparam)?
    } else {
        call_guest(dlgproc, &[hwnd, u64::from(message), wparam, lparam]).map_err(GuestExit)?
    };
    if returned == 0 {
        return default_dialog_proc(state, hwnd, message, wparam, lparam, wide);
    }
    if returns_directly(message) {
        return Ok(returned);
    }
    let ws = state.windows.lock().expect("windows mutex");
    Ok(ws
        .window(hwnd)
        .and_then(|w| w.extra_get(DWLP_MSGRESULT, 8))
        .unwrap_or(0))
}

/// Makes the control with `id` the dialog's default push button: it and
/// only it is drawn as one (`BS_DEFPUSHBUTTON`), and Enter presses it.
fn set_default_id<H: Host>(state: &State<'_, H>, dialog: u64, id: u32) {
    if let Some(d) = state
        .dialogs
        .lock()
        .expect("dialogs mutex")
        .get_mut(&dialog)
    {
        d.default_id = Some(id);
    }
    let children = state
        .windows
        .lock()
        .expect("windows mutex")
        .children(dialog);
    for child in children {
        let is_new = state
            .windows
            .lock()
            .expect("windows mutex")
            .window(child)
            .is_some_and(|w| w.id as u32 == id);
        super::controls::set_default_push(state, child, is_new);
    }
}

/// Gives a control the focus as moving through a dialog does: a control
/// that has a selection (an edit control) selects all of its text.
fn focus_control<H: Host>(state: &State<'_, H>, control: u64) -> Result<(), u64> {
    input::set_focus(state, control)?;
    let code = send_here(state, control, WM_GETDLGCODE, 0, 0)?;
    if code & DLGC_HASSETSEL != 0 {
        send_here(state, control, EM_SETSEL, 0, u64::MAX)?;
    }
    Ok(())
}

/// `DefDlgProc`: what a dialog does with a message its procedure did not
/// handle. `wide` is the encoding of text in `lparam`.
pub(super) fn default_dialog_proc<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
    wide: bool,
) -> Result<u64, GuestExit> {
    match message {
        WM_INITDIALOG => Ok(0),
        // The close box, Alt+F4: the dialog's Cancel. Sent to the dialog
        // as a click on its IDCANCEL control, which if it exists and is
        // disabled swallows the close (Windows beeps).
        WM_CLOSE => {
            let cancel = child_with_id(state, hwnd, IDCANCEL);
            let disabled =
                cancel.is_some_and(|c| !state.windows.lock().expect("windows mutex").is_enabled(c));
            if !disabled {
                send_here(
                    state,
                    hwnd,
                    WM_COMMAND,
                    u64::from(IDCANCEL),
                    cancel.unwrap_or(0),
                )
                .map_err(GuestExit)?;
            }
            Ok(0)
        }
        input::WM_ACTIVATE => {
            if wparam & 0xFFFF == 0 {
                let focus = state.windows.lock().expect("windows mutex").input.focus;
                if inside(state, hwnd, focus) {
                    if let Some(d) = state.dialogs.lock().expect("dialogs mutex").get_mut(&hwnd) {
                        d.last_focus = focus;
                    }
                }
                return Ok(0);
            }
            let focus = state.windows.lock().expect("windows mutex").input.focus;
            if !inside(state, hwnd, focus) {
                let target = focus_target(state, hwnd);
                if target != 0 {
                    input::set_focus(state, target).map_err(GuestExit)?;
                }
            }
            Ok(0)
        }
        // The dialog itself was given the focus: pass it to a control.
        input::WM_SETFOCUS => {
            let target = focus_target(state, hwnd);
            if target != 0 {
                input::set_focus(state, target).map_err(GuestExit)?;
            }
            Ok(0)
        }
        DM_GETDEFID => {
            let id = state
                .dialogs
                .lock()
                .expect("dialogs mutex")
                .get(&hwnd)
                .and_then(|d| d.default_id);
            Ok(id.map_or(0, |id| (DC_HASDEFID << 16) | u64::from(id & 0xFFFF)))
        }
        DM_SETDEFID => {
            set_default_id(state, hwnd, wparam as u32);
            Ok(1)
        }
        // Moves the focus: to the window `wparam` names if `lparam` is
        // nonzero, else to the next (`wparam` 0) or previous tab stop.
        WM_NEXTDLGCTL => {
            let target = if lparam != 0 {
                wparam
            } else {
                let focus = state.windows.lock().expect("windows mutex").input.focus;
                let from = if inside(state, hwnd, focus) { focus } else { 0 };
                next_tab(state, hwnd, from, wparam != 0)
            };
            let usable = state
                .windows
                .lock()
                .expect("windows mutex")
                .window(target)
                .is_some_and(|w| w.style & metrics::WS_DISABLED == 0);
            if usable {
                focus_control(state, target).map_err(GuestExit)?;
            }
            Ok(0)
        }
        _ => default_proc(state, hwnd, message, wparam, lparam, wide),
    }
}

// ---- IsDialogMessage -------------------------------------------------------------------

/// `IsDialogMessage`: whether `m` was for the dialog `dialog` (or a control
/// in it) and handled here, in which case the caller must not translate or
/// dispatch it. Tab and Shift+Tab move the focus, Enter presses the
/// default button (the `DM_SETDEFID` one, else `IDOK`) and Escape presses
/// `IDCANCEL`, unless the control with the focus asks for the key through
/// `WM_GETDLGCODE`. The arrow keys move round a group and Alt with a
/// letter is a mnemonic; see below.
pub(super) fn is_dialog_message<H: Host>(
    state: &State<'_, H>,
    dialog: u64,
    m: &Message,
) -> Result<bool, u64> {
    let is_key = m.message == input::WM_KEYDOWN
        && matches!(
            m.wparam,
            VK_TAB | VK_RETURN | VK_ESCAPE | VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN
        );
    if !is_key && m.message != WM_SYSCHAR {
        return Ok(false);
    }
    let (in_dialog, shift) = {
        let ws = state.windows.lock().expect("windows mutex");
        (
            ws.is_window(dialog) && (m.hwnd == dialog || ws.descendants(dialog).contains(&m.hwnd)),
            ws.input.is_down(input::VK_SHIFT),
        )
    };
    if !in_dialog {
        return Ok(false);
    }
    if m.message == WM_SYSCHAR {
        return mnemonic(state, dialog, m);
    }
    // What the control with the focus says it wants of the keys.
    let mut code = 0;
    if m.hwnd != dialog {
        let mut msg = Vec::with_capacity(48);
        msg.extend(m.hwnd.to_le_bytes());
        msg.extend(u64::from(m.message).to_le_bytes());
        msg.extend(m.wparam.to_le_bytes());
        msg.extend(m.lparam.to_le_bytes());
        msg.extend(m.time.to_le_bytes());
        msg.extend(m.pt.0.to_le_bytes());
        msg.extend(m.pt.1.to_le_bytes());
        msg.extend(0u32.to_le_bytes());
        if let Ok(scratch) = Scratch::new(state, &msg) {
            code = send_here(state, m.hwnd, WM_GETDLGCODE, m.wparam, scratch.addr())?;
            let keeps = match m.wparam {
                VK_TAB => DLGC_WANTTAB | DLGC_WANTALLKEYS,
                VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN => DLGC_WANTARROWS | DLGC_WANTALLKEYS,
                _ => DLGC_WANTALLKEYS,
            };
            if code & keeps != 0 {
                return Ok(false);
            }
        }
    }
    match m.wparam {
        VK_TAB => {
            let focus = state.windows.lock().expect("windows mutex").input.focus;
            let from = if inside(state, dialog, focus) {
                focus
            } else {
                0
            };
            let next = next_tab(state, dialog, from, shift);
            if next != 0 {
                focus_control(state, next)?;
            }
        }
        // The arrow keys go round the group the control is in (a run that
        // starts at a control with `WS_GROUP`); on a radio button they also
        // choose it.
        VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN => {
            let from = dialog_child(state, dialog, m.hwnd);
            let back = matches!(m.wparam, VK_LEFT | VK_UP);
            let next = next_group(state, dialog, from, back);
            if next != 0 && next != from {
                focus_control(state, next)?;
                if send_here(state, next, WM_GETDLGCODE, 0, 0)? & DLGC_RADIOBUTTON != 0 {
                    send_here(state, next, BM_CLICK, 0, 0)?;
                }
            }
        }
        // Enter presses the push button that has the focus.
        VK_RETURN if code & DLGC_PUSHBUTTON != 0 => {
            send_here(state, m.hwnd, BM_CLICK, 0, 0)?;
        }
        VK_RETURN => {
            let default = send_here(state, dialog, DM_GETDEFID, 0, 0)?;
            let id = if default >> 16 == DC_HASDEFID {
                (default & 0xFFFF) as u32
            } else {
                IDOK
            };
            if let Some(control) = child_with_id(state, dialog, id) {
                if state
                    .windows
                    .lock()
                    .expect("windows mutex")
                    .is_enabled(control)
                {
                    send_here(state, dialog, WM_COMMAND, u64::from(id), control)?;
                }
            }
        }
        _ => {
            let control = child_with_id(state, dialog, IDCANCEL).unwrap_or(0);
            send_here(state, dialog, WM_COMMAND, u64::from(IDCANCEL), control)?;
        }
    }
    Ok(true)
}

/// The control of `dialog` that `hwnd` is, or is inside (a combo box's edit
/// control is inside the combo box).
fn dialog_child<H: Host>(state: &State<'_, H>, dialog: u64, hwnd: u64) -> u64 {
    let ws = state.windows.lock().expect("windows mutex");
    let mut at = hwnd;
    while at != 0
        && ws
            .window(at)
            .is_some_and(|w| w.parent != dialog && w.parent != 0)
    {
        at = ws.window(at).map_or(0, |w| w.parent);
    }
    at
}

/// The character a control's text marks as its mnemonic (`&` before it,
/// `&&` being a plain `&`), folded to lower case.
pub(super) fn mnemonic_of(text: &str) -> Option<char> {
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '&' {
            match chars.next() {
                Some('&') => {}
                Some(mark) => return mark.to_lowercase().next(),
                None => return None,
            }
        }
    }
    None
}

/// Whether a control of `dialog` (a dialog, not any window) has `c` as its
/// mnemonic: what the menu bar asks before it takes Alt and a letter, since in
/// Windows the dialog's own loop sees the key first (`IsDialogMessage`) and a
/// control's mnemonic beats a menu item's.
pub(super) fn wants_mnemonic<H: Host>(state: &State<'_, H>, dialog: u64, c: char) -> bool {
    if !state
        .dialogs
        .lock()
        .expect("dialogs mutex")
        .contains_key(&dialog)
    {
        return false;
    }
    let wanted = c.to_lowercase().next();
    let ws = state.windows.lock().expect("windows mutex");
    ws.children(dialog).into_iter().any(|h| {
        ws.window(h).is_some_and(|w| {
            w.style & metrics::WS_VISIBLE != 0
                && w.style & metrics::WS_DISABLED == 0
                && matches!(
                    w.class_atom,
                    super::controls::BUTTON_ATOM | super::controls::STATIC_ATOM
                )
                && mnemonic_of(&w.text) == wanted
        })
    })
}

/// `IsDialogMessage`'s handling of Alt and a letter: the first control after
/// the one with the focus (wrapping) whose text has that mnemonic. A button
/// is pressed, and takes the focus; a label or group box passes the focus to
/// the control after it that can be tabbed to. `false` if no control has it,
/// so the message is left for the menu.
fn mnemonic<H: Host>(state: &State<'_, H>, dialog: u64, m: &Message) -> Result<bool, u64> {
    let Some(wanted) = char::from_u32(m.wparam as u32).and_then(|c| c.to_lowercase().next()) else {
        return Ok(false);
    };
    let focus = state.windows.lock().expect("windows mutex").input.focus;
    let current = dialog_child(state, dialog, if focus != 0 { focus } else { m.hwnd });
    let found = {
        let ws = state.windows.lock().expect("windows mutex");
        let children = ws.children(dialog);
        let start = children
            .iter()
            .position(|&h| h == current)
            .map_or(0, |i| i + 1);
        (0..children.len())
            .map(|i| children[(start + i) % children.len()])
            .find(|&h| {
                ws.window(h).is_some_and(|w| {
                    w.style & metrics::WS_VISIBLE != 0
                        && w.style & metrics::WS_DISABLED == 0
                        && matches!(
                            w.class_atom,
                            super::controls::BUTTON_ATOM | super::controls::STATIC_ATOM
                        )
                        && mnemonic_of(&w.text) == Some(wanted)
                })
            })
            .map(|h| {
                let w = ws.window(h).expect("found above");
                let label = w.class_atom == super::controls::STATIC_ATOM
                    || super::controls::button_type(w.style) == super::controls::BS_GROUPBOX;
                (h, label)
            })
    };
    let Some((control, label)) = found else {
        return Ok(false);
    };
    if label {
        let next = next_tab(state, dialog, control, false);
        if next != 0 {
            focus_control(state, next)?;
        }
    } else {
        focus_control(state, control)?;
        send_here(state, control, BM_CLICK, 0, 0)?;
    }
    Ok(true)
}

// ---- creating a dialog ----------------------------------------------------------------------

/// Everything a dialog is created with besides its template.
pub(super) struct Origin {
    pub(super) instance: u64,
    pub(super) owner: u64,
    pub(super) param: u64,
    pub(super) dlgproc: u64,
    /// The encoding the dialog's messages use: the `W` functions', or not.
    pub(super) wide: bool,
    pub(super) modal: bool,
}

/// Creates the dialog a template describes, with its controls; sends it
/// `WM_INITDIALOG`, and shows it if the template says `WS_VISIBLE`.
pub(super) fn create<H: Host>(
    state: &State<'_, H>,
    template: &Template,
    origin: &Origin,
) -> Result<u64, CreateError> {
    let Origin {
        instance,
        owner,
        param,
        dlgproc,
        wide,
        modal,
    } = *origin;
    let mut style = template.style & !metrics::WS_VISIBLE;
    if style & (metrics::WS_CHILD | metrics::WS_POPUP) == 0 {
        style |= metrics::WS_POPUP;
    }
    let child = style & metrics::WS_CHILD != 0;
    let mut ex_style = template.ex_style;
    if template.style & DS_MODALFRAME != 0 {
        ex_style |= WS_EX_DLGMODALFRAME;
    }
    let menu = match &template.menu {
        NameOrId::None => 0,
        NameOrId::Id(id) => {
            super::menu::menu_resource(state, instance, &ResourceId::Id(u32::from(*id)))
                .map_err(CreateError::Code)?
        }
        NameOrId::Name(name) => {
            super::menu::menu_resource(state, instance, &ResourceId::Name(name.clone()))
                .map_err(CreateError::Code)?
        }
    };
    let menu = if child { 0 } else { menu };

    // The template's rectangle is the client area, in dialog units.
    let inset = metrics::insets(style, ex_style, state.display.dpi());
    let bar = if menu != 0 { paint_menu_height() } else { 0 };
    let width = px_x(template.cx) + inset.left + inset.right;
    let height = px_y(template.cy) + inset.top + inset.bottom + bar;
    let (x, y) = if child {
        (px_x(template.x), px_y(template.y))
    } else if template.style & DS_CENTER != 0 {
        let (sw, sh) = state.windows.lock().expect("windows mutex").screen();
        ((sw as i32 - width) / 2, (sh as i32 - height) / 2)
    } else {
        let origin = if template.style & DS_ABSALIGN != 0 || owner == 0 {
            (0, 0)
        } else {
            state
                .windows
                .lock()
                .expect("windows mutex")
                .client_origin(owner)
                .unwrap_or_default()
        };
        (
            origin.0 + px_x(template.x) - inset.left,
            origin.1 + px_y(template.y) - inset.top - bar,
        )
    };

    let (class, class_text) = match &template.class {
        NameOrId::None => (
            ClassName::Name(DIALOG_CLASS.to_string()),
            Some(DIALOG_CLASS),
        ),
        NameOrId::Name(n) => (ClassName::Name(n.clone()), Some(n.as_str())),
        NameOrId::Id(a) => (ClassName::Atom(*a), None),
    };
    let class_scratch = class_text
        .map(|t| Scratch::text(state, t, wide))
        .transpose()
        .map_err(CreateError::Code)?;
    let title_scratch = Scratch::text(state, &template.title, wide).map_err(CreateError::Code)?;

    // A modal dialog's owner stops taking input before the dialog exists.
    let mut disabled_owner = 0;
    if modal
        && owner != 0
        && state
            .windows
            .lock()
            .expect("windows mutex")
            .is_enabled(owner)
    {
        input::set_enabled(state, owner, false).map_err(CreateError::Exit)?;
        disabled_owner = owner;
    }
    let re_enable = |state: &State<'_, H>| {
        if disabled_owner != 0 {
            let _ = input::set_enabled(state, disabled_owner, true);
        }
    };

    let created = create_window_with(
        state,
        NewWindow {
            ex_style,
            class,
            class_ptr: class_scratch.as_ref().map_or_else(
                || match &template.class {
                    NameOrId::Id(a) => u64::from(*a),
                    _ => 0,
                },
                Scratch::addr,
            ),
            name: Some(template.title.clone()),
            name_ptr: title_scratch.addr(),
            style,
            rect: Placement {
                x,
                y,
                width,
                height,
            },
            parent: owner,
            menu,
            instance,
            param: 0,
            wide,
            unicode: Some(wide),
        },
    );
    let hwnd = match created {
        Ok(h) => h,
        Err(e) => {
            re_enable(state);
            return Err(e);
        }
    };
    {
        let mut ws = state.windows.lock().expect("windows mutex");
        if let Some(w) = ws.window_mut(hwnd) {
            w.extra_set(DWLP_DLGPROC, 8, dlgproc); // no-op if a custom class has no room
        }
    }
    state.dialogs.lock().expect("dialogs mutex").insert(
        hwnd,
        DialogInfo {
            disabled_owner,
            ..DialogInfo::default()
        },
    );
    let abandon = |state: &State<'_, H>, error: CreateError| {
        if let Err(GuestExit(code)) = destroy(state, hwnd).map(|_| ()).map_err(|e| e) {
            return CreateError::Exit(code);
        }
        re_enable(state);
        error
    };

    for item in &template.items {
        let class = match &item.class {
            NameOrId::Name(n) => Some(n.as_str()),
            NameOrId::Id(a) => predefined_class(*a),
            NameOrId::None => None,
        };
        let outcome = match class {
            None => Err(CreateError::Code(ERROR_CANNOT_FIND_WND_CLASS)),
            Some(class) => create_control(state, hwnd, item, class, instance, wide),
        };
        match outcome {
            Ok(()) => {}
            Err(CreateError::Exit(code)) => return Err(CreateError::Exit(code)),
            Err(_) if template.style & DS_NOFAILCREATE != 0 => {}
            Err(e) => return Err(abandon(state, e)),
        }
    }

    // The first default push button is the dialog's default.
    let default = {
        let ws = state.windows.lock().expect("windows mutex");
        ws.children(hwnd).into_iter().find_map(|h| {
            let w = ws.window(h)?;
            (w.class_atom == super::controls::BUTTON_ATOM
                && super::controls::button_type(w.style) == super::controls::BS_DEFPUSHBUTTON)
                .then_some(w.id as u32)
        })
    };
    if let Some(id) = default {
        if let Some(d) = state.dialogs.lock().expect("dialogs mutex").get_mut(&hwnd) {
            d.default_id = Some(id);
        }
    }

    // WM_INITDIALOG: the first control that can be tabbed to is the
    // default focus, and the program says whether to give it the focus.
    let first = next_tab(state, hwnd, 0, false);
    let wants_focus =
        send_here(state, hwnd, WM_INITDIALOG, first, param).map_err(CreateError::Exit)?;
    let alive = |state: &State<'_, H>| state.windows.lock().expect("windows mutex").is_window(hwnd);
    if wants_focus != 0 && first != 0 && alive(state) {
        focus_control(state, first).map_err(CreateError::Exit)?;
    }
    if template.style & metrics::WS_VISIBLE != 0 && alive(state) {
        show(state, hwnd, true);
        if !child {
            input::activate(state, hwnd).map_err(CreateError::Exit)?;
            super::paint::focus_surface(state, hwnd);
        }
    }
    Ok(hwnd)
}

fn paint_menu_height() -> i32 {
    super::paint::MENU_HEIGHT
}

/// One control of a template, as a child of the dialog.
fn create_control<H: Host>(
    state: &State<'_, H>,
    dialog: u64,
    item: &Item,
    class: &str,
    instance: u64,
    wide: bool,
) -> Result<(), CreateError> {
    let class_scratch = Scratch::text(state, class, wide).map_err(CreateError::Code)?;
    // A title that is an ordinal is a picture, not text (see below).
    let title = match &item.title {
        NameOrId::Name(t) => t.clone(),
        _ => String::new(),
    };
    let title_scratch = Scratch::text(state, &title, wide).map_err(CreateError::Code)?;
    let data = if item.data.is_empty() {
        None
    } else {
        Some(Scratch::new(state, &item.data).map_err(CreateError::Code)?)
    };
    let control = create_window_with(
        state,
        NewWindow {
            ex_style: item.ex_style,
            class: ClassName::Name(class.to_string()),
            class_ptr: class_scratch.addr(),
            name: Some(title),
            name_ptr: title_scratch.addr(),
            style: item.style | metrics::WS_CHILD,
            rect: Placement {
                x: px_x(item.x),
                y: px_y(item.y),
                width: px_x(item.cx),
                height: px_y(item.cy),
            },
            parent: dialog,
            menu: u64::from(item.id),
            instance,
            param: data.as_ref().map_or(0, Scratch::addr),
            wide,
            unicode: None,
        },
    )?;
    // A title that is an ordinal names a system icon (`ICON` in a template,
    // or the picture of a message box); the program's own icon resources
    // are not supported yet.
    if let NameOrId::Id(id) = &item.title {
        if let Some(icon) = super::query::system_icon_handle(u64::from(*id)) {
            send_here(state, control, super::controls::STM_SETICON, icon, 0)
                .map_err(CreateError::Exit)?;
        }
    }
    Ok(())
}

// ---- running a modal dialog -----------------------------------------------------------------------

/// The modal dialog's message loop: until `EndDialog`, the dialog's
/// destruction or `WM_QUIT`, each message goes to `IsDialogMessage`, then
/// the usual translate and dispatch. A `WM_QUIT` is left for the program's
/// own loop to see again. Returns what `EndDialog` said.
pub(super) fn run_modal<H: Host>(state: &State<'_, H>, dialog: u64) -> Result<i64, u64> {
    loop {
        let done = {
            let dialogs = state.dialogs.lock().expect("dialogs mutex");
            dialogs.get(&dialog).map_or(true, |d| d.ended)
        };
        if done
            || !state
                .windows
                .lock()
                .expect("windows mutex")
                .is_window(dialog)
        {
            break;
        }
        let ended = || {
            state
                .dialogs
                .lock()
                .expect("dialogs mutex")
                .get(&dialog)
                .map_or(true, |d| d.ended)
        };
        match wait_message_for(state, &Filter::ALL, &ended) {
            Waited::Stop(Some(code)) => return Err(code),
            Waited::Stop(None) => break,
            Waited::Message(m, 0) => {
                let thread = guest_thread::current_id();
                state.message_signal.signal(|| {
                    state
                        .windows
                        .lock()
                        .expect("windows mutex")
                        .post_quit(thread, m.wparam as i32)
                });
                break;
            }
            Waited::Message(m, _) => {
                if is_dialog_message(state, dialog, &m)? {
                    continue;
                }
                input::translate(state, &m);
                match dispatch(state, &m) {
                    Ok(_) | Err(CreateError::Code(_)) | Err(CreateError::Refused) => {}
                    Err(CreateError::Exit(code)) => return Err(code),
                }
            }
        }
    }
    let result = state
        .dialogs
        .lock()
        .expect("dialogs mutex")
        .get(&dialog)
        .map_or(0, |d| d.result);
    Ok(result)
}

/// Ends a modal dialog: its owner takes input again and becomes active,
/// then the dialog goes away.
pub(super) fn finish_modal<H: Host>(state: &State<'_, H>, dialog: u64) -> Result<(), u64> {
    let owner = state
        .dialogs
        .lock()
        .expect("dialogs mutex")
        .get(&dialog)
        .map_or(0, |d| d.disabled_owner);
    if owner != 0 {
        input::set_enabled(state, owner, true)?;
        input::activate(state, owner)?;
    }
    match destroy(state, dialog) {
        Ok(_) => Ok(()),
        Err(GuestExit(code)) => Err(code),
    }
}

/// Reads as much of a template at `ptr` as is readable, up to a limit: how
/// long a `DialogBoxIndirectParam` template is is not told.
fn read_template<H: Host>(state: &State<'_, H>, ptr: u64) -> Result<Vec<u8>, u32> {
    let mut out = Vec::new();
    let mut at = ptr;
    while out.len() < MAX_TEMPLATE {
        let to_page = 4096 - (at % 4096) as usize;
        let mut buffer = vec![0u8; to_page.min(MAX_TEMPLATE - out.len())];
        if ptr == 0 || state.host.read(at as usize, &mut buffer).is_err() {
            break;
        }
        at += buffer.len() as u64;
        out.extend(buffer);
    }
    if out.is_empty() {
        Err(ERROR_NOACCESS)
    } else {
        Ok(out)
    }
}

/// The template a `DialogBox`/`CreateDialog` call names: an `RT_DIALOG`
/// resource of a module, or (`indirect`) a template in memory.
fn template_of<H: Host>(
    state: &State<'_, H>,
    instance: u64,
    what: u64,
    indirect: bool,
    wide: bool,
) -> Result<Template, u32> {
    let bytes = if indirect {
        read_template(state, what)?
    } else {
        let name = super::resource::id(state, wide, what).ok_or(ERROR_NOACCESS)?;
        let modules = state.modules.lock().expect("modules mutex");
        let module = if instance == 0 {
            modules.first()
        } else {
            modules.iter().find(|m| m.base == instance)
        }
        .ok_or(126u32)?;
        let data = super::resource::find(module, &ResourceId::Id(RT_DIALOG), &name, 0)?;
        read_bytes(
            state,
            module.base + u64::from(data.data_rva),
            data.size as usize,
        )
        .ok_or(ERROR_NOACCESS)?
    };
    parse(&bytes)
}

// ---- the calls ---------------------------------------------------------------------------------------

/// The child of `dialog` with `id`, or the failure `GetDlgItem` gives.
fn item_of<H: Host>(state: &State<'_, H>, dialog: u64, id: u32) -> Result<u64, u32> {
    if !state
        .windows
        .lock()
        .expect("windows mutex")
        .is_window(dialog)
    {
        return Err(ERROR_INVALID_WINDOW_HANDLE);
    }
    child_with_id(state, dialog, id).ok_or(ERROR_CONTROL_ID_NOT_FOUND)
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // INT_PTR DialogBoxParamA/W(HINSTANCE, LPCWSTR template, HWND parent,
    // DLGPROC, LPARAM), DialogBoxIndirectParamA/W(HINSTANCE, LPCDLGTEMPLATE,
    // ...): creates the dialog, runs it until EndDialog, returns what that
    // was given; -1 if it could not be created.
    // HWND CreateDialogParamA/W and CreateDialogIndirectParamA/W: the same
    // arguments; the dialog is modeless and its handle is returned.
    for (function, indirect, wide, modal) in [
        ("DialogBoxParamA", false, false, true),
        ("DialogBoxParamW", false, true, true),
        ("DialogBoxIndirectParamA", true, false, true),
        ("DialogBoxIndirectParamW", true, true, true),
        ("CreateDialogParamA", false, false, false),
        ("CreateDialogParamW", false, true, false),
        ("CreateDialogIndirectParamA", true, false, false),
        ("CreateDialogIndirectParamW", true, true, false),
    ] {
        let s = state.clone();
        registry.register(
            if modal { DIALOG_BOX } else { DIALOG_CREATE },
            Evidence::Documented,
            DLLS,
            function,
            5,
            move |call| {
                let failure = if modal { u64::MAX } else { 0 };
                let (instance, what, owner, dlgproc, param) = (
                    call.u64(0),
                    call.u64(1),
                    call.u64(2),
                    call.u64(3),
                    call.u64(4),
                );
                if owner != 0 && !s.windows.lock().expect("windows mutex").is_window(owner) {
                    return fail(&s, call, failure, ERROR_INVALID_WINDOW_HANDLE);
                }
                let template = match template_of(&s, instance, what, indirect, wide) {
                    Ok(t) => t,
                    Err(code) => return fail(&s, call, failure, code),
                };
                let created = create(
                    &s,
                    &template,
                    &Origin {
                        instance,
                        owner,
                        param,
                        dlgproc,
                        wide,
                        modal,
                    },
                );
                let hwnd = match created {
                    Ok(h) => h,
                    Err(CreateError::Code(code)) => return fail(&s, call, failure, code),
                    Err(CreateError::Refused) => return call.set_return_u64(failure),
                    Err(CreateError::Exit(code)) => return call.request_exit(code),
                };
                if !modal {
                    return call.set_return_u64(hwnd);
                }
                let result = run_modal(&s, hwnd);
                if let Err(code) = finish_modal(&s, hwnd) {
                    return call.request_exit(code);
                }
                match result {
                    Ok(result) => call.set_return_u64(result as u64),
                    Err(code) => call.request_exit(code),
                }
            },
        );
    }

    // BOOL EndDialog(HWND, INT_PTR): the dialog stops; a modal one's
    // DialogBox returns the result. The dialog is hidden at once.
    let s = state.clone();
    registry.register(
        DIALOG_END,
        Evidence::Documented,
        DLLS,
        "EndDialog",
        2,
        move |call| {
            if !end(&s, call.u64(0), call.u64(1) as i64) {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            }
            call.set_return_u64(1);
        },
    );

    // LRESULT DefDlgProcA/W(HWND, UINT, WPARAM, LPARAM)
    for (function, wide) in [("DefDlgProcA", false), ("DefDlgProcW", true)] {
        let s = state.clone();
        registry.register(
            DIALOG_PROC_DEFAULT,
            Evidence::Documented,
            DLLS,
            function,
            4,
            move |call| match default_dialog_proc(
                &s,
                call.u64(0),
                call.u64(1) as u32,
                call.u64(2),
                call.u64(3),
                wide,
            ) {
                Ok(r) => call.set_return_u64(r),
                Err(GuestExit(code)) => call.request_exit(code),
            },
        );
    }

    // BOOL IsDialogMessageA/W(HWND hDlg, LPMSG)
    for function in ["IsDialogMessageA", "IsDialogMessageW"] {
        let s = state.clone();
        registry.register(
            DIALOG_MESSAGE,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let Some(msg) = read_bytes(&s, call.u64(1), 48) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let word =
                    |at: usize| u32::from_le_bytes(msg[at..at + 4].try_into().expect("4 bytes"));
                let quad =
                    |at: usize| u64::from_le_bytes(msg[at..at + 8].try_into().expect("8 bytes"));
                let m = Message {
                    hwnd: quad(0),
                    message: word(8),
                    wparam: quad(16),
                    lparam: quad(24),
                    time: word(32),
                    pt: (word(36) as i32, word(40) as i32),
                };
                match is_dialog_message(&s, call.u64(0), &m) {
                    Ok(handled) => call.set_return_u64(u64::from(handled)),
                    Err(code) => call.request_exit(code),
                }
            },
        );
    }

    // LONG GetDialogBaseUnits(void): the width in the low word, the height
    // in the high one. BOOL MapDialogRect(HWND, LPRECT): dialog units to
    // pixels.
    let s = state.clone();
    registry.register(
        DIALOG_UNITS,
        Evidence::Inferred,
        DLLS,
        "GetDialogBaseUnits",
        0,
        move |call| {
            let _ = &s;
            call.set_return_u64((BASE_X as u64) | ((BASE_Y as u64) << 16));
        },
    );
    let s = state.clone();
    registry.register(
        DIALOG_UNITS,
        Evidence::Inferred,
        DLLS,
        "MapDialogRect",
        2,
        move |call| {
            if !s
                .windows
                .lock()
                .expect("windows mutex")
                .is_window(call.u64(0))
            {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            }
            let Some(rect) = read_bytes(&s, call.u64(1), 16) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let at =
                |i: usize| i32::from_le_bytes(rect[i * 4..i * 4 + 4].try_into().expect("4 bytes"));
            let mapped: Vec<u8> = [px_x(at(0)), px_y(at(1)), px_x(at(2)), px_y(at(3))]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect();
            if s.host.write(call.u64(1) as usize, &mapped).is_err() {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(1);
        },
    );

    // HWND GetNextDlgTabItem(HWND hDlg, HWND hCtl, BOOL bPrevious)
    // HWND GetNextDlgGroupItem(HWND hDlg, HWND hCtl, BOOL bPrevious)
    for (function, group) in [("GetNextDlgTabItem", false), ("GetNextDlgGroupItem", true)] {
        let s = state.clone();
        registry.register(
            DIALOG_NAVIGATE,
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let (dialog, from, back) = (call.u64(0), call.u64(1), call.u64(2) as u32 != 0);
                if !s.windows.lock().expect("windows mutex").is_window(dialog) {
                    return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
                }
                let found = if group {
                    next_group(&s, dialog, from, back)
                } else {
                    next_tab(&s, dialog, from, back)
                };
                call.set_return_u64(found);
            },
        );
    }

    // BOOL SetDlgItemTextA/W(HWND, int id, LPCSTR)
    // UINT GetDlgItemTextA/W(HWND, int id, LPSTR, int max)
    // LRESULT SendDlgItemMessageA/W(HWND, int id, UINT, WPARAM, LPARAM)
    // BOOL SetDlgItemInt(HWND, int id, UINT, BOOL signed)
    // UINT GetDlgItemInt(HWND, int id, BOOL *translated, BOOL signed)
    for (function, wide) in [
        ("SetDlgItemTextA", false),
        ("SetDlgItemTextW", true),
        ("GetDlgItemTextA", false),
        ("GetDlgItemTextW", true),
        ("SendDlgItemMessageA", false),
        ("SendDlgItemMessageW", true),
        ("SetDlgItemInt", false),
        ("GetDlgItemInt", false),
    ] {
        let s = state.clone();
        let arity = if function.starts_with("SetDlgItemText") {
            3
        } else if function.starts_with("GetDlgItemText") || function.contains("Int") {
            4
        } else {
            5
        };
        registry.register(
            DIALOG_ITEM,
            Evidence::Documented,
            DLLS,
            function,
            arity,
            move |call| {
                let control = match item_of(&s, call.u64(0), call.u64(1) as u32) {
                    Ok(c) => c,
                    Err(code) => {
                        // A missing control leaves the text buffer empty.
                        if function.starts_with("GetDlgItemText")
                            && call.u64(2) != 0
                            && call.u64(3) != 0
                        {
                            let _ = write_truncated(&s, wide, "", call.u64(2), call.u64(3));
                        }
                        return fail(&s, call, 0, code);
                    }
                };
                let sent = if function.starts_with("SetDlgItemText") {
                    send_message(&s, control, WM_SETTEXT, 0, call.u64(2), wide)
                        .map(|r| u64::from(r != 0))
                } else if function.starts_with("GetDlgItemText") {
                    send_message(&s, control, WM_GETTEXT, call.u64(3), call.u64(2), wide)
                } else if function.starts_with("SendDlgItemMessage") {
                    send_message(
                        &s,
                        control,
                        call.u64(2) as u32,
                        call.u64(3),
                        call.u64(4),
                        wide,
                    )
                } else if function == "SetDlgItemInt" {
                    let value = call.u64(2) as u32;
                    let text = if call.u64(3) as u32 != 0 {
                        (value as i32).to_string()
                    } else {
                        value.to_string()
                    };
                    match Scratch::text(&s, &text, false) {
                        Ok(text) => send_message(&s, control, WM_SETTEXT, 0, text.addr(), false)
                            .map(|r| u64::from(r != 0)),
                        Err(code) => return fail(&s, call, 0, code),
                    }
                } else {
                    let signed = call.u64(3) as u32 != 0;
                    let translated = call.u64(2);
                    let text = (|| {
                        let len = send_message(&s, control, WM_GETTEXTLENGTH, 0, 0, false).ok()?;
                        let buffer = Scratch::new(&s, &vec![0u8; len as usize + 1]).ok()?;
                        send_message(&s, control, WM_GETTEXT, len + 1, buffer.addr(), false)
                            .ok()?;
                        read_text(&s, false, buffer.addr())
                    })();
                    let value = text.as_deref().and_then(|t| parse_int(t, signed));
                    if translated != 0 {
                        let flag = u32::from(value.is_some()).to_le_bytes();
                        let _ = s.host.write(translated as usize, &flag);
                    }
                    return call.set_return_u64(value.unwrap_or(0));
                };
                report_send(&s, call, sent);
            },
        );
    }
}

/// `GetDlgItemInt`'s number: optional minus (if `signed`) and decimal
/// digits only, within 32 bits. Returns the `UINT` it stands for.
fn parse_int(text: &str, signed: bool) -> Option<u64> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) if signed => (true, rest),
        _ => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let magnitude: u64 = digits.parse().ok()?;
    if signed {
        let value = if negative {
            -i64::try_from(magnitude).ok()?
        } else {
            i64::try_from(magnitude).ok()?
        };
        i32::try_from(value).ok().map(|v| u64::from(v as u32))
    } else {
        u32::try_from(magnitude).ok().map(u64::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    fn classic() -> Vec<u8> {
        let mut t = Vec::new();
        t.extend(0x8088_08C0u32.to_le_bytes()); // style
        t.extend(0u32.to_le_bytes());
        t.extend(2u16.to_le_bytes()); // two items
        for v in [10i16, 20, 100, 50] {
            t.extend(v.to_le_bytes());
        }
        t.extend(0u16.to_le_bytes()); // no menu
        t.extend(0u16.to_le_bytes()); // default class
        t.extend(words("Title"));
        // item 1: a custom class and a text
        while t.len() % 4 != 0 {
            t.push(0);
        }
        t.extend(0x5001_0000u32.to_le_bytes());
        t.extend(0u32.to_le_bytes());
        for v in [1i16, 2, 30, 8] {
            t.extend(v.to_le_bytes());
        }
        t.extend(101u16.to_le_bytes());
        t.extend(words("Ctl"));
        t.extend(words("hello"));
        t.extend(0u16.to_le_bytes());
        // item 2: a predefined class, an ordinal title, and creation data
        while t.len() % 4 != 0 {
            t.push(0);
        }
        t.extend(0x5000_0000u32.to_le_bytes());
        t.extend(0u32.to_le_bytes());
        for v in [5i16, 6, 7, 8] {
            t.extend(v.to_le_bytes());
        }
        t.extend(102u16.to_le_bytes());
        t.extend([0xFF, 0xFF, 0x80, 0x00]);
        t.extend([0xFF, 0xFF, 0x07, 0x00]);
        t.extend(4u16.to_le_bytes()); // cbExtra counts itself: 2 bytes follow
        t.extend([0xAA, 0xBB]);
        t
    }

    #[test]
    fn a_classic_template_parses_with_its_items() {
        let mut bytes = classic();
        // DS_SETFONT is in the style (0x40): a point size and a face follow
        // the title, so build it that way.
        let title_end = 4 + 4 + 2 + 8 + 2 + 2 + words("Title").len();
        let mut font = Vec::new();
        font.extend(8u16.to_le_bytes());
        font.extend(words("MS Shell Dlg"));
        bytes.splice(title_end..title_end, font);
        let t = parse(&bytes).expect("parses");
        assert_eq!((t.x, t.y, t.cx, t.cy), (10, 20, 100, 50));
        assert_eq!(t.title, "Title");
        assert_eq!(t.class, NameOrId::None);
        assert_eq!(t.items.len(), 2);
        assert_eq!(t.items[0].class, NameOrId::Name("Ctl".into()));
        assert_eq!(t.items[0].title, NameOrId::Name("hello".into()));
        assert_eq!((t.items[0].id, t.items[0].cx), (101, 30));
        assert_eq!(t.items[1].class, NameOrId::Id(0x80));
        assert_eq!(t.items[1].title, NameOrId::Id(7));
        assert_eq!(t.items[1].data, vec![0xAA, 0xBB]);
    }

    #[test]
    fn an_extended_template_parses_and_a_short_one_is_refused() {
        let mut t = Vec::new();
        t.extend([1, 0, 0xFF, 0xFF]);
        t.extend(0u32.to_le_bytes()); // helpID
        t.extend(0u32.to_le_bytes()); // exstyle
        t.extend(0x8000_0000u32.to_le_bytes());
        t.extend(1u16.to_le_bytes());
        for v in [0i16, 0, 40, 20] {
            t.extend(v.to_le_bytes());
        }
        t.extend([0, 0, 0, 0]); // menu, class
        t.extend(words("Ex"));
        while t.len() % 4 != 0 {
            t.push(0);
        }
        t.extend(0u32.to_le_bytes()); // helpID
        t.extend(0u32.to_le_bytes()); // exstyle
        t.extend(0x5001_0000u32.to_le_bytes());
        for v in [1i16, 1, 10, 10] {
            t.extend(v.to_le_bytes());
        }
        t.extend(0x1_0001u32.to_le_bytes()); // a 32-bit id
        t.extend(words("Ctl"));
        t.extend([0, 0]); // no title
        t.extend(0u16.to_le_bytes()); // cbExtra
        let parsed = parse(&t).expect("parses");
        assert_eq!(parsed.title, "Ex");
        assert_eq!(parsed.items[0].id, 0x1_0001);
        assert_eq!(parsed.items[0].title, NameOrId::None);
        assert!(parse(&t[..t.len() - 12]).is_err());
        assert!(parse(&[]).is_err());
    }

    #[test]
    fn a_mnemonic_is_the_character_after_an_ampersand() {
        assert_eq!(mnemonic_of("&Open"), Some('o'));
        assert_eq!(mnemonic_of("Thre&e"), Some('e'));
        assert_eq!(
            mnemonic_of("Fish && &Chips"),
            Some('c'),
            "&& is a plain ampersand"
        );
        assert_eq!(mnemonic_of("Fish && Chips"), None);
        assert_eq!(mnemonic_of("Trailing&"), None);
        assert_eq!(mnemonic_of("no mark"), None);
        assert_eq!(
            mnemonic_of("&\u{C9}t\u{E9}"),
            Some('\u{e9}'),
            "folded to lower case"
        );
    }

    #[test]
    fn dialog_units_and_numbers() {
        assert_eq!((px_x(50), px_y(50)), (100, 100));
        assert_eq!(parse_int("42", false), Some(42));
        assert_eq!(parse_int("-5", true), Some(0xFFFF_FFFB));
        assert_eq!(parse_int("-5", false), None);
        assert_eq!(parse_int("4294967296", false), None);
        assert_eq!(parse_int("2147483648", true), None);
        assert_eq!(parse_int("", true), None);
        assert_eq!(parse_int("1x", true), None);
    }
}
