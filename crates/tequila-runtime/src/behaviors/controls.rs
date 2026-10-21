//! The standard controls (TQ46): `STATIC`, `BUTTON` and a single-line
//! `EDIT`, as system window classes.
//!
//! Like the dialog class, each class's window procedure is Tequila's own: a
//! sentinel address that `call_proc` answers by calling [`call`]. A control
//! is otherwise an ordinary child window, so its text is the window's text
//! (`GetWindowText`, `SetWindowText` and `WM_SETTEXT` all work on it, and
//! ANSI and Unicode callers are converted as for any window), and it tells
//! its parent what happened with `WM_COMMAND`, as controls do.
//!
//! What a control needs beyond the window (a button's check state, an edit
//! control's selection) is kept in `ProcessState::controls`, by window
//! handle, and dropped when the window is destroyed. They draw with
//! Tequila's 8x8 font and the classic 3-D system colors; how they look is
//! Tequila's, not Windows'.

use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_gdi::{sys_color, Rect, GLYPH_HEIGHT, GLYPH_WIDTH};
use tequila_host::Host;
use tequila_window::{metrics, Class, WindowSystem};

use super::input;
use super::paint::{self, Canvas};
use super::state::ProcessState;
use super::win32::*;
use super::window::{
    default_proc, fail, report_send, send_here, send_message, send_notice, set_window_text,
    window_text, GuestExit,
};
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const CONTROL_BUTTON_CHECK: &str = "CONTROL.BUTTON.CHECK";

pub(super) const DLLS: &[&str] = &["user32.dll"];

/// The classes' window procedures: addresses no guest can have mapped.
pub(super) const NATIVE_PROCS: u64 = 0x7E00_0000_0000_0000;
pub(super) const EDIT_PROC: u64 = NATIVE_PROCS | 0x33;
const RICHEDIT_PROC: u64 = NATIVE_PROCS | 0x3d;
pub(super) const BUTTON_PROC: u64 = NATIVE_PROCS | 0x34;
pub(super) const STATIC_PROC: u64 = NATIVE_PROCS | 0x35;
const LISTBOX_PROC: u64 = NATIVE_PROCS | 0x36;
const SCROLLBAR_PROC: u64 = NATIVE_PROCS | 0x37;
const TOOLBAR_PROC: u64 = NATIVE_PROCS | 0x3b;
const REBAR_PROC: u64 = NATIVE_PROCS | 0x3a;
pub(super) const STATUSBAR_PROC: u64 = NATIVE_PROCS | 0x39;
const COMBOBOX_PROC: u64 = NATIVE_PROCS | 0x38;
const COMBOBOXEX_PROC: u64 = NATIVE_PROCS | 0x3c;

pub(super) const EDIT_ATOM: u16 = 0x8001;
pub(super) const BUTTON_ATOM: u16 = 0x8003;
pub(super) const STATIC_ATOM: u16 = 0x8004;
const LISTBOX_ATOM: u16 = 0x8005;
const SCROLLBAR_ATOM: u16 = 0x8006;
pub(super) const COMBOBOX_ATOM: u16 = 0x8007;

/// Whether `proc` is one of Tequila's own window procedures.
pub(super) fn is_native(proc: u64) -> bool {
    proc & !0xFF == NATIVE_PROCS
}

pub(super) const WM_NCCREATE: u32 = 0x0081;
pub(super) const WM_SETTEXT: u32 = 0x000C;
pub(super) const WM_ENABLE: u32 = 0x000A;
pub(super) const WM_PAINT: u32 = 0x000F;
pub(super) const WM_SETFOCUS: u32 = 0x0007;
pub(super) const WM_KILLFOCUS: u32 = 0x0008;
pub(super) const WM_GETDLGCODE: u32 = 0x0087;
pub(super) const WM_CLEAR: u32 = 0x0303;
pub(super) const WM_COMMAND: u32 = 0x0111;

pub(super) const BM_GETCHECK: u32 = 0x00F0;
pub(super) const BM_SETCHECK: u32 = 0x00F1;
pub(super) const BM_GETSTATE: u32 = 0x00F2;
pub(super) const BM_SETSTATE: u32 = 0x00F3;
pub(super) const BM_SETSTYLE: u32 = 0x00F4;
pub(super) const BM_CLICK: u32 = 0x00F5;
pub(super) const BN_CLICKED: u64 = 0;

pub(super) const EM_GETSEL: u32 = 0x00B0;
pub(super) const EM_SETSEL: u32 = 0x00B1;
pub(super) const EM_GETMODIFY: u32 = 0x00B8;
pub(super) const EM_SETMODIFY: u32 = 0x00B9;
pub(super) const EM_GETLINECOUNT: u32 = 0x00BA;
pub(super) const EM_LINELENGTH: u32 = 0x00C1;
pub(super) const EM_REPLACESEL: u32 = 0x00C2;
pub(super) const EM_CANUNDO: u32 = 0x00C6;
pub(super) const EM_SETLIMITTEXT: u32 = 0x00C5;
pub(super) const EM_SETPASSWORDCHAR: u32 = 0x00CC;
pub(super) const EM_SETREADONLY: u32 = 0x00CF;
pub(super) const EM_GETPASSWORDCHAR: u32 = 0x00D2;
pub(super) const EM_GETLIMITTEXT: u32 = 0x00D5;
pub(super) const EN_SETFOCUS: u64 = 0x0100;
pub(super) const EN_KILLFOCUS: u64 = 0x0200;
pub(super) const EN_CHANGE: u64 = 0x0300;
pub(super) const EN_UPDATE: u64 = 0x0400;

pub(super) const DLGC_WANTARROWS: u64 = 0x0001;
pub(super) const DLGC_WANTALLKEYS: u64 = 0x0004;
pub(super) const DLGC_HASSETSEL: u64 = 0x0008;
pub(super) const DLGC_DEFPUSHBUTTON: u64 = 0x0010;
pub(super) const DLGC_UNDEFPUSHBUTTON: u64 = 0x0020;
pub(super) const DLGC_RADIOBUTTON: u64 = 0x0040;
pub(super) const DLGC_WANTCHARS: u64 = 0x0080;
pub(super) const DLGC_STATIC: u64 = 0x0100;
pub(super) const DLGC_BUTTON: u64 = 0x2000;

pub(super) const BS_TYPEMASK: u32 = 0x0F;
pub(super) const BS_PUSHBUTTON: u32 = 0;
pub(super) const BS_DEFPUSHBUTTON: u32 = 1;
pub(super) const BS_CHECKBOX: u32 = 2;
pub(super) const BS_AUTOCHECKBOX: u32 = 3;
pub(super) const BS_RADIOBUTTON: u32 = 4;
pub(super) const BS_3STATE: u32 = 5;
pub(super) const BS_AUTO3STATE: u32 = 6;
pub(super) const BS_GROUPBOX: u32 = 7;
pub(super) const BS_AUTORADIOBUTTON: u32 = 9;
pub(super) const BS_LEFTTEXT: u32 = 0x20;
pub(super) const BS_ALIGN: u32 = 0x300;

pub(super) const SS_TYPEMASK: u32 = 0x1F;
pub(super) const STM_SETICON: u32 = 0x0170;
pub(super) const STM_GETICON: u32 = 0x0171;
pub(super) const SS_NOPREFIX: u32 = 0x80;
pub(super) const SS_NOTIFY: u32 = 0x100;

pub(super) const ES_CENTER: u32 = 0x0001;
pub(super) const ES_RIGHT: u32 = 0x0002;
pub(super) const ES_UPPERCASE: u32 = 0x0008;
pub(super) const ES_LOWERCASE: u32 = 0x0010;
pub(super) const ES_PASSWORD: u32 = 0x0020;
pub(super) const ES_READONLY: u32 = 0x0800;
pub(super) const ES_NUMBER: u32 = 0x2000;

pub(super) const WS_DISABLED: u32 = 0x0800_0000;
pub(super) const WS_GROUP: u32 = 0x0002_0000;
pub(super) const WS_TABSTOP: u32 = 0x0001_0000;

