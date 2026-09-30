//! The `COMBOBOX` control (TQ49): a box that shows one choice from a list,
//! in three styles: `CBS_SIMPLE` (an edit control with the list always
//! showing under it), `CBS_DROPDOWN` (an edit control and a button that
//! drops the list down) and `CBS_DROPDOWNLIST` (the choice shown, not
//! edited, and a button to drop the list down).
//!
//! It is built as Windows builds it, out of controls that already exist: an
//! `EDIT` child (identifier `0x3E9`) for the first two styles, and a
//! `LISTBOX` (identifier `0x3E8`) that holds the items: a child of the
//! combo box, under the edit control, for `CBS_SIMPLE`, and for the other
//! styles a pop-up window it owns, hidden until it is dropped down and
//! positioned under the combo box then, in the screen's coordinates. The
//! combo box's `CB_*` messages are the list's `LB_*` ones; what the edit
//! control and the list tell it (`EN_*`, `LBN_*`) become `CBN_*` for its
//! parent.
//!
//! A dropped-down list has the mouse: it captures it, highlights what the
//! mouse is over, and tells the combo box when the button comes up over an
//! item (`INTERNAL_COMMIT`) or goes down outside (`INTERNAL_OUTSIDE`).
//!
//! For the drop-down styles the window's height is the height of the box
//! plus the list, as `CreateWindow` is given it, but the window itself is
//! only as tall as the box; the rest is what the list may take when it
//! drops down.

use tequila_gdi::{Rect, GLYPH_HEIGHT};
use tequila_host::Host;

use super::controls::*;
use super::input;
use super::listbox::{LBN_SELCHANGE, LBS_NOTIFY, LBS_SORT, WS_VSCROLL};
use super::paint;
use super::place;
use super::scrollbar::THICKNESS;
use super::state::ProcessState;
use super::window::{
    create_window_with, send_here, send_message, show, write_truncated, ClassName, CreateError,
    GuestExit, NewWindow, Scratch,
};
use tequila_window::Placement;

pub(super) const CBS_KIND: u32 = 0x0003;
pub(super) const CBS_SIMPLE: u32 = 1;
#[allow(dead_code)]
pub(super) const CBS_DROPDOWN: u32 = 2;
pub(super) const CBS_DROPDOWNLIST: u32 = 3;
const CBS_SORT: u32 = 0x0100;
const CBS_UPPERCASE: u32 = 0x2000;
const CBS_LOWERCASE: u32 = 0x4000;

pub(super) const CB_ERR: u64 = u64::MAX;

const CB_GETEDITSEL: u32 = 0x0140;
const CB_LIMITTEXT: u32 = 0x0141;
const CB_SETEDITSEL: u32 = 0x0142;
const CB_ADDSTRING: u32 = 0x0143;
const CB_DELETESTRING: u32 = 0x0144;
const CB_GETCOUNT: u32 = 0x0146;
const CB_GETCURSEL: u32 = 0x0147;
pub(super) const CB_GETLBTEXT: u32 = 0x0148;
pub(super) const CB_GETLBTEXTLEN: u32 = 0x0149;
const CB_INSERTSTRING: u32 = 0x014A;
const CB_RESETCONTENT: u32 = 0x014B;
const CB_FINDSTRING: u32 = 0x014C;
const CB_SELECTSTRING: u32 = 0x014D;
const CB_SETCURSEL: u32 = 0x014E;
const CB_SHOWDROPDOWN: u32 = 0x014F;
const CB_GETITEMDATA: u32 = 0x0150;
const CB_SETITEMDATA: u32 = 0x0151;
const CB_GETDROPPEDCONTROLRECT: u32 = 0x0152;
const CB_SETITEMHEIGHT: u32 = 0x0153;
const CB_GETITEMHEIGHT: u32 = 0x0154;
const CB_SETEXTENDEDUI: u32 = 0x0155;
const CB_GETEXTENDEDUI: u32 = 0x0156;
const CB_GETDROPPEDSTATE: u32 = 0x0157;
const CB_FINDSTRINGEXACT: u32 = 0x0158;
const CB_GETTOPINDEX: u32 = 0x015B;
const CB_SETTOPINDEX: u32 = 0x015C;
const CB_INITSTORAGE: u32 = 0x0161;

const CBN_SELCHANGE: u64 = 1;
const CBN_DBLCLK: u64 = 2;
const CBN_SETFOCUS: u64 = 3;
const CBN_KILLFOCUS: u64 = 4;
const CBN_EDITCHANGE: u64 = 5;
const CBN_EDITUPDATE: u64 = 6;
const CBN_DROPDOWN: u64 = 7;
const CBN_CLOSEUP: u64 = 8;
const CBN_SELENDOK: u64 = 9;
const CBN_SELENDCANCEL: u64 = 10;

