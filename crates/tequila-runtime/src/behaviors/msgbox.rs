//! `MessageBox` (TQ50): a modal dialog with a picture, some text and a row
//! of buttons, made the way a program would make one, from a dialog template
//! built on the fly and run by the dialog code (`dialog.rs`), so it is an
//! ordinary dialog of standard controls: a `STATIC` icon, a `STATIC` text
//! and `BUTTON`s. Its dialog procedure is Tequila's own (`DLGPROC`), a
//! sentinel address `dialog::proc` recognizes, which ends the dialog with
//! the id of the button pressed.
//!
//! Sizes are Tequila's: a button is 76 by 24 pixels, the text wraps at 44
//! columns of its 8-pixel font, and the box is as wide as its text or its
//! buttons need. The pictures are Tequila's own shapes for the four
//! standard icons.

use std::sync::Arc;

use tequila_gdi::Rect;
use tequila_host::Host;

use super::controls::{wrap, NATIVE_PROCS};
use super::dialog::{end, run_template_modal, Item, NameOrId, Origin, Template};
use super::input;
use super::state::ProcessState;
use super::window::{fail, read_text, CreateError, GuestExit};
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const MESSAGE_BOX: &str = "MESSAGE.BOX";

const DLLS: &[&str] = &["user32.dll"];

/// The message box's dialog procedure: an address no guest can have mapped.
pub(super) const DLGPROC: u64 = NATIVE_PROCS | 0x39;

const MB_TYPE_MASK: u32 = 0x0000_000F;
const MB_ICON_MASK: u32 = 0x0000_00F0;
const MB_DEFMASK: u32 = 0x0000_0F00;
const MB_TASKMODAL: u32 = 0x0000_2000;

const WM_INITDIALOG: u32 = 0x0110;
const WM_COMMAND: u32 = 0x0111;

/// The identifiers of a message box's icon and text.
const ICON_ID: u32 = 20;
const IDOK: u32 = 1;
const IDCANCEL: u32 = 2;
const IDABORT: u32 = 3;
const IDRETRY: u32 = 4;
const IDIGNORE: u32 = 5;
const IDYES: u32 = 6;
const IDNO: u32 = 7;
const IDTRYAGAIN: u32 = 10;
const IDCONTINUE: u32 = 11;

const WS_CHILD: u32 = 0x4000_0000;
const WS_POPUP: u32 = 0x8000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_GROUP: u32 = 0x0002_0000;
const DS_MODALFRAME: u32 = 0x0080;
const DS_CENTER: u32 = 0x0800;
const BS_DEFPUSHBUTTON: u32 = 1;
const SS_ICON: u32 = 3;
const SS_NOPREFIX: u32 = 0x80;

const BUTTON_ATOM: u16 = 0x80;
const STATIC_ATOM: u16 = 0x82;

const MARGIN: i32 = 12;
const ICON: i32 = 32;
const GAP: i32 = 12;
const BUTTON_W: i32 = 76;
const BUTTON_H: i32 = 24;
const BUTTON_GAP: i32 = 8;
const MAX_COLUMNS: usize = 44;
const LINE_HEIGHT: i32 = 8;

/// The enabled top-level windows of this thread: what a task-modal message
/// box disables.
fn task_windows<H: Host>(state: &ProcessState<'_, H>) -> Vec<u64> {
    let me = crate::guest_thread::current_id();
    let ws = state.windows.lock().expect("windows mutex");
    ws.top_levels()
        .into_iter()
        .filter(|&h| ws.window(h).is_some_and(|w| w.thread == me) && ws.is_enabled(h))
        .collect()
}