pub(super) const VK_SPACE: u64 = 0x20;
pub(super) const VK_END: u64 = 0x23;
pub(super) const VK_HOME: u64 = 0x24;
pub(super) const VK_LEFT: u64 = 0x25;
pub(super) const VK_RIGHT: u64 = 0x27;
pub(super) const VK_DELETE: u64 = 0x2E;

pub(super) const COLOR_SCROLLBAR: u32 = 0;
pub(super) const COLOR_BACKGROUND: u32 = 1;
pub(super) const COLOR_WINDOW: u32 = 5;
pub(super) const COLOR_WINDOWFRAME: u32 = 6;
pub(super) const COLOR_WINDOWTEXT: u32 = 8;
pub(super) const COLOR_HIGHLIGHT: u32 = 13;
pub(super) const COLOR_HIGHLIGHTTEXT: u32 = 14;
pub(super) const COLOR_BTNFACE: u32 = 15;
pub(super) const COLOR_BTNSHADOW: u32 = 16;
pub(super) const COLOR_GRAYTEXT: u32 = 17;
pub(super) const COLOR_BTNTEXT: u32 = 18;
pub(super) const COLOR_BTNHIGHLIGHT: u32 = 20;
pub(super) const COLOR_3DDKSHADOW: u32 = 21;

/// The most an edit control holds unless told otherwise.
pub(super) const DEFAULT_LIMIT: usize = 32_767;
/// The edit control's text starts this far in from its client edge.
pub(super) const EDIT_MARGIN: i32 = 2;
/// A check box's or radio button's box.
pub(super) const BOX: i32 = 13;

type State<'h, H> = ProcessState<'h, H>;

/// A RichEdit character's formatting (a `CHARFORMAT` subset). `None` sizes
/// and colors mean the control's default; booleans off mean plain.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CharFmt {
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) underline: bool,
    pub(super) strikeout: bool,
    /// Font size in half-points (RTF `\fsN`), `None` for the default.
    pub(super) half_points: Option<u32>,
    /// Text color as a `COLORREF` (`0x00bbggrr`), `None` for automatic.
    pub(super) color: Option<u32>,
    /// Index into the control's `fonts` table (RTF `\fN`), `None` for the
    /// default face. Interned so `CharFmt` stays `Copy`.
    pub(super) face: Option<u16>,
}

/// Paragraph properties shared by PARAFORMAT and PARAFORMAT2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParaFmt {
    pub(super) start: i32,
    pub(super) right: i32,
    pub(super) offset: i32,
    pub(super) alignment: u16,
    pub(super) tabs: Vec<i32>,
}
impl Default for ParaFmt {
    fn default() -> Self {
        Self {
            start: 0,
            right: 0,
            offset: 0,
            alignment: 1,
            tabs: Vec::new(),
        }
    }
}

/// What a control remembers besides its window.
#[derive(Debug, Clone)]
pub(super) struct ControlState {
    /// A button's `BST_*` check state.
    check: u32,
    /// A button drawn down: held by the mouse (while it is over the button)
    /// or by the space bar.
    pressed: bool,
    /// The mouse button went down on it and has not come up.
    pub(super) tracking: bool,
    pub(super) focused: bool,
    /// An edit control's selection: where it started (the anchor) and where
    /// the caret is, in characters.
    anchor: usize,
    caret: usize,
    limit: usize,
    pub(super) modified: bool,
    /// The exact bytes of an RTF document loaded with `EM_STREAMIN` and not
    /// yet edited. Streamed back out verbatim so an unmodified open/save
    /// round trip keeps formatting this plain-text model cannot otherwise
    /// represent; any edit (`edit_replace`) drops it and output reserializes.
    pub(super) retained_rtf: Option<Vec<u8>>,
    /// One entry per text character (RichEdit character formatting). Kept the
    /// same length as the text by `edit_replace`; empty or mismatched means
    /// "all default", so plain edits need not populate it.
    pub(super) char_fmt: Vec<CharFmt>,
    pub(super) para_fmt: Vec<ParaFmt>,
    /// Font faces referenced by `char_fmt` indices (RTF font table). Interned
    /// on `EM_SETCHARFORMAT`; never shrinks, so indices stay stable.
    pub(super) fonts: Vec<String>,
    /// The format the next inserted characters take when the selection is
    /// empty (`EM_SETCHARFORMAT` with `SCF_SELECTION` and no selection).
    pub(super) pending_fmt: Option<CharFmt>,
    pub(super) default_fmt: CharFmt,
    /// `EM_SETPASSWORDCHAR`'s character, 0 for none.
    password: u32,
    /// The first character shown, when the text is wider than the control.
    scroll: usize,
    /// Scroll bar ranges by `SB_HORZ`, `SB_VERT` and `SB_CTL`: any window's
    /// (drawn by `winbars.rs`) and a scroll bar control's own.
    pub(super) bars: [super::scrollbar::Bar; 3],
    /// A scroll bar's thumb being dragged, or a list box's own.
    pub(super) drag: Option<super::scrollbar::Drag>,
    /// The scroll bar arrow the mouse is holding down.
    pub(super) held: super::scrollbar::Part,
    /// A list box's items.
    pub(super) list: super::listbox::List,
    /// A window's own scroll bar being dragged with the mouse, or held on an
    /// arrow: which bar (`SB_HORZ` or `SB_VERT`) and how.
    pub(super) nc_drag: Option<(usize, super::scrollbar::Drag)>,
    pub(super) nc_held: Option<(usize, super::scrollbar::Part)>,
    /// A static icon control's icon (`STM_SETICON`).
    pub(super) icon: u64,
    /// A combo box's parts and whether it is dropped down.
    pub(super) combo: super::combobox::Combo,
    pub(super) status: super::statusbar::Status,
    pub(super) toolbar: super::toolbar::Toolbar,
    pub(super) rebar: super::rebar::Rebar,
}

impl Default for ControlState {
    fn default() -> Self {
        Self {
            check: 0,
            pressed: false,
            tracking: false,
            focused: false,
            anchor: 0,
            caret: 0,
            limit: DEFAULT_LIMIT,
            modified: false,
            retained_rtf: None,
            char_fmt: Vec::new(),
            para_fmt: Vec::new(),
            fonts: Vec::new(),
            pending_fmt: None,
            default_fmt: CharFmt::default(),
            password: 0,
            scroll: 0,
            bars: Default::default(),
            drag: None,
            held: Default::default(),
            list: Default::default(),
            nc_drag: None,
            nc_held: None,
            icon: 0,
            combo: Default::default(),
            status: Default::default(),
            toolbar: Default::default(),
            rebar: Default::default(),
        }
    }
}

pub(super) fn forget<H: Host>(state: &State<'_, H>, hwnd: u64) {
    state.controls.lock().expect("controls mutex").remove(&hwnd);
}

pub(super) fn with<H: Host, R>(
    state: &State<'_, H>,
    hwnd: u64,
    f: impl FnOnce(&mut ControlState) -> R,
) -> R {
    let mut controls = state.controls.lock().expect("controls mutex");
    f(controls.entry(hwnd).or_default())
}

/// Registers `EDIT`, `BUTTON` and `STATIC` (the dialog class registers
/// itself, in `dialog.rs`).
pub(super) fn register_classes(ws: &mut WindowSystem) {
    for (name, atom, wndproc, style) in [
        ("EDIT", EDIT_ATOM, EDIT_PROC, 0x0008), // CS_DBLCLKS
        ("BUTTON", BUTTON_ATOM, BUTTON_PROC, 0x0008),
        ("STATIC", STATIC_ATOM, STATIC_PROC, 0),
        ("LISTBOX", LISTBOX_ATOM, LISTBOX_PROC, 0x0008),
        ("SCROLLBAR", SCROLLBAR_ATOM, SCROLLBAR_PROC, 0x0008),
        ("COMBOBOX", COMBOBOX_ATOM, COMBOBOX_PROC, 0x0008),
        ("ComboBoxEx32", 0x800b, COMBOBOXEX_PROC, 0x0008),
        ("RichEdit20W", 0x800c, RICHEDIT_PROC, 0x0008),
        ("RichEdit20A", 0x800d, RICHEDIT_PROC, 0x0008),
        ("RICHEDIT", 0x800e, RICHEDIT_PROC, 0x0008),
        ("msctls_statusbar32", 0x8008, STATUSBAR_PROC, 0),
        ("ToolbarWindow32", 0x800a, TOOLBAR_PROC, 0),
        ("ReBarWindow32", 0x8009, REBAR_PROC, 0),
    ] {
        let class = Class {
            name: name.to_string(),
            style,
            wndproc,
            background: u64::from(match name {
                "EDIT" | "LISTBOX" | "COMBOBOX" => COLOR_WINDOW,
                "SCROLLBAR" => COLOR_SCROLLBAR,
                _ => COLOR_BTNFACE,
            }) + 1,
            ..Class::default()
        };
        ws.register_system_class(class, atom)
            .expect("a fresh window system has no standard controls");
    }
}