/// What a drop-down list tells its combo box (private to Tequila).
pub(super) const INTERNAL_COMMIT: u32 = 0x1BF0;
pub(super) const INTERNAL_OUTSIDE: u32 = 0x1BF1;

/// The identifiers Windows gives a combo box's list and edit control.
pub(super) const LIST_ID: u64 = 0x03E8;
pub(super) const EDIT_ID: u64 = 0x03E9;

const WM_SIZE: u32 = 0x0005;
const WM_NCCREATE: u32 = 0x0081;
const WS_HSCROLL: u32 = 0x0010_0000;
const WM_CREATE: u32 = 0x0001;
const WM_LBUTTONDBLCLK_CODE: u64 = 2;
const WM_SETTEXT: u32 = 0x000C;
const WM_GETTEXT: u32 = 0x000D;
const WM_GETTEXTLENGTH: u32 = 0x000E;
const LB_GETTEXT_MSG: u32 = 0x0189;
const LB_SETCURSEL_MSG: u32 = 0x0186;
const LB_GETCURSEL_MSG: u32 = 0x0188;
const VK_F4: u64 = 0x73;
const VK_ESCAPE: u64 = 0x1B;
const VK_RETURN: u64 = 0x0D;
const VK_PRIOR: u64 = 0x21;
const VK_NEXT: u64 = 0x22;
const VK_UP: u64 = 0x26;
const VK_DOWN: u64 = 0x28;
const EM_SETSEL_MSG: u32 = 0x00B1;
const EM_GETSEL_MSG: u32 = 0x00B0;
const EM_SETLIMITTEXT_MSG: u32 = 0x00C5;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_POPUP: u32 = 0x8000_0000;
const WS_BORDER: u32 = 0x0080_0000;

/// The height of the box (the edit control or the choice shown), and the
/// border around it.
pub(super) const BOX_HEIGHT: i32 = 20;
const BORDER: i32 = 2;

/// What a combo box remembers.
#[derive(Debug, Clone, Default)]
pub(super) struct Combo {
    /// The list window (a child for `CBS_SIMPLE`, else a pop-up).
    pub list: u64,
    /// The edit control, for the styles that have one.
    pub edit: u64,
    /// The height `CreateWindow` was given: the box and the list it drops.
    pub total_height: i32,
    pub dropped: bool,
    /// The selection when the list dropped, to go back to on Escape.
    pub before: Option<usize>,
    /// Setting the edit control's text from the list is not the user's typing.
    pub quiet: bool,
    pub extended_ui: bool,
}

/// Whether a key that reaches a combo box's edit control is one the combo
/// box takes (moving in the list, dropping it, ending it).
pub(super) fn forwards(vk: u64) -> bool {
    matches!(
        vk,
        VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_F4 | VK_ESCAPE | VK_RETURN
    )
}

/// The combo messages that carry a string the caller of the other
/// encoding needs converted.
pub(super) fn takes_string(message: u32) -> bool {
    matches!(
        message,
        CB_ADDSTRING | CB_INSERTSTRING | CB_FINDSTRING | CB_FINDSTRINGEXACT | CB_SELECTSTRING
    )
}

/// Where a combo box's parts are, for a client area of `width` by
/// `height`. Pure, so it is unit-tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Layout {
    /// The whole box: text and button, with its border.
    pub frame: Rect,
    /// Where the edit control (or the choice) goes.
    pub text: Rect,
    /// The drop-down button, if the style has one.
    pub button: Option<Rect>,
    /// A `CBS_SIMPLE` list's area under the box.
    pub list: Option<Rect>,
}

pub(super) fn layout(kind: u32, width: i32, height: i32) -> Layout {
    let frame = Rect::new(0, 0, width, BOX_HEIGHT.min(height.max(BOX_HEIGHT)));
    let button = (kind != CBS_SIMPLE).then(|| {
        Rect::new(
            width - BORDER - THICKNESS,
            BORDER,
            width - BORDER,
            frame.bottom - BORDER,
        )
    });
    let text_right = button.map_or(width - BORDER, |b| b.left);
    Layout {
        frame,
        text: Rect::new(BORDER, BORDER, text_right, frame.bottom - BORDER),
        button,
        list: (kind == CBS_SIMPLE).then(|| Rect::new(0, BOX_HEIGHT, width, height.max(BOX_HEIGHT))),
    }
}