/// The buttons a `MB_*` type asks for, as (id, caption), left to right.
pub(super) fn buttons(kind: u32) -> Vec<(u32, &'static str)> {
    match kind & MB_TYPE_MASK {
        1 => vec![(IDOK, "OK"), (IDCANCEL, "Cancel")],
        2 => vec![
            (IDABORT, "&Abort"),
            (IDRETRY, "&Retry"),
            (IDIGNORE, "&Ignore"),
        ],
        3 => vec![(IDYES, "&Yes"), (IDNO, "&No"), (IDCANCEL, "Cancel")],
        4 => vec![(IDYES, "&Yes"), (IDNO, "&No")],
        5 => vec![(IDRETRY, "&Retry"), (IDCANCEL, "Cancel")],
        6 => vec![
            (IDCANCEL, "Cancel"),
            (IDTRYAGAIN, "&Try Again"),
            (IDCONTINUE, "&Continue"),
        ],
        _ => vec![(IDOK, "OK")],
    }
}

/// The system icon id (`IDI_*`) a `MB_ICON*` value asks for, if any.
fn icon_of(kind: u32) -> Option<u16> {
    match kind & MB_ICON_MASK {
        0x10 => Some(32513), // MB_ICONERROR
        0x20 => Some(32514), // MB_ICONQUESTION
        0x30 => Some(32515), // MB_ICONWARNING
        0x40 => Some(32516), // MB_ICONINFORMATION
        _ => None,
    }
}

/// Where everything goes, in pixels of the client area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Layout {
    pub width: i32,
    pub height: i32,
    pub icon: Option<Rect>,
    pub text: Rect,
    pub buttons: Vec<Rect>,
    pub lines: usize,
}

/// Lays a message box out for `text`, an icon or none, and `n` buttons.
/// Every measurement is even, so it is a whole number of dialog units.
pub(super) fn layout(text: &str, icon: bool, n: usize) -> Layout {
    let longest = text
        .split('\n')
        .map(|l| l.trim_end_matches('\r').chars().count())
        .max()
        .unwrap_or(0);
    let columns = longest.clamp(1, MAX_COLUMNS);
    let lines = wrap(text, columns);
    let text_w = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as i32 * 8;
    let text_h = lines.len() as i32 * LINE_HEIGHT;
    let n = n.max(1) as i32;
    let buttons_w = n * BUTTON_W + (n - 1) * BUTTON_GAP;
    let picture_w = if icon { ICON + GAP } else { 0 };
    let even = |v: i32| (v + 1) & !1;
    let width = even((MARGIN + picture_w + text_w + MARGIN).max(buttons_w + 2 * MARGIN));
    let area = if icon { ICON.max(text_h) } else { text_h };
    let text_y = MARGIN + (area - text_h) / 2;
    let button_y = even(MARGIN + area + 2 * MARGIN);
    let first = even((width - buttons_w) / 2);
    Layout {
        width,
        height: button_y + BUTTON_H + MARGIN,
        icon: icon.then(|| Rect::sized(ICON, ICON).offset(MARGIN, MARGIN)),
        text: Rect::sized(even(text_w), even(text_h))
            .offset(even(MARGIN + picture_w), even(text_y)),
        buttons: (0..n)
            .map(|i| {
                Rect::sized(BUTTON_W, BUTTON_H)
                    .offset(first + i * (BUTTON_W + BUTTON_GAP), button_y)
            })
            .collect(),
        lines: lines.len(),
    }
}