/// Runs a native window procedure.
pub(super) fn call<H: Host>(
    state: &State<'_, H>,
    proc: u64,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    match proc {
        super::dialog::DIALOG_PROC => super::dialog::proc(state, hwnd, message, wparam, lparam),
        EDIT_PROC => edit_proc(state, hwnd, message, wparam, lparam),
        RICHEDIT_PROC => super::richedit::proc(state, hwnd, message, wparam, lparam),
        BUTTON_PROC => button_proc(state, hwnd, message, wparam, lparam),
        STATIC_PROC => static_proc(state, hwnd, message, wparam, lparam),
        LISTBOX_PROC => super::listbox::listbox_proc(state, hwnd, message, wparam, lparam),
        SCROLLBAR_PROC => super::scrollbar::scrollbar_proc(state, hwnd, message, wparam, lparam),
        COMBOBOX_PROC => super::combobox::combobox_proc(state, hwnd, message, wparam, lparam),
        COMBOBOXEX_PROC => super::comboex::proc(state, hwnd, message, wparam, lparam),
        STATUSBAR_PROC => super::statusbar::proc(state, hwnd, message, wparam, lparam),
        TOOLBAR_PROC => super::toolbar::proc(state, hwnd, message, wparam, lparam),
        REBAR_PROC => super::rebar::proc(state, hwnd, message, wparam, lparam),
        _ => Ok(0),
    }
}

// ---- shared -------------------------------------------------------------------------

pub(super) struct Info {
    pub(super) style: u32,
    pub(super) unicode: bool,
    pub(super) parent: u64,
    pub(super) owner: u64,
    pub(super) id: u64,
}

pub(super) fn info<H: Host>(state: &State<'_, H>, hwnd: u64) -> Option<Info> {
    let ws = state.windows.lock().expect("windows mutex");
    ws.window(hwnd).map(|w| Info {
        style: w.style,
        unicode: w.unicode,
        parent: w.parent,
        owner: w.owner,
        id: w.id,
    })
}

pub(super) fn color(index: u32) -> u32 {
    sys_color(index).unwrap_or(0)
}

/// Tells a control's parent what happened, as `WM_COMMAND`: the
/// notification code and the control's id, and the control's handle.
pub(super) fn notify<H: Host>(state: &State<'_, H>, hwnd: u64, code: u64) -> Result<(), GuestExit> {
    let Some(info) = info(state, hwnd) else {
        return Ok(());
    };
    // A pop-up control (a combo box's drop-down list) has an owner where
    // others have a parent; `GetParent` names the owner too.
    let target = if info.parent != 0 {
        info.parent
    } else {
        info.owner
    };
    if target == 0 {
        return Ok(());
    }
    send_notice(
        state,
        target,
        WM_COMMAND,
        (code << 16) | (info.id & 0xFFFF),
        hwnd,
    )
    .map(|_| ())
    .map_err(GuestExit)
}

pub(super) fn enabled<H: Host>(state: &State<'_, H>, hwnd: u64) -> bool {
    state
        .windows
        .lock()
        .expect("windows mutex")
        .is_enabled(hwnd)
}

/// `text` as a control shows it: `&x` is `x` (Windows underlines it) and
/// `&&` is `&`, unless `keep`.
pub(super) fn strip_prefix(text: &str, keep: bool) -> String {
    if keep {
        return text.to_string();
    }
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '&' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Breaks `text` into lines of at most `columns` characters: at newlines,
/// then at spaces where it can, in the middle of a word where it cannot.
pub(super) fn wrap(text: &str, columns: usize) -> Vec<String> {
    let columns = columns.max(1);
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.trim_end_matches('\r').split(' ') {
            let mut word: Vec<char> = word.chars().collect();
            let joined = line.chars().count() + usize::from(!line.is_empty()) + word.len();
            if !line.is_empty() && joined > columns {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            while word.len() > columns {
                let rest = word.split_off(columns);
                lines.push(word.iter().collect());
                word = rest;
            }
            line.extend(word);
        }
        lines.push(line);
    }
    lines
}

pub(super) fn text_width(text: &str) -> i32 {
    text.chars().count() as i32 * GLYPH_WIDTH
}

/// Something controls draw on: a window's `Canvas`, or the frame that is
/// about to be presented (which is where scroll bars are drawn).
pub(super) trait Drawing {
    fn fill(&self, rect: &Rect, colorref: u32);
    fn frame(&self, rect: &Rect, colorref: u32);
}

impl<H: Host> Drawing for Canvas<'_, '_, H> {
    fn fill(&self, rect: &Rect, colorref: u32) {
        Canvas::fill(self, rect, colorref);
    }
    fn frame(&self, rect: &Rect, colorref: u32) {
        Canvas::frame(self, rect, colorref);
    }
}

/// The combo box an edit control is the edit control of, if it is.
fn combo_of<H: Host>(state: &State<'_, H>, info: &Info) -> Option<u64> {
    let ws = state.windows.lock().expect("windows mutex");
    let parent = ws.window(info.parent)?;
    (parent.class_atom == COMBOBOX_ATOM).then_some(info.parent)
}

/// Sets whether the mouse passes through `hwnd` (`HTTRANSPARENT`): a group
/// box always does, and so does a static control unless it has `SS_NOTIFY`.
fn sync_transparency<H: Host>(state: &State<'_, H>, hwnd: u64) {
    let mut ws = state.windows.lock().expect("windows mutex");
    if let Some(w) = ws.window_mut(hwnd) {
        w.hit_transparent = match w.class_atom {
            BUTTON_ATOM => button_type(w.style) == BS_GROUPBOX,
            STATIC_ATOM => w.style & SS_NOTIFY == 0,
            _ => false,
        };
    }
}

/// What every control does with the messages it does not care about.
pub(super) fn other<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    let wide = info(state, hwnd).is_some_and(|i| i.unicode);
    let result = default_proc(state, hwnd, message, wparam, lparam, wide)?;
    if matches!(message, WM_SETTEXT | WM_ENABLE) {
        paint::invalidate(state, hwnd);
    }
    if message == WM_NCCREATE {
        sync_transparency(state, hwnd);
    }
    Ok(result)
}

// ---- STATIC ---------------------------------------------------------------------------

fn static_proc<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    match message {
        WM_PAINT => {
            let (style, text, icon) = (
                info(state, hwnd).map_or(0, |i| i.style),
                window_text(state, hwnd).unwrap_or_default(),
                with(state, hwnd, |c| c.icon),
            );
            paint::paint_native(state, hwnd, |c| paint_static(c, style, &text, icon));
            Ok(0)
        }
        STM_SETICON => {
            let previous = with(state, hwnd, |c| std::mem::replace(&mut c.icon, wparam));
            paint::invalidate(state, hwnd);
            Ok(previous)
        }
        STM_GETICON => Ok(with(state, hwnd, |c| c.icon)),
        WM_GETDLGCODE => Ok(DLGC_STATIC),
        _ => other(state, hwnd, message, wparam, lparam),
    }
}