/// How tall a dropped-down list is: as tall as its items (and its border)
/// but no taller than `room` pixels, and at least a sliver.
pub(super) fn drop_height(items: usize, item_height: i32, room: i32) -> i32 {
    let wanted = items as i32 * item_height + 2;
    wanted.min(room.max(2)).max(2)
}

// ---- building it ------------------------------------------------------------------------------

/// Makes one of the combo box's own parts.
fn make_part<H: Host>(
    state: &ProcessState<'_, H>,
    parent: u64,
    class: &str,
    style: u32,
    ex_style: u32,
    rect: Rect,
    id: u64,
    wide: bool,
) -> Result<u64, CreateError> {
    let class_text = Scratch::text(state, class, wide).map_err(CreateError::Code)?;
    let name = Scratch::text(state, "", wide).map_err(CreateError::Code)?;
    // For a window that is not a child, `hMenu` is a menu, and a pop-up has
    // no identifier (one would make room for a menu bar): it is known by its
    // handle.
    let popup = style & WS_CHILD == 0;
    create_window_with(
        state,
        NewWindow {
            ex_style,
            class: ClassName::Name(class.to_string()),
            class_ptr: class_text.addr(),
            name: Some(String::new()),
            name_ptr: name.addr(),
            style,
            rect: Placement {
                x: rect.left,
                y: rect.top,
                width: rect.width(),
                height: rect.height(),
            },
            parent,
            menu: if popup { 0 } else { id },
            instance: 0,
            param: 0,
            wide,
            unicode: None,
        },
    )
}

fn client_size<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> (i32, i32) {
    let ws = state.windows.lock().expect("windows mutex");
    ws.client_rect(hwnd)
        .map_or((0, 0), |r| (r.width(), r.height()))
}

/// Gives a new combo box its edit control and list, and shrinks it to the
/// height of its box if it drops down. `Err` fails the window's creation.
fn create_parts<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> Result<(), CreateError> {
    let Some(i) = info(state, hwnd) else {
        return Ok(());
    };
    let kind = i.style & CBS_KIND;
    if kind == 0 {
        return Err(CreateError::Refused); // a combo box has to say which kind
    }
    let (width, height) = client_size(state, hwnd);
    let parts = layout(kind, width, height);
    with(state, hwnd, |c| c.combo.total_height = height);
    let sort = if i.style & CBS_SORT != 0 { LBS_SORT } else { 0 };
    let list_style = WS_BORDER | WS_VSCROLL | LBS_NOTIFY | sort;

    if kind != CBS_DROPDOWNLIST {
        let case = (i.style & CBS_UPPERCASE != 0) as u32 * 0x8
            + (i.style & CBS_LOWERCASE != 0) as u32 * 0x10;
        let edit = make_part(
            state,
            hwnd,
            "EDIT",
            WS_CHILD | WS_VISIBLE | 0x80 | case, // ES_AUTOHSCROLL
            0,
            parts.text,
            EDIT_ID,
            i.unicode,
        )?;
        with(state, hwnd, |c| c.combo.edit = edit);
    }
    let list = match parts.list {
        // The list of a simple combo box is a child, always showing.
        Some(area) => make_part(
            state,
            hwnd,
            "LISTBOX",
            WS_CHILD | WS_VISIBLE | list_style,
            0,
            area,
            LIST_ID,
            i.unicode,
        )?,
        // The others' is a pop-up the combo box owns, hidden until dropped.
        None => make_part(
            state,
            hwnd,
            "LISTBOX",
            WS_POPUP | list_style,
            WS_EX_TOOLWINDOW,
            Rect::new(0, 0, width, 20),
            LIST_ID,
            i.unicode,
        )?,
    };
    with(state, hwnd, |c| c.combo.list = list);
    if kind != CBS_SIMPLE {
        shrink_to_box(state, hwnd);
    }
    Ok(())
}

/// A drop-down combo box is only as tall as its box.
fn shrink_to_box<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) {
    let rect = {
        let ws = state.windows.lock().expect("windows mutex");
        let (Some(w), Some(client)) = (ws.window(hwnd), ws.client_rect(hwnd)) else {
            return;
        };
        if client.height() == BOX_HEIGHT {
            return;
        }
        Rect::new(
            w.rect.left,
            w.rect.top,
            w.rect.right,
            w.rect.bottom - (client.height() - BOX_HEIGHT),
        )
    };
    let _ = place::place(state, hwnd, rect, false);
}