/// The dialog template for a message box.
pub(super) fn template(text: &str, caption: &str, kind: u32) -> Template {
    let choices = buttons(kind);
    let icon = icon_of(kind);
    let plan = layout(text, icon.is_some(), choices.len());
    let default = (((kind & MB_DEFMASK) >> 8) as usize).min(choices.len() - 1);
    // A dialog unit is two pixels in both directions.
    let du = |px: i32| px / 2;
    let item = |style: u32, r: &Rect, id: u32, class: u16, title: NameOrId| Item {
        style,
        ex_style: 0,
        x: du(r.left),
        y: du(r.top),
        cx: du(r.width()),
        cy: du(r.height()),
        id,
        class: NameOrId::Id(class),
        title,
        data: Vec::new(),
    };
    let mut items = Vec::new();
    if let (Some(rect), Some(id)) = (&plan.icon, icon) {
        items.push(item(
            WS_CHILD | WS_VISIBLE | SS_ICON,
            rect,
            ICON_ID,
            STATIC_ATOM,
            NameOrId::Id(id),
        ));
    }
    items.push(item(
        WS_CHILD | WS_VISIBLE | SS_NOPREFIX,
        &plan.text,
        0xFFFF,
        STATIC_ATOM,
        NameOrId::Name(text.to_string()),
    ));
    for (i, ((id, caption), rect)) in choices.iter().zip(&plan.buttons).enumerate() {
        let style = WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | if i == default { BS_DEFPUSHBUTTON } else { 0 }
            | if i == 0 { WS_GROUP } else { 0 };
        items.push(item(
            style,
            rect,
            *id,
            BUTTON_ATOM,
            NameOrId::Name((*caption).to_string()),
        ));
    }
    Template {
        style: WS_POPUP | WS_VISIBLE | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME | DS_CENTER,
        ex_style: 0,
        x: 0,
        y: 0,
        cx: du(plan.width),
        cy: du(plan.height),
        menu: NameOrId::None,
        class: NameOrId::None,
        title: caption.to_string(),
        items,
    }
}

/// What pressing a button (or the close box, or Escape, which say
/// `IDCANCEL`) ends the box with. A box with no Cancel button has no close
/// box to use, unless it has only OK, which the close box means too.
fn outcome(pressed: u32, choices: &[(u32, &str)]) -> Option<u32> {
    if pressed != IDCANCEL || choices.iter().any(|(id, _)| *id == IDCANCEL) {
        return Some(pressed);
    }
    (choices.len() == 1 && choices[0].0 == IDOK).then_some(IDOK)
}