fn paint_static<H: Host>(c: &Canvas<'_, '_, H>, style: u32, text: &str, icon: u64) {
    let all = Rect::new(0, 0, c.width, c.height);
    let kind = style & SS_TYPEMASK;
    let shade = match kind {
        4 | 7 => COLOR_WINDOWFRAME,
        5 | 8 => COLOR_BACKGROUND,
        6 | 9 => COLOR_WINDOW,
        _ => 0,
    };
    match kind {
        4..=6 => c.fill(&all, color(shade)),
        7..=9 => c.frame(&all, color(shade)),
        3 => {
            if let Some(index) = super::query::system_icon_index(icon) {
                paint_icon(c, index, 0, 0);
            }
        }
        // SS_LEFT, SS_CENTER, SS_RIGHT, SS_SIMPLE, SS_LEFTNOWORDWRAP
        0..=2 | 0xB | 0xC => {
            let shown = strip_prefix(text, style & SS_NOPREFIX != 0);
            let ink = color(if style & WS_DISABLED != 0 {
                COLOR_GRAYTEXT
            } else {
                COLOR_WINDOWTEXT
            });
            let lines = if kind == 0xB || kind == 0xC {
                vec![shown.replace('\n', " ")]
            } else {
                wrap(&shown, (c.width / GLYPH_WIDTH).max(1) as usize)
            };
            for (i, line) in lines.iter().enumerate() {
                let x = match kind {
                    1 => (c.width - text_width(line)) / 2,
                    2 => c.width - text_width(line),
                    _ => 0,
                };
                c.text(x, i as i32 * GLYPH_HEIGHT, line, ink, None);
            }
        }
        _ => {}
    }
}

/// Draws system icon `index` (see `system_icon_index`) 32 pixels square at
/// (`x`, `y`): Tequila's own shapes, not Windows' pictures.
pub(super) fn paint_icon<H: Host>(c: &Canvas<'_, '_, H>, index: u32, x: i32, y: i32) {
    let rgb = |r: u32, g: u32, b: u32| r | (g << 8) | (b << 16);
    let disc = |color: u32| {
        for row in 0..32 {
            for col in 0..32 {
                let (dx, dy) = (2 * col - 31, 2 * row - 31);
                if dx * dx + dy * dy <= 31 * 31 {
                    c.fill(
                        &Rect::new(x + col, y + row, x + col + 1, y + row + 1),
                        color,
                    );
                }
            }
        }
    };
    // A glyph, made heavier by drawing it twice a pixel apart.
    let glyph = |ch: &str, color: u32| {
        for dx in 0..2 {
            c.text(x + 12 + dx, y + 12, ch, color, None);
        }
    };
    let white = rgb(255, 255, 255);
    match index {
        1 => {
            disc(rgb(200, 30, 30));
            for i in 0..12 {
                for (a, b) in [(i, i), (i, 11 - i)] {
                    c.fill(
                        &Rect::new(x + 10 + a, y + 10 + b, x + 12 + a, y + 12 + b),
                        white,
                    );
                }
            }
        }
        2 => {
            disc(rgb(30, 90, 200));
            glyph("?", white);
        }
        3 => {
            // A triangle, widening downward.
            for row in 0..28 {
                let half = row / 2 + 1;
                c.fill(
                    &Rect::new(x + 16 - half, y + 3 + row, x + 16 + half, y + 4 + row),
                    rgb(245, 200, 30),
                );
            }
            glyph("!", rgb(0, 0, 0));
        }
        4 => {
            disc(rgb(30, 90, 200));
            glyph("i", white);
        }
        _ => {
            // Any other: a small window.
            c.fill(&Rect::new(x + 2, y + 4, x + 30, y + 28), rgb(240, 240, 240));
            c.fill(&Rect::new(x + 2, y + 4, x + 30, y + 10), rgb(0, 120, 215));
            c.frame(&Rect::new(x + 2, y + 4, x + 30, y + 28), rgb(100, 100, 100));
        }
    }
}

// ---- BUTTON ---------------------------------------------------------------------------

/// A button's `BS_*` type.
pub(super) fn button_type(style: u32) -> u32 {
    style & BS_TYPEMASK
}

fn is_check_like(kind: u32) -> bool {
    matches!(
        kind,
        BS_CHECKBOX
            | BS_AUTOCHECKBOX
            | BS_RADIOBUTTON
            | BS_3STATE
            | BS_AUTO3STATE
            | BS_AUTORADIOBUTTON
    )
}

fn is_radio(kind: u32) -> bool {
    matches!(kind, BS_RADIOBUTTON | BS_AUTORADIOBUTTON)
}

fn is_push(kind: u32) -> bool {
    !is_check_like(kind) && kind != BS_GROUPBOX
}

/// The other radio buttons in `hwnd`'s group: the run of controls from
/// the nearest one with `WS_GROUP` at or before it to the next with it.
fn radio_group<H: Host>(state: &State<'_, H>, hwnd: u64) -> Vec<u64> {
    let ws = state.windows.lock().expect("windows mutex");
    let Some(parent) = ws.window(hwnd).map(|w| w.parent) else {
        return Vec::new();
    };
    let children = ws.children(parent);
    let Some(at) = children.iter().position(|&h| h == hwnd) else {
        return Vec::new();
    };
    let grouped = |i: usize| {
        ws.window(children[i])
            .is_some_and(|w| w.style & WS_GROUP != 0)
    };
    let start = (0..=at).rev().find(|&i| grouped(i)).unwrap_or(0);
    let end = (at + 1..children.len())
        .find(|&i| grouped(i))
        .unwrap_or(children.len());
    children[start..end]
        .iter()
        .copied()
        .filter(|&h| {
            h != hwnd
                && ws
                    .window(h)
                    .is_some_and(|w| w.class_atom == BUTTON_ATOM && is_radio(button_type(w.style)))
        })
        .collect()
}

/// A radio button that has been chosen is the one Tab stops at in its
/// group: it takes `WS_TABSTOP`, and the others in the group lose it.
fn take_tab_stop<H: Host>(state: &State<'_, H>, hwnd: u64) {
    let others = radio_group(state, hwnd);
    let mut ws = state.windows.lock().expect("windows mutex");
    for other in others {
        if let Some(w) = ws.window_mut(other) {
            w.style &= !WS_TABSTOP;
        }
    }
    if let Some(w) = ws.window_mut(hwnd) {
        w.style |= WS_TABSTOP;
    }
}

/// A click on a button: what it does to itself, then `BN_CLICKED` to its
/// parent. A check box toggles, an automatic radio button checks itself
/// and unchecks the others in its group.
fn click<H: Host>(state: &State<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    let Some(info) = info(state, hwnd) else {
        return Ok(());
    };
    match button_type(info.style) {
        BS_AUTOCHECKBOX => with(state, hwnd, |c| c.check = u32::from(c.check == 0)),
        BS_AUTO3STATE => with(state, hwnd, |c| c.check = (c.check + 1) % 3),
        BS_AUTORADIOBUTTON => {
            with(state, hwnd, |c| c.check = 1);
            for other in radio_group(state, hwnd) {
                if with(state, other, |c| std::mem::replace(&mut c.check, 0)) != 0 {
                    paint::invalidate(state, other);
                }
            }
            take_tab_stop(state, hwnd);
        }
        BS_GROUPBOX => return Ok(()),
        _ => {}
    }
    paint::invalidate(state, hwnd);
    notify(state, hwnd, BN_CLICKED)
}