/// Puts the edit control and list where the combo box's size says.
fn relayout<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    let Some(i) = info(state, hwnd) else {
        return Ok(());
    };
    let kind = i.style & CBS_KIND;
    let (width, height) = client_size(state, hwnd);
    let parts = layout(kind, width, height);
    let (edit, list) = with(state, hwnd, |c| (c.combo.edit, c.combo.list));
    if edit != 0 {
        place::place(state, edit, parts.text, false).map_err(GuestExit)?;
    }
    if let (Some(area), true) = (parts.list, list != 0) {
        place::place(state, list, area, false).map_err(GuestExit)?;
    }
    paint::invalidate(state, hwnd);
    Ok(())
}

// ---- the list and the choice -------------------------------------------------------------------

fn list_of<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> u64 {
    with(state, hwnd, |c| c.combo.list)
}

fn to_list<H: Host>(
    state: &ProcessState<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    let unicode = info(state, hwnd).is_some_and(|i| i.unicode);
    let list = list_of(state, hwnd);
    if list == 0 {
        return Ok(CB_ERR);
    }
    send_message(state, list, message, wparam, lparam, unicode).map_err(|e| match e {
        super::window::SendError::Exit(x) => x,
        _ => GuestExit(0),
    })
}

/// The chosen item's index, if any.
fn chosen<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> Result<Option<usize>, GuestExit> {
    let at = to_list(state, hwnd, LB_GETCURSEL_MSG, 0, 0)?;
    Ok((at != CB_ERR).then_some(at as usize))
}

/// The text of item `index`.
fn item_text<H: Host>(state: &ProcessState<'_, H>, hwnd: u64, index: usize) -> String {
    with(state, list_of(state, hwnd), |c| {
        c.list
            .items
            .get(index)
            .map(|i| i.text.clone())
            .unwrap_or_default()
    })
}

/// Shows the choice: in the edit control if there is one (the change is
/// not the user's typing, so nobody is told), or by redrawing the box.
fn show_choice<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    let (edit, unicode) = (
        with(state, hwnd, |c| c.combo.edit),
        info(state, hwnd).is_some_and(|i| i.unicode),
    );
    if edit != 0 {
        let text = chosen(state, hwnd)?.map(|at| item_text(state, hwnd, at));
        if let Some(text) = text {
            let scratch = Scratch::text(state, &text, unicode).map_err(|_| GuestExit(0))?;
            with(state, hwnd, |c| c.combo.quiet = true);
            let sent = send_message(state, edit, WM_SETTEXT, 0, scratch.addr(), unicode);
            with(state, hwnd, |c| c.combo.quiet = false);
            if let Err(super::window::SendError::Exit(x)) = sent {
                return Err(x);
            }
            send_here(state, edit, EM_SETSEL_MSG, 0, u64::MAX).map_err(GuestExit)?;
        }
    }
    paint::invalidate(state, hwnd);
    Ok(())
}

fn cbn<H: Host>(state: &ProcessState<'_, H>, hwnd: u64, code: u64) -> Result<(), GuestExit> {
    notify(state, hwnd, code)
}

// ---- dropping down ------------------------------------------------------------------------------

fn drop_down<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    let (list, dropped, total) = with(state, hwnd, |c| {
        (c.combo.list, c.combo.dropped, c.combo.total_height)
    });
    if dropped || list == 0 {
        return Ok(());
    }
    let (rect, items, item_height) = {
        let ws = state.windows.lock().expect("windows mutex");
        let Some(rect) = ws.window_rect(hwnd) else {
            return Ok(());
        };
        drop(ws);
        let (items, height) = with(state, list, |c| (c.list.items.len(), c.list.item_height()));
        (rect, items, height)
    };
    let height = drop_height(items, item_height, total - BOX_HEIGHT);
    let below = Rect::new(rect.left, rect.bottom, rect.right, rect.bottom + height);
    place::place(state, list, below, false).map_err(GuestExit)?;
    let before = chosen(state, hwnd)?;
    with(state, hwnd, |c| {
        c.combo.dropped = true;
        c.combo.before = before;
    });
    show(state, list, true);
    input::set_capture(state, list).map_err(GuestExit)?;
    paint::invalidate(state, hwnd);
    cbn(state, hwnd, CBN_DROPDOWN)
}

fn close_up<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    let (list, dropped) = with(state, hwnd, |c| {
        (c.combo.list, std::mem::take(&mut c.combo.dropped))
    });
    if !dropped {
        return Ok(());
    }
    if state.windows.lock().expect("windows mutex").input.capture == list {
        input::set_capture(state, 0).map_err(GuestExit)?;
    }
    show(state, list, false);
    paint::invalidate(state, hwnd);
    Ok(())
}