/// The dialog procedure of a message box.
pub(super) fn dlgproc<H: Host>(
    state: &ProcessState<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    _lparam: u64,
) -> Result<u64, GuestExit> {
    match message {
        // The default button has the focus, so Enter presses it.
        WM_INITDIALOG => {
            let default = {
                let ws = state.windows.lock().expect("windows mutex");
                ws.children(hwnd).into_iter().find(|h| {
                    ws.window(*h).is_some_and(|w| {
                        w.class_atom == super::controls::BUTTON_ATOM
                            && super::controls::button_type(w.style) == BS_DEFPUSHBUTTON
                    })
                })
            };
            if let Some(default) = default {
                input::set_focus(state, default).map_err(GuestExit)?;
            }
            Ok(0)
        }
        WM_COMMAND => {
            let pressed = (wparam & 0xFFFF) as u32;
            let choices: Vec<(u32, &str)> = {
                let ws = state.windows.lock().expect("windows mutex");
                ws.children(hwnd)
                    .into_iter()
                    .filter(|h| {
                        ws.window(*h)
                            .is_some_and(|w| w.class_atom == super::controls::BUTTON_ATOM)
                    })
                    .filter_map(|h| ws.window(h).map(|w| (w.id as u32, "")))
                    .collect()
            };
            if let Some(id) = outcome(pressed, &choices) {
                end(state, hwnd, i64::from(id));
            }
            Ok(1)
        }
        _ => Ok(0),
    }
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // MSGBOXPARAMSW (x64): cbSize, owner, instance, text, caption, style,
    // icon, context help id, callback, and language id.
    let s = state.clone();
    registry.register(
        MESSAGE_BOX,
        Evidence::Documented,
        DLLS,
        "MessageBoxIndirectW",
        1,
        move |call| {
            let Some(params) = super::window::read_bytes(&s, call.u64(0), 80) else {
                return fail(&s, call, 0, 998);
            };
            let u32_at = |at: usize| u32::from_le_bytes(params[at..at + 4].try_into().unwrap());
            let u64_at = |at: usize| u64::from_le_bytes(params[at..at + 8].try_into().unwrap());
            let owner = u64_at(8);
            if owner != 0 && !s.windows.lock().expect("windows mutex").is_window(owner) {
                return fail(&s, call, 0, 1400);
            }
            let text = read_text(&s, true, u64_at(24)).unwrap_or_default();
            let caption = read_text(&s, true, u64_at(32)).unwrap_or_default();
            let kind = u32_at(40);
            let template = template(&text, &caption, kind);
            let origin = Origin {
                instance: u64_at(16),
                owner,
                param: 0,
                dlgproc: DLGPROC,
                wide: true,
                modal: true,
            };
            let mut disabled = Vec::new();
            if kind & MB_TASKMODAL != 0 && owner == 0 {
                disabled = task_windows(&s);
                for &h in &disabled {
                    if let Err(code) = input::set_enabled(&s, h, false) {
                        return call.request_exit(code);
                    }
                }
            }
            let result = run_template_modal(&s, &template, &origin);
            for h in disabled {
                if s.windows.lock().expect("windows mutex").is_window(h) {
                    let _ = input::set_enabled(&s, h, true);
                }
            }
            match result {
                Ok(id) => call.set_return_u64(id as u64),
                Err(CreateError::Code(code)) => fail(&s, call, 0, code),
                Err(CreateError::Refused) => call.set_return_u64(0),
                Err(CreateError::Exit(code)) => call.request_exit(code),
            }
        },
    );

    // int MessageBoxA/W(HWND, LPCSTR text, LPCSTR caption, UINT type)
    // int MessageBoxExA/W(HWND, text, caption, type, WORD language)
    for (function, wide, arity) in [
        ("MessageBoxA", false, 4),
        ("MessageBoxW", true, 4),
        ("MessageBoxExA", false, 5),
        ("MessageBoxExW", true, 5),
    ] {
        let s = state.clone();
        registry.register(
            MESSAGE_BOX,
            Evidence::Documented,
            DLLS,
            function,
            arity,
            move |call| {
                let (owner, text_ptr, caption_ptr, kind) =
                    (call.u64(0), call.u64(1), call.u64(2), call.u64(3) as u32);
                if owner != 0 && !s.windows.lock().expect("windows mutex").is_window(owner) {
                    return fail(&s, call, 0, 1400);
                }
                let text = if text_ptr == 0 {
                    String::new()
                } else {
                    read_text(&s, wide, text_ptr).unwrap_or_default()
                };
                // No caption is "Error" (documented).
                let caption = if caption_ptr == 0 {
                    "Error".to_string()
                } else {
                    read_text(&s, wide, caption_ptr).unwrap_or_default()
                };
                let template = template(&text, &caption, kind);
                let origin = Origin {
                    instance: 0,
                    owner,
                    param: 0,
                    dlgproc: DLGPROC,
                    wide,
                    modal: true,
                };
                // `MB_TASKMODAL` with no owner disables every top-level window of
                // this thread while the box is up (with an owner it is an
                // ordinary box: only the owner is disabled).
                let mut disabled = Vec::new();
                if kind & MB_TASKMODAL != 0 && owner == 0 {
                    disabled = task_windows(&s);
                    for &h in &disabled {
                        if let Err(code) = input::set_enabled(&s, h, false) {
                            return call.request_exit(code);
                        }
                    }
                }
                let result = run_template_modal(&s, &template, &origin);
                // Only what the box disabled is enabled again, and only if it is still there.
                for h in disabled {
                    if s.windows.lock().expect("windows mutex").is_window(h) {
                        let _ = input::set_enabled(&s, h, true);
                    }
                }
                match result {
                    Ok(id) => call.set_return_u64(id as u64),
                    Err(CreateError::Code(code)) => fail(&s, call, 0, code),
                    Err(CreateError::Refused) => call.set_return_u64(0),
                    Err(CreateError::Exit(code)) => call.request_exit(code),
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_type_has_its_buttons() {
        let ids = |kind| {
            buttons(kind)
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(0), [IDOK]);
        assert_eq!(ids(1), [IDOK, IDCANCEL]);
        assert_eq!(ids(2), [IDABORT, IDRETRY, IDIGNORE]);
        assert_eq!(ids(3), [IDYES, IDNO, IDCANCEL]);
        assert_eq!(ids(4), [IDYES, IDNO]);
        assert_eq!(ids(5), [IDRETRY, IDCANCEL]);
        assert_eq!(ids(6), [IDCANCEL, IDTRYAGAIN, IDCONTINUE]);
        assert_eq!(
            ids(0x40 | 4),
            [IDYES, IDNO],
            "the icon is not part of the type"
        );
        assert_eq!(icon_of(0x10), Some(32513));
        assert_eq!(icon_of(0), None);
    }

    #[test]
    fn a_short_message_is_as_wide_as_its_picture_and_text_need() {
        let l = layout("Saved.", true, 1);
        assert_eq!(
            l.width,
            12 + 32 + 12 + 6 * 8 + 12,
            "margins, icon, gap and six characters"
        );
        assert!(
            l.width > BUTTON_W + 2 * MARGIN,
            "wider than the one button needs"
        );
        assert_eq!(l.lines, 1);
        assert_eq!(l.icon, Some(Rect::new(12, 12, 44, 44)));
        // The text sits beside the icon, centered on it.
        assert_eq!(l.text.left, 56);
        assert_eq!(l.text.top, 12 + (32 - 8) / 2);
        assert_eq!(l.buttons.len(), 1);
        assert_eq!(l.buttons[0].width(), BUTTON_W);
        assert!(l.height > l.buttons[0].bottom, "room under the buttons");
        assert!(l.width % 2 == 0 && l.height % 2 == 0);
    }

    #[test]
    fn a_long_message_wraps_and_the_box_grows_to_fit() {
        let text =
            "This is a rather long sentence that cannot possibly fit on one line of the box.";
        let l = layout(text, false, 3);
        assert!(l.lines >= 2);
        assert!(l.text.width() <= MAX_COLUMNS as i32 * 8);
        assert_eq!(l.text.left, MARGIN);
        // Three buttons are wider than the margins and the text.
        assert!(l.buttons[2].right + MARGIN <= l.width);
        assert!(l.buttons[0].left >= MARGIN);
        assert_eq!(l.buttons[1].left - l.buttons[0].right, BUTTON_GAP);
    }

    #[test]
    fn a_template_has_an_icon_a_text_and_buttons_with_a_default() {
        let t = template("Sure?", "Confirm", 0x20 | 4 | 0x100);
        assert_eq!(t.title, "Confirm");
        assert_eq!(t.items.len(), 4, "icon, text, two buttons");
        assert_eq!(t.items[0].title, NameOrId::Id(32514));
        assert_eq!(t.items[1].title, NameOrId::Name("Sure?".into()));
        let yes = &t.items[2];
        let no = &t.items[3];
        assert_eq!((yes.id, no.id), (IDYES, IDNO));
        assert_eq!(yes.style & BS_DEFPUSHBUTTON, 0);
        assert_eq!(no.style & 0xF, BS_DEFPUSHBUTTON, "MB_DEFBUTTON2");
    }

    #[test]
    fn the_close_box_needs_a_cancel_or_only_an_ok() {
        assert_eq!(outcome(IDYES, &buttons(4)), Some(IDYES));
        assert_eq!(
            outcome(IDCANCEL, &buttons(4)),
            None,
            "yes/no cannot be closed"
        );
        assert_eq!(outcome(IDCANCEL, &buttons(3)), Some(IDCANCEL));
        assert_eq!(
            outcome(IDCANCEL, &buttons(0)),
            Some(IDOK),
            "OK-only means OK"
        );
        assert_eq!(outcome(IDCANCEL, &buttons(1)), Some(IDCANCEL));
    }
}