fn button_proc<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    let Some(info) = info(state, hwnd) else {
        return Ok(0);
    };
    let kind = button_type(info.style);
    match message {
        WM_PAINT => {
            let text = window_text(state, hwnd).unwrap_or_default();
            let control = with(state, hwnd, |c| c.clone());
            let disabled = !enabled(state, hwnd);
            paint::paint_native(state, hwnd, |c| {
                paint_button(c, info.style, &text, &control, disabled);
            });
            Ok(0)
        }
        WM_GETDLGCODE => Ok(DLGC_BUTTON
            | match kind {
                BS_DEFPUSHBUTTON => DLGC_DEFPUSHBUTTON,
                BS_RADIOBUTTON | BS_AUTORADIOBUTTON => DLGC_RADIOBUTTON,
                k if is_push(k) => DLGC_UNDEFPUSHBUTTON,
                _ => 0,
            }),
        BM_GETCHECK => Ok(u64::from(with(state, hwnd, |c| c.check))),
        BM_SETCHECK => {
            if is_check_like(kind) {
                with(state, hwnd, |c| c.check = (wparam as u32).min(2));
                if is_radio(kind) && wparam == 1 {
                    take_tab_stop(state, hwnd);
                }
                paint::invalidate(state, hwnd);
            }
            Ok(0)
        }
        BM_GETSTATE => Ok(with(state, hwnd, |c| {
            u64::from(c.check) | (u64::from(c.pressed) << 2) | (u64::from(c.focused) << 3)
        })),
        BM_SETSTATE => {
            with(state, hwnd, |c| c.pressed = wparam != 0);
            paint::invalidate(state, hwnd);
            Ok(0)
        }
        BM_SETSTYLE => {
            if let Some(w) = state
                .windows
                .lock()
                .expect("windows mutex")
                .window_mut(hwnd)
            {
                w.style = (w.style & !0xFFFF) | (wparam as u32 & 0xFFFF);
            }
            sync_transparency(state, hwnd);
            if lparam & 0xFFFF != 0 {
                paint::invalidate(state, hwnd);
            }
            Ok(0)
        }
        BM_CLICK => {
            if enabled(state, hwnd) {
                click(state, hwnd)?;
            }
            Ok(0)
        }
        input::WM_LBUTTONDOWN => {
            if kind != BS_GROUPBOX {
                with(state, hwnd, |c| {
                    c.pressed = true;
                    c.tracking = true;
                });
                input::set_capture(state, hwnd).map_err(GuestExit)?;
                if !with(state, hwnd, |c| c.focused) {
                    input::set_focus(state, hwnd).map_err(GuestExit)?;
                }
                paint::invalidate(state, hwnd);
            }
            Ok(0)
        }
        input::WM_MOUSEMOVE => {
            if with(state, hwnd, |c| c.tracking)
                && state.windows.lock().expect("windows mutex").input.capture == hwnd
            {
                let inside = point_inside(state, hwnd, lparam);
                let was = with(state, hwnd, |c| std::mem::replace(&mut c.pressed, inside));
                if was != inside {
                    paint::invalidate(state, hwnd);
                }
            }
            Ok(0)
        }
        input::WM_LBUTTONUP => {
            let tracking = with(state, hwnd, |c| {
                c.pressed = false;
                std::mem::replace(&mut c.tracking, false)
            });
            if state.windows.lock().expect("windows mutex").input.capture == hwnd {
                input::set_capture(state, 0).map_err(GuestExit)?;
            }
            if tracking {
                paint::invalidate(state, hwnd);
                if point_inside(state, hwnd, lparam) {
                    click(state, hwnd)?;
                }
            }
            Ok(0)
        }
        input::WM_CAPTURECHANGED => {
            let was = with(state, hwnd, |c| {
                c.tracking = false;
                std::mem::replace(&mut c.pressed, false)
            });
            if was {
                paint::invalidate(state, hwnd);
            }
            Ok(0)
        }
        input::WM_KEYDOWN if wparam == VK_SPACE && kind != BS_GROUPBOX => {
            with(state, hwnd, |c| c.pressed = true);
            paint::invalidate(state, hwnd);
            Ok(0)
        }
        input::WM_KEYUP if wparam == VK_SPACE => {
            if with(state, hwnd, |c| std::mem::replace(&mut c.pressed, false)) {
                paint::invalidate(state, hwnd);
                click(state, hwnd)?;
            }
            Ok(0)
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let focused = message == WM_SETFOCUS;
            with(state, hwnd, |c| {
                c.focused = focused;
                if !focused {
                    c.pressed = false;
                    c.tracking = false;
                }
            });
            paint::invalidate(state, hwnd);
            Ok(0)
        }
        _ => other(state, hwnd, message, wparam, lparam),
    }
}