/// The user chose: what is highlighted becomes the choice.
fn commit<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    if !with(state, hwnd, |c| c.combo.dropped) {
        return Ok(());
    }
    let before = with(state, hwnd, |c| c.combo.before);
    show_choice(state, hwnd)?;
    cbn(state, hwnd, CBN_SELENDOK)?;
    close_up(state, hwnd)?;
    cbn(state, hwnd, CBN_CLOSEUP)?;
    if chosen(state, hwnd)? != before {
        cbn(state, hwnd, CBN_SELCHANGE)?;
    }
    Ok(())
}

/// The user backed out: the choice is what it was.
fn cancel<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    if !with(state, hwnd, |c| c.combo.dropped) {
        return Ok(());
    }
    let before = with(state, hwnd, |c| c.combo.before);
    let at = before.map_or(u64::MAX, |at| at as u64);
    to_list(state, hwnd, LB_SETCURSEL_MSG, at, 0)?;
    show_choice(state, hwnd)?;
    cbn(state, hwnd, CBN_SELENDCANCEL)?;
    close_up(state, hwnd)?;
    cbn(state, hwnd, CBN_CLOSEUP)
}

// ---- the window procedure ---------------------------------------------------------------------------------

pub(super) fn combobox_proc<H: Host>(
    state: &ProcessState<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    let Some(i) = info(state, hwnd) else {
        return Ok(0);
    };
    let kind = i.style & CBS_KIND;
    let (edit, dropped) = with(state, hwnd, |c| (c.combo.edit, c.combo.dropped));
    let unicode = i.unicode;
    match message {
        // `WS_VSCROLL` on a combo box is for its drop-down list, which always
        // has one when it needs it; the combo box itself has no scroll bars.
        WM_NCCREATE => {
            if let Some(w) = state
                .windows
                .lock()
                .expect("windows mutex")
                .window_mut(hwnd)
            {
                w.style &= !(WS_VSCROLL | WS_HSCROLL);
            }
            other(state, hwnd, message, wparam, lparam)
        }
        WM_CREATE => match create_parts(state, hwnd) {
            Ok(()) => Ok(0),
            Err(CreateError::Exit(code)) => Err(GuestExit(code)),
            Err(_) => Ok(u64::MAX), // -1: no window
        },
        WM_SIZE => {
            // A drop-down combo box resized to a height that includes its
            // list: remember that, and keep to the height of the box.
            if kind != CBS_SIMPLE {
                let (_, height) = client_size(state, hwnd);
                if height != BOX_HEIGHT {
                    with(state, hwnd, |c| c.combo.total_height = height);
                    shrink_to_box(state, hwnd);
                }
            }
            relayout(state, hwnd)?;
            Ok(0)
        }
        WM_PAINT => {
            let control = with(state, hwnd, |c| c.clone());
            let selected = control.combo.list;
            let choice = if kind == CBS_DROPDOWNLIST {
                with(state, selected, |c| {
                    c.list
                        .sel
                        .and_then(|at| c.list.items.get(at).map(|i| i.text.clone()))
                })
            } else {
                None
            };
            let (width, height) = client_size(state, hwnd);
            let disabled = !enabled(state, hwnd);
            paint::paint_native(state, hwnd, |c| {
                paint_box(
                    c,
                    kind,
                    (width, height),
                    choice.as_deref(),
                    &control,
                    disabled,
                );
            });
            Ok(0)
        }
        WM_GETDLGCODE => Ok(if dropped {
            DLGC_WANTALLKEYS
        } else if kind == CBS_DROPDOWNLIST {
            DLGC_WANTARROWS | DLGC_WANTCHARS
        } else {
            0
        }),
        WM_SETFOCUS => {
            with(state, hwnd, |c| c.focused = true);
            if edit != 0 {
                input::set_focus(state, edit).map_err(GuestExit)?;
            } else {
                paint::invalidate(state, hwnd);
                cbn(state, hwnd, CBN_SETFOCUS)?;
            }
            Ok(0)
        }
        WM_KILLFOCUS => {
            with(state, hwnd, |c| c.focused = false);
            if dropped {
                cancel(state, hwnd)?;
            }
            paint::invalidate(state, hwnd);
            if edit == 0 {
                cbn(state, hwnd, CBN_KILLFOCUS)?;
            }
            Ok(0)
        }
        input::WM_LBUTTONDOWN => {
            if !enabled(state, hwnd) || kind == CBS_SIMPLE {
                return Ok(0);
            }
            let x = i32::from(lparam as u16 as i16);
            let (width, _) = client_size(state, hwnd);
            let on_button = x >= width - BORDER - THICKNESS;
            // The box of a list combo box is all button; an editable one's
            // text belongs to its edit control.
            if kind == CBS_DROPDOWNLIST || on_button {
                if kind == CBS_DROPDOWNLIST && !with(state, hwnd, |c| c.focused) {
                    input::set_focus(state, hwnd).map_err(GuestExit)?;
                } else if edit != 0 {
                    input::set_focus(state, edit).map_err(GuestExit)?;
                }
                if dropped {
                    cancel(state, hwnd)?;
                } else {
                    drop_down(state, hwnd)?;
                }
            }
            Ok(0)
        }
        INTERNAL_COMMIT => {
            commit(state, hwnd)?;
            Ok(0)
        }
        INTERNAL_OUTSIDE => {
            cancel(state, hwnd)?;
            Ok(0)
        }
        input::WM_KEYDOWN => {
            match wparam {
                VK_F4 => {
                    if dropped {
                        cancel(state, hwnd)?;
                    } else {
                        drop_down(state, hwnd)?;
                    }
                }
                VK_RETURN if dropped => commit(state, hwnd)?,
                VK_ESCAPE if dropped => cancel(state, hwnd)?,
                VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                    // Moves through the list: the highlight if it is
                    // dropped, else the choice itself.
                    let list = list_of(state, hwnd);
                    send_here(state, list, message, wparam, lparam).map_err(GuestExit)?;
                }
                _ => {}
            }
            Ok(0)
        }
        input::WM_CHAR if kind == CBS_DROPDOWNLIST => {
            let list = list_of(state, hwnd);
            send_here(state, list, message, wparam, lparam).map_err(GuestExit)?;
            Ok(0)
        }
        // What the parts say.
        WM_COMMAND => {
            let code = (wparam >> 16) & 0xFFFF;
            let (edit, list) = with(state, hwnd, |c| (c.combo.edit, c.combo.list));
            let quiet = with(state, hwnd, |c| c.combo.quiet);
            // Who said it: the edit control, or the list.
            if lparam != 0 && lparam == edit {
                match code {
                    0x0300 if !quiet => cbn(state, hwnd, CBN_EDITCHANGE)?,
                    0x0400 if !quiet => cbn(state, hwnd, CBN_EDITUPDATE)?,
                    0x0100 => cbn(state, hwnd, CBN_SETFOCUS)?,
                    0x0200 => cbn(state, hwnd, CBN_KILLFOCUS)?,
                    _ => {}
                }
            } else if lparam != 0 && lparam == list {
                match code {
                    // A highlight moved, or a choice was made in a list
                    // that is always showing.
                    LBN_SELCHANGE => {
                        show_choice(state, hwnd)?;
                        if !dropped {
                            cbn(state, hwnd, CBN_SELCHANGE)?;
                        }
                    }
                    WM_LBUTTONDBLCLK_CODE => cbn(state, hwnd, CBN_DBLCLK)?,
                    _ => {}
                }
            }
            Ok(0)
        }
        // The text is the edit control's, or for a list combo box the choice.
        WM_GETTEXT | WM_GETTEXTLENGTH | WM_SETTEXT if edit != 0 => {
            send_message(state, edit, message, wparam, lparam, unicode).map_err(|e| match e {
                super::window::SendError::Exit(x) => x,
                _ => GuestExit(0),
            })
        }
        WM_GETTEXT | WM_GETTEXTLENGTH if kind == CBS_DROPDOWNLIST => {
            let text = chosen(state, hwnd)?
                .map(|at| item_text(state, hwnd, at))
                .unwrap_or_default();
            Ok(if message == WM_GETTEXTLENGTH {
                text.chars().count() as u64
            } else {
                write_truncated(state, unicode, &text, lparam, wparam).unwrap_or(0)
            })
        }
        CB_ADDSTRING => to_list(state, hwnd, 0x0180, wparam, lparam),
        CB_INSERTSTRING => to_list(state, hwnd, 0x0181, wparam, lparam),
        CB_DELETESTRING => to_list(state, hwnd, 0x0182, wparam, lparam),
        CB_RESETCONTENT => {
            to_list(state, hwnd, 0x0184, 0, 0)?;
            if edit != 0 {
                with(state, hwnd, |c| c.combo.quiet = true);
                let empty = Scratch::text(state, "", unicode).map_err(|_| GuestExit(0))?;
                let _ = send_message(state, edit, WM_SETTEXT, 0, empty.addr(), unicode);
                with(state, hwnd, |c| c.combo.quiet = false);
            }
            paint::invalidate(state, hwnd);
            Ok(0)
        }
        CB_GETCOUNT => to_list(state, hwnd, 0x018B, 0, 0),
        CB_GETCURSEL => to_list(state, hwnd, LB_GETCURSEL_MSG, 0, 0),
        CB_GETLBTEXT => to_list(state, hwnd, LB_GETTEXT_MSG, wparam, lparam),
        CB_GETLBTEXTLEN => to_list(state, hwnd, 0x018A, wparam, 0),
        CB_FINDSTRING => to_list(state, hwnd, 0x018F, wparam, lparam),
        CB_FINDSTRINGEXACT => to_list(state, hwnd, 0x01A2, wparam, lparam),
        CB_SELECTSTRING => {
            let found = to_list(state, hwnd, 0x018C, wparam, lparam)?;
            if found != CB_ERR {
                show_choice(state, hwnd)?;
            }
            Ok(found)
        }
        CB_SETCURSEL => {
            let result = to_list(state, hwnd, LB_SETCURSEL_MSG, wparam, 0)?;
            // Clearing (-1) answers CB_ERR but is not a failure.
            if result != CB_ERR || wparam as u32 as i32 == -1 {
                show_choice(state, hwnd)?;
                if wparam as u32 as i32 == -1 && edit != 0 {
                    with(state, hwnd, |c| c.combo.quiet = true);
                    let empty = Scratch::text(state, "", unicode).map_err(|_| GuestExit(0))?;
                    let _ = send_message(state, edit, WM_SETTEXT, 0, empty.addr(), unicode);
                    with(state, hwnd, |c| c.combo.quiet = false);
                }
            }
            Ok(result)
        }
        CB_GETITEMDATA => to_list(state, hwnd, 0x0199, wparam, 0),
        CB_SETITEMDATA => to_list(state, hwnd, 0x019A, wparam, lparam),
        CB_GETTOPINDEX => to_list(state, hwnd, 0x018E, 0, 0),
        CB_SETTOPINDEX => to_list(state, hwnd, 0x0197, wparam, 0),
        CB_INITSTORAGE => to_list(state, hwnd, 0x01A8, wparam, lparam),
        CB_SETITEMHEIGHT => {
            if wparam as u32 as i32 == -1 {
                Ok(0) // the box's own height is fixed
            } else {
                to_list(state, hwnd, 0x01A0, wparam, lparam)
            }
        }
        CB_GETITEMHEIGHT => {
            if wparam as u32 as i32 == -1 {
                Ok((BOX_HEIGHT - 2 * BORDER) as u64)
            } else {
                to_list(state, hwnd, 0x01A1, wparam, 0)
            }
        }
        CB_SHOWDROPDOWN => {
            if kind != CBS_SIMPLE {
                if wparam != 0 {
                    drop_down(state, hwnd)?;
                } else {
                    cancel(state, hwnd)?;
                }
            }
            Ok(1)
        }
        CB_GETDROPPEDSTATE => Ok(u64::from(dropped)),
        CB_GETDROPPEDCONTROLRECT => {
            let rect = state
                .windows
                .lock()
                .expect("windows mutex")
                .window_rect(hwnd);
            let total = with(state, hwnd, |c| c.combo.total_height);
            let Some(r) = rect else {
                return Ok(CB_ERR);
            };
            let bytes: Vec<u8> = [r.left, r.top, r.right, r.top + total.max(r.height())]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect();
            Ok(if state.host.write(lparam as usize, &bytes).is_ok() {
                1
            } else {
                CB_ERR
            })
        }
        CB_SETEXTENDEDUI => {
            with(state, hwnd, |c| c.combo.extended_ui = wparam != 0);
            Ok(0)
        }
        CB_GETEXTENDEDUI => Ok(u64::from(with(state, hwnd, |c| c.combo.extended_ui))),
        CB_LIMITTEXT if edit != 0 => {
            send_here(state, edit, EM_SETLIMITTEXT_MSG, wparam, 0).map_err(GuestExit)
        }
        CB_GETEDITSEL if edit != 0 => {
            send_here(state, edit, EM_GETSEL_MSG, wparam, lparam).map_err(GuestExit)
        }
        CB_SETEDITSEL if edit != 0 => {
            // MAKELPARAM(start, end), with 0xFFFF for "to the end".
            let (start, end) = (lparam & 0xFFFF, (lparam >> 16) & 0xFFFF);
            let end = if end == 0xFFFF { u64::MAX } else { end };
            let start = if start == 0xFFFF { u64::MAX } else { start };
            send_here(state, edit, EM_SETSEL_MSG, start, end).map_err(GuestExit)
        }
        CB_LIMITTEXT | CB_GETEDITSEL | CB_SETEDITSEL => Ok(CB_ERR), // a list combo box has no edit control
        input::WM_MOUSEWHEEL if dropped => {
            let list = list_of(state, hwnd);
            send_here(state, list, message, wparam, lparam).map_err(GuestExit)
        }
        _ => other(state, hwnd, message, wparam, lparam),
    }
}