/// Whether the client point `MAKELPARAM(x, y)` is inside `hwnd`.
fn point_inside<H: Host>(state: &State<'_, H>, hwnd: u64, lparam: u64) -> bool {
    let (x, y) = (
        i32::from(lparam as u16 as i16),
        i32::from((lparam >> 16) as u16 as i16),
    );
    state
        .windows
        .lock()
        .expect("windows mutex")
        .client_rect(hwnd)
        .is_some_and(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

/// A 3-D rectangle: `top_left` along the top and left edges, `bottom_right`
/// along the bottom and right.
pub(super) fn bevel(c: &impl Drawing, r: &Rect, top_left: u32, bottom_right: u32) {
    c.fill(&Rect::new(r.left, r.top, r.right - 1, r.top + 1), top_left);
    c.fill(
        &Rect::new(r.left, r.top, r.left + 1, r.bottom - 1),
        top_left,
    );
    c.fill(
        &Rect::new(r.left, r.bottom - 1, r.right, r.bottom),
        bottom_right,
    );
    c.fill(
        &Rect::new(r.right - 1, r.top, r.right, r.bottom),
        bottom_right,
    );
}

/// A dotted focus rectangle.
pub(super) fn focus_rect<H: Host>(c: &Canvas<'_, '_, H>, r: &Rect) {
    let ink = color(COLOR_BTNTEXT);
    for x in r.left..r.right {
        if (x - r.left) % 2 == 0 {
            c.fill(&Rect::new(x, r.top, x + 1, r.top + 1), ink);
            c.fill(&Rect::new(x, r.bottom - 1, x + 1, r.bottom), ink);
        }
    }
    for y in r.top..r.bottom {
        if (y - r.top) % 2 == 0 {
            c.fill(&Rect::new(r.left, y, r.left + 1, y + 1), ink);
            c.fill(&Rect::new(r.right - 1, y, r.right, y + 1), ink);
        }
    }
}

fn paint_button<H: Host>(
    c: &Canvas<'_, '_, H>,
    style: u32,
    text: &str,
    control: &ControlState,
    disabled: bool,
) {
    let kind = button_type(style);
    let all = Rect::new(0, 0, c.width, c.height);
    let ink = color(if disabled {
        COLOR_GRAYTEXT
    } else {
        COLOR_BTNTEXT
    });
    let label = strip_prefix(text, false);
    let row = (c.height - GLYPH_HEIGHT) / 2;
    match kind {
        BS_GROUPBOX => {
            let top = GLYPH_HEIGHT / 2;
            let frame = Rect::new(0, top, c.width, c.height);
            c.frame(&frame, color(COLOR_BTNSHADOW));
            c.frame(
                &Rect::new(1, top + 1, c.width - 1, c.height - 1),
                color(COLOR_BTNHIGHLIGHT),
            );
            if !label.is_empty() {
                c.text(
                    GLYPH_WIDTH,
                    0,
                    &format!(" {label} "),
                    ink,
                    Some(color(COLOR_BTNFACE)),
                );
            }
        }
        k if is_check_like(k) => {
            let box_left = if style & BS_LEFTTEXT != 0 {
                c.width - BOX
            } else {
                0
            };
            let top = (c.height - BOX) / 2;
            let region = Rect::new(box_left, top, box_left + BOX, top + BOX);
            if is_radio(k) {
                paint_radio(c, &region, control.check == 1, disabled);
            } else {
                c.fill(&region, color(COLOR_WINDOW));
                bevel(
                    c,
                    &region,
                    color(COLOR_BTNSHADOW),
                    color(COLOR_BTNHIGHLIGHT),
                );
                let inner = Rect::new(
                    region.left + 1,
                    region.top + 1,
                    region.right - 1,
                    region.bottom - 1,
                );
                bevel(c, &inner, color(COLOR_3DDKSHADOW), color(COLOR_WINDOW));
                match control.check {
                    1 => paint_tick(c, &region, ink),
                    2 => c.fill(
                        &Rect::new(
                            region.left + 3,
                            region.top + 3,
                            region.right - 3,
                            region.bottom - 3,
                        ),
                        color(COLOR_BTNSHADOW),
                    ),
                    _ => {}
                }
            }
            let x = if style & BS_LEFTTEXT != 0 { 0 } else { BOX + 5 };
            c.text(x, row, &label, ink, None);
            if control.focused && !label.is_empty() {
                focus_rect(
                    c,
                    &Rect::new(
                        x - 2,
                        row - 2,
                        x + text_width(&label) + 2,
                        row + GLYPH_HEIGHT + 2,
                    ),
                );
            }
        }
        _ => {
            let pushed = control.pressed;
            let mut face = all;
            if kind == BS_DEFPUSHBUTTON {
                c.frame(&all, color(COLOR_WINDOWFRAME));
                face = Rect::new(1, 1, c.width - 1, c.height - 1);
            }
            c.fill(&face, color(COLOR_BTNFACE));
            if pushed {
                c.frame(&face, color(COLOR_BTNSHADOW));
            } else {
                bevel(c, &face, color(COLOR_BTNHIGHLIGHT), color(COLOR_3DDKSHADOW));
                let inner = Rect::new(face.left + 1, face.top + 1, face.right - 1, face.bottom - 1);
                bevel(c, &inner, color(COLOR_BTNHIGHLIGHT), color(COLOR_BTNSHADOW));
            }
            let shift = i32::from(pushed);
            let width = text_width(&label);
            let x = match style & BS_ALIGN {
                0x100 => 6,
                0x200 => c.width - width - 6,
                _ => (c.width - width) / 2,
            };
            c.text(x + shift, row + shift, &label, ink, None);
            if control.focused {
                focus_rect(
                    c,
                    &Rect::new(face.left + 3, face.top + 3, face.right - 3, face.bottom - 3),
                );
            }
        }
    }
}

fn paint_tick<H: Host>(c: &Canvas<'_, '_, H>, r: &Rect, ink: u32) {
    let (x, y) = (r.left + 3, r.top + 6);
    for i in 0..3 {
        c.line(x + i, y + i, x + i, y + i + 2, ink);
    }
    for i in 0..4 {
        c.line(x + 3 + i, y + 2 - i, x + 3 + i, y + 4 - i, ink);
    }
}

fn paint_radio<H: Host>(c: &Canvas<'_, '_, H>, r: &Rect, checked: bool, disabled: bool) {
    let inside = |x: i32, y: i32, radius2: i32| {
        // Twice the coordinates, so the circle's center is a whole number.
        let (dx, dy) = (2 * x - (BOX - 1), 2 * y - (BOX - 1));
        dx * dx + dy * dy <= radius2
    };
    let (outer, inner, dot) = (BOX * BOX, (BOX - 2) * (BOX - 2), 25);
    for y in 0..BOX {
        for x in 0..BOX {
            let shade = if inside(x, y, dot) && checked {
                Some(color(if disabled {
                    COLOR_GRAYTEXT
                } else {
                    COLOR_BTNTEXT
                }))
            } else if inside(x, y, inner) {
                Some(color(COLOR_WINDOW))
            } else if inside(x, y, outer) {
                Some(color(COLOR_BTNSHADOW))
            } else {
                None
            };
            if let Some(shade) = shade {
                let (px, py) = (r.left + x, r.top + y);
                c.fill(&Rect::new(px, py, px + 1, py + 1), shade);
            }
        }
    }
}

// ---- EDIT ------------------------------------------------------------------------------

fn edit_chars<H: Host>(state: &State<'_, H>, hwnd: u64) -> Vec<char> {
    window_text(state, hwnd)
        .unwrap_or_default()
        .chars()
        .collect()
}

/// The selection as (start, end), in order.
pub(super) fn selection(control: &ControlState) -> (usize, usize) {
    (
        control.anchor.min(control.caret),
        control.anchor.max(control.caret),
    )
}

/// Replaces characters `start..end` with `insert`, keeping to the limit,
/// and puts the caret after it. `EN_UPDATE` and `EN_CHANGE` follow, as
/// after any change the user makes. Returns whether anything changed.
fn edit_replace<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    start: usize,
    end: usize,
    insert: &[char],
) -> Result<bool, GuestExit> {
    let mut chars = edit_chars(state, hwnd);
    let (start, end) = (
        start.min(chars.len()),
        end.min(chars.len()).max(start.min(chars.len())),
    );
    let limit = with(state, hwnd, |c| c.limit);
    let room = limit.saturating_sub(chars.len() - (end - start));
    let insert = &insert[..insert.len().min(room)];
    if insert.is_empty() && start == end {
        return Ok(false);
    }
    let original_len = chars.len();
    let old_paragraph_starts: Vec<usize> = std::iter::once(0)
        .chain(
            chars
                .iter()
                .enumerate()
                .filter_map(|(i, ch)| (*ch == '\n').then_some(i + 1)),
        )
        .collect();
    chars.splice(start..end, insert.iter().copied());
    set_window_text(state, hwnd, chars.iter().collect());
    with(state, hwnd, |c| {
        // Keep per-character formatting aligned with the text. Inserted
        // characters take the pending format (an empty-selection
        // EM_SETCHARFORMAT) or inherit the character to their left.
        if !c.char_fmt.is_empty() || c.pending_fmt.is_some() || c.default_fmt != CharFmt::default()
        {
            c.char_fmt.resize(original_len, c.default_fmt);
            let inherit = c.pending_fmt.take().unwrap_or_else(|| {
                let at = start.saturating_sub(1);
                c.char_fmt.get(at).copied().unwrap_or(c.default_fmt)
            });
            c.char_fmt
                .splice(start..end, std::iter::repeat(inherit).take(insert.len()));
        }
        if !c.para_fmt.is_empty() {
            let mut formats = Vec::new();
            for at in std::iter::once(0).chain(
                chars
                    .iter()
                    .enumerate()
                    .filter_map(|(i, ch)| (*ch == '\n').then_some(i + 1)),
            ) {
                let old_at = if at <= start {
                    at
                } else if at <= start + insert.len() {
                    start
                } else {
                    at - insert.len() + end - start
                };
                let paragraph =
                    old_paragraph_starts.partition_point(|at| *at <= old_at.min(original_len)) - 1;
                formats.push(c.para_fmt.get(paragraph).cloned().unwrap_or_default());
            }
            c.para_fmt = formats;
        }
        c.caret = start + insert.len();
        c.anchor = c.caret;
        c.modified = true;
        c.retained_rtf = None;
    });
    notify(state, hwnd, EN_UPDATE)?;
    paint::invalidate(state, hwnd);
    notify(state, hwnd, EN_CHANGE)?;
    Ok(true)
}

/// Deletes the selection, or if there is none the `back` character before
/// the caret or the one after it.
fn edit_delete<H: Host>(state: &State<'_, H>, hwnd: u64, back: bool) -> Result<(), GuestExit> {
    let (start, end) = with(state, hwnd, |c| selection(c));
    if start != end {
        edit_replace(state, hwnd, start, end, &[])?;
    } else if back && start > 0 {
        edit_replace(state, hwnd, start - 1, start, &[])?;
    } else if !back && start < edit_chars(state, hwnd).len() {
        edit_replace(state, hwnd, start, start + 1, &[])?;
    }
    Ok(())
}

/// Moves the caret, extending the selection if `extend`.
fn edit_move<H: Host>(state: &State<'_, H>, hwnd: u64, to: usize, extend: bool) {
    with(state, hwnd, |c| {
        c.caret = to;
        if !extend {
            c.anchor = to;
        }
    });
    paint::invalidate(state, hwnd);
}

pub(super) fn set_edit_selection<H: Host>(state: &State<'_, H>, hwnd: u64, at: usize) {
    with(state, hwnd, |c| {
        c.anchor = at;
        c.caret = at;
        c.modified = false;
    });
}

pub(super) fn edit_proc<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    let Some(info) = info(state, hwnd) else {
        return Ok(0);
    };
    let read_only = info.style & ES_READONLY != 0;
    let len = || edit_chars(state, hwnd).len();
    match message {
        WM_PAINT => {
            let chars = edit_chars(state, hwnd);
            let control = with(state, hwnd, |c| c.clone());
            let (edge, ex_style) = {
                let ws = state.windows.lock().expect("windows mutex");
                ws.window(hwnd).map_or((0, 0), |w| (w.style, w.ex_style))
            };
            let disabled = !enabled(state, hwnd);
            let mut scroll = control.scroll;
            paint::paint_native(state, hwnd, |c| {
                scroll = paint_edit(
                    c,
                    &info,
                    &chars,
                    &control,
                    disabled || read_only,
                    edge,
                    ex_style,
                );
            });
            with(state, hwnd, |c| c.scroll = scroll);
            Ok(0)
        }
        WM_SETTEXT => {
            let result = other(state, hwnd, message, wparam, lparam)?;
            with(state, hwnd, |c| {
                c.caret = 0;
                c.anchor = 0;
                c.scroll = 0;
                c.modified = false;
                c.retained_rtf = None;
                c.char_fmt.clear();
                c.para_fmt.clear();
                c.pending_fmt = None;
            });
            notify(state, hwnd, EN_UPDATE)?;
            notify(state, hwnd, EN_CHANGE)?;
            Ok(result)
        }
        WM_GETDLGCODE => {
            // The edit control of a combo box wants what the combo wants
            // (every key, while it is dropped down).
            let extra = match combo_of(state, &info) {
                Some(combo) => {
                    send_here(state, combo, WM_GETDLGCODE, wparam, lparam).map_err(GuestExit)?
                }
                None => 0,
            };
            Ok(DLGC_HASSETSEL | DLGC_WANTCHARS | DLGC_WANTARROWS | extra)
        }
        // A combo box's edit control passes on the keys that move through
        // the list and the ones that end it.
        input::WM_KEYDOWN
            if combo_of(state, &info).is_some() && super::combobox::forwards(wparam) =>
        {
            let combo = combo_of(state, &info).expect("checked");
            send_here(state, combo, message, wparam, lparam).map_err(GuestExit)
        }
        input::WM_CHAR => {
            let Some(ch) = char::from_u32(wparam as u32) else {
                return Ok(0);
            };
            let (start, end) = with(state, hwnd, |c| selection(c));
            match ch {
                '\u{1}' => {
                    // Ctrl+A
                    with(state, hwnd, |c| {
                        c.anchor = 0;
                        c.caret = len();
                    });
                    paint::invalidate(state, hwnd);
                }
                '\u{8}' if !read_only => edit_delete(state, hwnd, true)?,
                c if c < ' ' || c == '\u{7f}' => {}
                c if !read_only => {
                    if info.style & ES_NUMBER != 0 && !c.is_ascii_digit() {
                        return Ok(0);
                    }
                    let c = if info.style & ES_UPPERCASE != 0 {
                        c.to_uppercase().next().unwrap_or(c)
                    } else if info.style & ES_LOWERCASE != 0 {
                        c.to_lowercase().next().unwrap_or(c)
                    } else {
                        c
                    };
                    edit_replace(state, hwnd, start, end, &[c])?;
                }
                _ => {}
            }
            Ok(0)
        }
        input::WM_KEYDOWN => {
            let extend = state
                .windows
                .lock()
                .expect("windows mutex")
                .input
                .is_down(input::VK_SHIFT);
            let caret = with(state, hwnd, |c| c.caret);
            match wparam {
                VK_LEFT => edit_move(state, hwnd, caret.saturating_sub(1), extend),
                VK_RIGHT => edit_move(state, hwnd, (caret + 1).min(len()), extend),
                VK_HOME => edit_move(state, hwnd, 0, extend),
                VK_END => edit_move(state, hwnd, len(), extend),
                VK_DELETE if !read_only => edit_delete(state, hwnd, false)?,
                _ => {}
            }
            Ok(0)
        }
        WM_CLEAR => {
            if !read_only {
                let (start, end) = with(state, hwnd, |c| selection(c));
                edit_replace(state, hwnd, start, end, &[])?;
            }
            Ok(0)
        }
        input::WM_LBUTTONDOWN => {
            if !with(state, hwnd, |c| c.focused) {
                input::set_focus(state, hwnd).map_err(GuestExit)?;
            }
            input::set_capture(state, hwnd).map_err(GuestExit)?;
            let at = edit_index(state, hwnd, lparam);
            edit_move(state, hwnd, at, wparam & input::MK_SHIFT != 0);
            Ok(0)
        }
        input::WM_MOUSEMOVE => {
            if state.windows.lock().expect("windows mutex").input.capture == hwnd {
                let at = edit_index(state, hwnd, lparam);
                edit_move(state, hwnd, at, true);
            }
            Ok(0)
        }
        input::WM_LBUTTONUP => {
            if state.windows.lock().expect("windows mutex").input.capture == hwnd {
                input::set_capture(state, 0).map_err(GuestExit)?;
            }
            Ok(0)
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let focused = message == WM_SETFOCUS;
            with(state, hwnd, |c| c.focused = focused);
            paint::invalidate(state, hwnd);
            notify(
                state,
                hwnd,
                if focused { EN_SETFOCUS } else { EN_KILLFOCUS },
            )?;
            Ok(0)
        }
        EM_GETSEL => {
            let (start, end) = with(state, hwnd, |c| selection(c));
            for (ptr, value) in [(wparam, start), (lparam, end)] {
                if ptr != 0 {
                    let _ = state
                        .host
                        .write(ptr as usize, &(value as u32).to_le_bytes());
                }
            }
            Ok((start as u64 & 0xFFFF) | ((end as u64 & 0xFFFF) << 16))
        }
        EM_SETSEL => {
            let length = len();
            let (start, end) = (wparam as u32 as i32, lparam as u32 as i32);
            with(state, hwnd, |c| {
                if start < 0 {
                    c.anchor = c.caret; // -1: no selection
                } else {
                    c.anchor = (start as usize).min(length);
                    c.caret = if end < 0 {
                        length
                    } else {
                        (end as usize).min(length)
                    };
                }
            });
            paint::invalidate(state, hwnd);
            Ok(1)
        }
        EM_REPLACESEL => {
            let text = if lparam == 0 {
                String::new()
            } else {
                super::window::read_text(state, info.unicode, lparam).unwrap_or_default()
            };
            let (start, end) = with(state, hwnd, |c| selection(c));
            let chars: Vec<char> = text.chars().collect();
            edit_replace(state, hwnd, start, end, &chars)?;
            Ok(1)
        }
        EM_GETMODIFY => Ok(u64::from(with(state, hwnd, |c| c.modified))),
        EM_SETMODIFY => {
            with(state, hwnd, |c| c.modified = wparam != 0);
            Ok(0)
        }
        EM_SETLIMITTEXT => {
            let limit = if wparam == 0 {
                DEFAULT_LIMIT
            } else {
                wparam as usize
            };
            with(state, hwnd, |c| c.limit = limit);
            Ok(0)
        }
        EM_GETLIMITTEXT => Ok(with(state, hwnd, |c| c.limit) as u64),
        EM_SETREADONLY => {
            if let Some(w) = state
                .windows
                .lock()
                .expect("windows mutex")
                .window_mut(hwnd)
            {
                if wparam != 0 {
                    w.style |= ES_READONLY;
                } else {
                    w.style &= !ES_READONLY;
                }
            }
            paint::invalidate(state, hwnd);
            Ok(1)
        }
        EM_SETPASSWORDCHAR => {
            with(state, hwnd, |c| c.password = wparam as u32);
            paint::invalidate(state, hwnd);
            Ok(0)
        }
        EM_GETPASSWORDCHAR => {
            let set = with(state, hwnd, |c| c.password);
            Ok(if set == 0 && info.style & ES_PASSWORD != 0 {
                u64::from('*')
            } else {
                u64::from(set)
            })
        }
        EM_GETLINECOUNT => Ok(1),
        EM_LINELENGTH => Ok(len() as u64),
        EM_CANUNDO => Ok(0),
        _ => other(state, hwnd, message, wparam, lparam),
    }
}

/// The character index a click at the client point `lparam` is between.
fn edit_index<H: Host>(state: &State<'_, H>, hwnd: u64, lparam: u64) -> usize {
    let x = i32::from(lparam as u16 as i16);
    let scroll = with(state, hwnd, |c| c.scroll) as i32;
    let column = ((x - EDIT_MARGIN + GLYPH_WIDTH / 2).div_euclid(GLYPH_WIDTH) + scroll).max(0);
    (column as usize).min(edit_chars(state, hwnd).len())
}

/// Draws a window's own border (`WS_BORDER`, `WS_EX_CLIENTEDGE`), which is
/// outside its client area.
pub(super) fn paint_border<H: Host>(c: &Canvas<'_, '_, H>, style: u32, ex_style: u32) {
    let inset = metrics::insets(style, ex_style, c.dpi());
    if inset.left > 0 {
        let edge = Rect::new(
            -inset.left,
            -inset.top,
            c.width + inset.right,
            c.height + inset.bottom,
        );
        if ex_style & metrics::WS_EX_CLIENTEDGE != 0 {
            bevel(c, &edge, color(COLOR_BTNSHADOW), color(COLOR_BTNHIGHLIGHT));
            let inner = Rect::new(edge.left + 1, edge.top + 1, edge.right - 1, edge.bottom - 1);
            bevel(c, &inner, color(COLOR_3DDKSHADOW), color(COLOR_WINDOW));
        } else {
            c.frame(&edge, color(COLOR_WINDOWFRAME));
        }
    }
}