/// Draws the combo box's own part: its border, and for the list styles the
/// choice, and the button.
fn paint_box<H: Host>(
    c: &paint::Canvas<'_, '_, H>,
    kind: u32,
    (width, height): (i32, i32),
    choice: Option<&str>,
    control: &ControlState,
    disabled: bool,
) {
    let parts = layout(kind, width, height);
    let frame = parts.frame;
    c.fill(
        &frame,
        color(if disabled {
            COLOR_BTNFACE
        } else {
            COLOR_WINDOW
        }),
    );
    bevel(c, &frame, color(COLOR_BTNSHADOW), color(COLOR_BTNHIGHLIGHT));
    let inner = Rect::new(
        frame.left + 1,
        frame.top + 1,
        frame.right - 1,
        frame.bottom - 1,
    );
    bevel(c, &inner, color(COLOR_3DDKSHADOW), color(COLOR_WINDOW));
    if kind == CBS_DROPDOWNLIST {
        let text = parts.text;
        let focused = control.focused;
        if focused {
            c.fill(&text, color(COLOR_HIGHLIGHT));
        }
        if let Some(choice) = choice {
            let (fg, bg) = if focused {
                (color(COLOR_HIGHLIGHTTEXT), None)
            } else {
                (
                    color(if disabled {
                        COLOR_GRAYTEXT
                    } else {
                        COLOR_WINDOWTEXT
                    }),
                    None,
                )
            };
            c.text(
                text.left + 1,
                text.top + (text.height() - GLYPH_HEIGHT) / 2,
                choice,
                fg,
                bg,
            );
        }
    }
    if let Some(button) = parts.button {
        c.fill(&button, color(COLOR_BTNFACE));
        if control.combo.dropped {
            c.frame(&button, color(COLOR_BTNSHADOW));
        } else {
            bevel(
                c,
                &button,
                color(COLOR_BTNHIGHLIGHT),
                color(COLOR_3DDKSHADOW),
            );
            let inner = Rect::new(
                button.left + 1,
                button.top + 1,
                button.right - 1,
                button.bottom - 1,
            );
            bevel(c, &inner, color(COLOR_BTNHIGHLIGHT), color(COLOR_BTNSHADOW));
        }
        // A small triangle pointing down.
        let ink = color(if disabled {
            COLOR_GRAYTEXT
        } else {
            COLOR_BTNTEXT
        });
        let (cx, cy) = (
            (button.left + button.right) / 2,
            (button.top + button.bottom) / 2,
        );
        for row in 0..3 {
            c.fill(
                &Rect::new(cx - (2 - row), cy - 1 + row, cx + (2 - row) + 1, cy + row),
                ink,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_down_box_is_a_box_with_a_button() {
        let l = layout(CBS_DROPDOWN, 100, 20);
        assert_eq!(l.frame, Rect::new(0, 0, 100, 20));
        assert_eq!(l.button, Some(Rect::new(82, 2, 98, 18)));
        assert_eq!(
            l.text,
            Rect::new(2, 2, 82, 18),
            "the text stops at the button"
        );
        assert_eq!(l.list, None, "the list is a pop-up");
    }

    #[test]
    fn a_simple_box_has_its_list_under_the_edit_control() {
        let l = layout(CBS_SIMPLE, 100, 80);
        assert_eq!(l.button, None);
        assert_eq!(l.text, Rect::new(2, 2, 98, 18));
        assert_eq!(l.list, Some(Rect::new(0, 20, 100, 80)));
    }

    #[test]
    fn a_dropped_list_is_as_tall_as_its_items_but_no_taller_than_the_room() {
        assert_eq!(drop_height(3, 12, 100), 3 * 12 + 2);
        assert_eq!(drop_height(50, 12, 100), 100, "no more than the room");
        assert_eq!(drop_height(0, 12, 100), 2, "an empty list is a sliver");
        assert_eq!(drop_height(5, 12, 0), 2, "and there is always that much");
    }

    #[test]
    fn the_keys_a_combo_box_takes_from_its_edit_control() {
        assert!(forwards(VK_DOWN) && forwards(VK_F4) && forwards(VK_RETURN) && forwards(VK_ESCAPE));
        assert!(!forwards(u64::from(b'A')) && !forwards(0x25));
        assert!(takes_string(CB_ADDSTRING) && !takes_string(CB_GETCOUNT));
    }
}