/// Paints an edit control; returns the scroll position it settled on, so
/// the caret is in view.
fn paint_edit<H: Host>(
    c: &Canvas<'_, '_, H>,
    info: &Info,
    chars: &[char],
    control: &ControlState,
    flat: bool,
    style: u32,
    ex_style: u32,
) -> usize {
    paint_border(c, style, ex_style);
    let ink = color(if flat && info.style & ES_READONLY == 0 {
        COLOR_GRAYTEXT
    } else {
        COLOR_WINDOWTEXT
    });
    c.fill(
        &Rect::new(0, 0, c.width, c.height),
        color(if flat { COLOR_BTNFACE } else { COLOR_WINDOW }),
    );
    let shown: Vec<char> = if info.style & ES_PASSWORD != 0 || control.password != 0 {
        let mask = char::from_u32(control.password)
            .filter(|_| control.password != 0)
            .unwrap_or('*');
        chars.iter().map(|_| mask).collect()
    } else {
        chars.to_vec()
    };
    let columns = ((c.width - 2 * EDIT_MARGIN) / GLYPH_WIDTH).max(1) as usize;
    let mut scroll = control.scroll.min(shown.len());
    if control.caret < scroll {
        scroll = control.caret;
    } else if control.caret > scroll + columns {
        scroll = control.caret - columns;
    }
    let visible: Vec<char> = shown
        .iter()
        .copied()
        .skip(scroll)
        .take(columns + 1)
        .collect();
    let used = visible.len() as i32 * GLYPH_WIDTH;
    let x0 = if info.style & ES_CENTER != 0 {
        ((c.width - used) / 2).max(EDIT_MARGIN)
    } else if info.style & ES_RIGHT != 0 {
        (c.width - used - EDIT_MARGIN).max(EDIT_MARGIN)
    } else {
        EDIT_MARGIN
    };
    let y = (c.height - GLYPH_HEIGHT) / 2;
    let (start, end) = selection(control);
    for (i, ch) in visible.iter().enumerate() {
        let index = scroll + i;
        let x = x0 + i as i32 * GLYPH_WIDTH;
        let selected = control.focused && index >= start && index < end;
        let (fg, bg) = if selected {
            (color(COLOR_HIGHLIGHTTEXT), Some(color(COLOR_HIGHLIGHT)))
        } else {
            (ink, None)
        };
        c.text(x, y, &ch.to_string(), fg, bg);
    }
    if control.focused && start == end {
        let x = x0 + (control.caret - scroll) as i32 * GLYPH_WIDTH;
        c.fill(
            &Rect::new(x, y - 1, x + 1, y + GLYPH_HEIGHT + 1),
            color(COLOR_WINDOWTEXT),
        );
    }
    scroll
}

/// Makes `hwnd`, if it is a push button, the default one or an ordinary
/// one (`BS_DEFPUSHBUTTON` or `BS_PUSHBUTTON`), as `DM_SETDEFID` does.
pub(super) fn set_default_push<H: Host>(state: &State<'_, H>, hwnd: u64, default: bool) {
    let changed = {
        let mut ws = state.windows.lock().expect("windows mutex");
        match ws.window_mut(hwnd) {
            Some(w) if w.class_atom == BUTTON_ATOM => {
                let kind = button_type(w.style);
                let wanted = if default {
                    BS_DEFPUSHBUTTON
                } else {
                    BS_PUSHBUTTON
                };
                let from = if default {
                    BS_PUSHBUTTON
                } else {
                    BS_DEFPUSHBUTTON
                };
                let change = kind == from;
                if change {
                    w.style = (w.style & !BS_TYPEMASK) | wanted;
                }
                change
            }
            _ => false,
        }
    };
    if changed {
        paint::invalidate(state, hwnd);
    }
}

// ---- CheckDlgButton and friends ----------------------------------------------------------------

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let item = |s: &State<'_, H>, dialog: u64, id: u32| -> Result<u64, u32> {
        let ws = s.windows.lock().expect("windows mutex");
        if !ws.is_window(dialog) {
            return Err(1400);
        }
        ws.children(dialog)
            .into_iter()
            .find(|h| ws.window(*h).is_some_and(|w| w.id as u32 == id))
            .ok_or(1421)
    };

    // BOOL CheckDlgButton(HWND, int id, UINT check)
    let s = state.clone();
    registry.register(
        CONTROL_BUTTON_CHECK,
        Evidence::Documented,
        DLLS,
        "CheckDlgButton",
        3,
        move |call: &mut ImportCall| match item(&s, call.u64(0), call.u64(1) as u32) {
            Ok(control) => {
                let sent = send_message(&s, control, BM_SETCHECK, call.u64(2), 0, false);
                report_send(&s, call, sent.map(|_| 1));
            }
            Err(code) => fail(&s, call, 0, code),
        },
    );

    // UINT IsDlgButtonChecked(HWND, int id): the check state, or 0 for no
    // such control.
    let s = state.clone();
    registry.register(
        CONTROL_BUTTON_CHECK,
        Evidence::Documented,
        DLLS,
        "IsDlgButtonChecked",
        2,
        move |call: &mut ImportCall| match item(&s, call.u64(0), call.u64(1) as u32) {
            Ok(control) => {
                let sent = send_message(&s, control, BM_GETCHECK, 0, 0, false);
                report_send(&s, call, sent);
            }
            Err(code) => fail(&s, call, 0, code),
        },
    );

    // BOOL CheckRadioButton(HWND, int first, int last, int checked): checks
    // one of a range of buttons and unchecks the rest.
    let s = state.clone();
    registry.register(
        CONTROL_BUTTON_CHECK,
        Evidence::Documented,
        DLLS,
        "CheckRadioButton",
        4,
        move |call: &mut ImportCall| {
            let (dialog, first, last, checked) = (
                call.u64(0),
                call.u64(1) as u32,
                call.u64(2) as u32,
                call.u64(3) as u32,
            );
            if first > last || checked < first || checked > last {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            for id in first..=last {
                match item(&s, dialog, id) {
                    Ok(control) => {
                        let check = u64::from(id == checked);
                        if let Err(e) = send_message(&s, control, BM_SETCHECK, check, 0, false) {
                            return report_send(&s, call, Err(e));
                        }
                    }
                    Err(code) => return fail(&s, call, 0, code),
                }
            }
            call.set_return_u64(1);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mnemonics_are_hidden_and_doubled_ampersands_shown() {
        assert_eq!(strip_prefix("&Open", false), "Open");
        assert_eq!(strip_prefix("Fish && &Chips", false), "Fish & Chips");
        assert_eq!(strip_prefix("A&", false), "A");
        assert_eq!(strip_prefix("&Open", true), "&Open");
    }

    #[test]
    fn text_wraps_at_spaces_and_newlines() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("a\nb", 10), ["a", "b"]);
        assert_eq!(wrap("abcdefgh", 3), ["abc", "def", "gh"]);
        assert_eq!(wrap("", 5), [""]);
        assert_eq!(wrap("x", 0), ["x"]);
    }

    #[test]
    fn button_types_and_selection_order() {
        assert!(is_push(BS_DEFPUSHBUTTON) && is_push(BS_PUSHBUTTON));
        assert!(is_check_like(BS_AUTORADIOBUTTON) && is_radio(BS_AUTORADIOBUTTON));
        assert!(!is_push(BS_GROUPBOX) && !is_check_like(BS_GROUPBOX));
        let c = ControlState {
            anchor: 5,
            caret: 2,
            ..ControlState::default()
        };
        assert_eq!(selection(&c), (2, 5));
    }
}
