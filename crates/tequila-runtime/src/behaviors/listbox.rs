//! The `LISTBOX` control (TQ48): a scrolling list of strings with one
//! selection, or several (`LBS_MULTIPLESEL`, `LBS_EXTENDEDSEL`).
//!
//! The list itself (`List`) is plain data with the operations the `LB_*`
//! messages need, so its rules (sorting, searching, keeping the selection
//! in view) are unit-tested without a window. The control around it draws,
//! takes the mouse and keyboard, and tells its parent with `WM_COMMAND`
//! (`LBN_SELCHANGE` and friends, for a list with `LBS_NOTIFY`, as Windows).
//!
//! A list with `WS_VSCROLL` has the scroll bar of its window (see
//! `winbars.rs`): shown while there is more than fits, kept in step with the
//! list after every message, and answering `WM_VSCROLL`. It is not owner-drawn: `LBS_OWNERDRAW*`
//! is treated as an ordinary list of strings.

use tequila_gdi::{Rect, GLYPH_HEIGHT};
use tequila_host::Host;

use super::controls::*;
use super::input;
use super::paint::{self, Canvas};
use super::scrollbar::{Bar, SB_VERT, WM_VSCROLL};
use super::state::ProcessState;
use super::window::{read_text, send_here, write_truncated, GuestExit};

pub(super) const LBS_NOTIFY: u32 = 0x0001;
pub(super) const LBS_SORT: u32 = 0x0002;
pub(super) const LBS_MULTIPLESEL: u32 = 0x0008;
pub(super) const LBS_EXTENDEDSEL: u32 = 0x0800;
pub(super) const WS_VSCROLL: u32 = 0x0020_0000;

const LB_ERR: u64 = u64::MAX;

const LB_ADDSTRING: u32 = 0x0180;
const LB_INSERTSTRING: u32 = 0x0181;
const LB_DELETESTRING: u32 = 0x0182;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_SETSEL: u32 = 0x0185;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETSEL: u32 = 0x0187;
const LB_GETCURSEL: u32 = 0x0188;
const LB_GETTEXT: u32 = 0x0189;
const LB_GETTEXTLEN: u32 = 0x018A;
const LB_GETCOUNT: u32 = 0x018B;
const LB_SELECTSTRING: u32 = 0x018C;
const LB_GETTOPINDEX: u32 = 0x018E;
const LB_FINDSTRING: u32 = 0x018F;
const LB_GETSELCOUNT: u32 = 0x0190;
const LB_GETSELITEMS: u32 = 0x0191;
const LB_SETTOPINDEX: u32 = 0x0197;
const LB_GETITEMRECT: u32 = 0x0198;
const LB_GETITEMDATA: u32 = 0x0199;
const LB_SETITEMDATA: u32 = 0x019A;
const LB_SETCARETINDEX: u32 = 0x019E;
const LB_GETCARETINDEX: u32 = 0x019F;
const LB_SETITEMHEIGHT: u32 = 0x01A0;
const LB_GETITEMHEIGHT: u32 = 0x01A1;
const LB_FINDSTRINGEXACT: u32 = 0x01A2;
const LB_INITSTORAGE: u32 = 0x01A8;
const LB_ITEMFROMPOINT: u32 = 0x01A9;

pub(super) const LBN_SELCHANGE: u64 = 1;
const LBN_DBLCLK: u64 = 2;
const LBN_SETFOCUS: u64 = 4;
const LBN_KILLFOCUS: u64 = 5;

const WM_LBUTTONDBLCLK: u32 = 0x0203;
const MK_CONTROL: u64 = 0x0008;

const VK_PRIOR: u64 = 0x21;
const VK_NEXT: u64 = 0x22;
const VK_UP: u64 = 0x26;
const VK_DOWN: u64 = 0x28;

/// The height of an item, unless `LB_SETITEMHEIGHT` says otherwise.
pub(super) const ITEM_HEIGHT: i32 = 12;
/// Where an item's text starts.
const TEXT_MARGIN: i32 = 2;
/// How many lines a wheel notch scrolls.
const WHEEL_LINES: i32 = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Item {
    pub text: String,
    pub data: u64,
    /// Selected, for a list that allows more than one.
    pub selected: bool,
}

/// A list box's items and where it is looking at them.
#[derive(Debug, Clone, Default)]
pub(super) struct List {
    pub items: Vec<Item>,
    /// The selected item of a single-selection list.
    pub sel: Option<usize>,
    /// The item with the focus rectangle; where the keyboard moves from.
    pub caret: usize,
    /// Where a range selection started (`LBS_EXTENDEDSEL`).
    pub anchor: usize,
    /// The first item shown.
    pub top: usize,
    /// 0 for [`ITEM_HEIGHT`].
    pub height: i32,
    /// The list was made with `WS_VSCROLL`: its window's scroll bar shows
    /// while there is more than fits (the window's style bit says whether it
    /// is showing now).
    pub wants_bar: bool,
}

/// Case-insensitive, as a list box sorts and searches.
fn fold(text: &str) -> String {
    text.to_lowercase()
}

impl List {
    pub(super) fn item_height(&self) -> i32 {
        if self.height > 0 {
            self.height
        } else {
            ITEM_HEIGHT
        }
    }

    /// How many whole items fit in `client_height` pixels (at least one).
    pub(super) fn visible(&self, client_height: i32) -> usize {
        (client_height / self.item_height()).max(1) as usize
    }

    /// The largest first item that still fills the window.
    fn max_top(&self, client_height: i32) -> usize {
        self.items.len().saturating_sub(self.visible(client_height))
    }

    pub(super) fn set_top(&mut self, top: usize, client_height: i32) {
        self.top = top.min(self.max_top(client_height));
    }

    /// Scrolls just far enough that `index` is shown.
    pub(super) fn ensure_visible(&mut self, index: usize, client_height: i32) {
        let visible = self.visible(client_height);
        if index < self.top {
            self.top = index;
        } else if index >= self.top + visible {
            self.top = index + 1 - visible;
        }
        self.set_top(self.top, client_height);
    }

    /// Adds an item, at its place in the order if `sorted`, else at the
    /// end; returns where it went.
    pub(super) fn add(&mut self, text: String, sorted: bool) -> usize {
        let index = if sorted {
            let key = fold(&text);
            self.items
                .iter()
                .position(|item| fold(&item.text) > key)
                .unwrap_or(self.items.len())
        } else {
            self.items.len()
        };
        self.insert(index, text);
        index
    }

    /// Puts an item at `index` (the end if past it), moving the selection
    /// and the caret along with the items after it.
    pub(super) fn insert(&mut self, index: usize, text: String) -> usize {
        let index = index.min(self.items.len());
        self.items.insert(
            index,
            Item {
                text,
                ..Item::default()
            },
        );
        if let Some(sel) = &mut self.sel {
            if *sel >= index {
                *sel += 1;
            }
        }
        if self.caret >= index && self.items.len() > 1 {
            self.caret += 1;
        }
        index
    }

    /// Removes an item; the selection on it goes, and later ones move up.
    pub(super) fn delete(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.items.remove(index);
        self.sel = match self.sel {
            Some(sel) if sel == index => None,
            Some(sel) if sel > index => Some(sel - 1),
            other => other,
        };
        self.caret = self.caret.min(self.items.len().saturating_sub(1));
        self.top = self.top.min(self.items.len().saturating_sub(1));
        true
    }

    pub(super) fn clear(&mut self) {
        *self = List {
            height: self.height,
            wants_bar: self.wants_bar,
            ..List::default()
        };
    }

    /// The first item after `start` (from the top if `None`), wrapping
    /// round, that begins with `text` or, if `exact`, is `text`.
    pub(super) fn find(&self, start: Option<usize>, text: &str, exact: bool) -> Option<usize> {
        let key = fold(text);
        let n = self.items.len();
        let first = start.map_or(0, |s| s + 1);
        (0..n).map(|i| (first + i) % n).find(|&i| {
            let item = fold(&self.items[i].text);
            if exact {
                item == key
            } else {
                item.starts_with(&key)
            }
        })
    }

    pub(super) fn selected_count(&self) -> usize {
        self.items.iter().filter(|i| i.selected).count()
    }
}

// ---- the control ----------------------------------------------------------------------------------

fn client_size<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> (i32, i32) {
    let ws = state.windows.lock().expect("windows mutex");
    ws.client_rect(hwnd)
        .map_or((0, 0), |r| (r.width(), r.height()))
}

/// Keeps the list's scroll bar, which is its window's own, in step with the
/// list: its range, page and position, and whether it shows (only while
/// there is more than fits).
fn sync_bar<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    if info(state, hwnd).is_none() {
        return Ok(());
    }
    let height = client_size(state, hwnd).1;
    let (wants, bar) = with(state, hwnd, |c| {
        let l = &c.list;
        (
            l.wants_bar,
            Bar {
                min: 0,
                max: l.items.len().saturating_sub(1) as i32,
                page: l.visible(height) as u32,
                pos: l.top as i32,
            },
        )
    });
    if !wants {
        return Ok(());
    }
    let changed = with(state, hwnd, |c| {
        std::mem::replace(&mut c.bars[SB_VERT as usize], bar) != bar
    });
    let shown = info(state, hwnd).is_some_and(|i| i.style & WS_VSCROLL != 0);
    if changed || shown != bar.scrollable() {
        super::winbars::update(state, hwnd, SB_VERT, false).map_err(GuestExit)?;
    }
    Ok(())
}

pub(super) fn listbox_proc<H: Host>(
    state: &ProcessState<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    let result = listbox_inner(state, hwnd, message, wparam, lparam)?;
    if !matches!(message, WM_PAINT | WM_NCCREATE) {
        sync_bar(state, hwnd)?;
    }
    Ok(result)
}

/// The combo box whose drop-down list `hwnd` is, if it is one: a pop-up
/// owned by a combo box.
fn combo_owner<H: Host>(state: &ProcessState<'_, H>, hwnd: u64) -> Option<u64> {
    let ws = state.windows.lock().expect("windows mutex");
    let owner = ws.window(hwnd)?.owner;
    (owner != 0
        && ws
            .window(owner)
            .is_some_and(|o| o.class_atom == COMBOBOX_ATOM))
    .then_some(owner)
}

fn multi(style: u32) -> bool {
    style & (LBS_MULTIPLESEL | LBS_EXTENDEDSEL) != 0
}

fn text_of<H: Host>(state: &ProcessState<'_, H>, i: &Info, ptr: u64) -> String {
    if ptr == 0 {
        return String::new();
    }
    read_text(state, i.unicode, ptr).unwrap_or_default()
}

/// The index a message's `wparam` names: `None` for `-1` (or beyond).
fn index_of(wparam: u64, len: usize) -> Option<usize> {
    let i = wparam as u32 as i32;
    (i >= 0 && (i as usize) < len).then_some(i as usize)
}

fn result_of(index: Option<usize>) -> u64 {
    index.map_or(LB_ERR, |i| i as u64)
}

/// Tells the parent, if the list asked to be (`LBS_NOTIFY`).
fn tell<H: Host>(
    state: &ProcessState<'_, H>,
    hwnd: u64,
    style: u32,
    code: u64,
) -> Result<(), GuestExit> {
    if style & LBS_NOTIFY != 0 {
        notify(state, hwnd, code)?;
    }
    Ok(())
}

/// Which item is at client height `y`; the first or last if outside.
fn item_at(list: &List, y: i32) -> Option<usize> {
    if list.items.is_empty() {
        return None;
    }
    let row = y.div_euclid(list.item_height());
    let index = list.top as i64 + i64::from(row);
    Some(index.clamp(0, list.items.len() as i64 - 1) as usize)
}

/// Makes `index` the selection in the way the mouse or keyboard does, for
/// this style of list. `flags` are the `MK_*` modifiers. Returns whether
/// anything changed.
fn choose(list: &mut List, style: u32, index: usize, flags: u64) -> bool {
    let before: Vec<bool> = list.items.iter().map(|i| i.selected).collect();
    let was = (list.sel, list.caret);
    if style & LBS_MULTIPLESEL != 0 {
        list.items[index].selected = !list.items[index].selected;
        list.anchor = index;
    } else if style & LBS_EXTENDEDSEL != 0 {
        if flags & input::MK_SHIFT != 0 {
            let (a, b) = (list.anchor.min(index), list.anchor.max(index));
            for (i, item) in list.items.iter_mut().enumerate() {
                item.selected = (a..=b).contains(&i);
            }
        } else if flags & MK_CONTROL != 0 {
            list.items[index].selected = !list.items[index].selected;
            list.anchor = index;
        } else {
            for (i, item) in list.items.iter_mut().enumerate() {
                item.selected = i == index;
            }
            list.anchor = index;
        }
    } else {
        list.sel = Some(index);
    }
    list.caret = index;
    let after: Vec<bool> = list.items.iter().map(|i| i.selected).collect();
    before != after || was != (list.sel, list.caret)
}

fn listbox_inner<H: Host>(
    state: &ProcessState<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    let Some(i) = info(state, hwnd) else {
        return Ok(0);
    };
    let style = i.style;
    let size = client_size(state, hwnd);
    let sorted = style & LBS_SORT != 0;
    // Runs `f` on the list; `f` changes it and answers.
    let edit =
        |f: &mut dyn FnMut(&mut List) -> u64| -> u64 { with(state, hwnd, |c| f(&mut c.list)) };
    let repaint = || paint::invalidate(state, hwnd);
    match message {
        WM_PAINT => {
            let control = with(state, hwnd, |c| c.clone());
            let disabled = !enabled(state, hwnd);
            let (edge, ex_style) = {
                let ws = state.windows.lock().expect("windows mutex");
                ws.window(hwnd).map_or((0, 0), |w| (w.style, w.ex_style))
            };
            paint::paint_native(state, hwnd, |c| {
                paint_list(c, edge, ex_style, &control, size, disabled);
            });
            Ok(0)
        }
        WM_GETDLGCODE => Ok(DLGC_WANTARROWS | DLGC_WANTCHARS),
        // The scroll bar belongs to the window, not to the list: it is
        // hidden until there is more than fits, and its messages are ours.
        WM_NCCREATE => {
            let wants = style & WS_VSCROLL != 0;
            with(state, hwnd, |c| c.list.wants_bar = wants);
            if wants {
                if let Some(w) = state
                    .windows
                    .lock()
                    .expect("windows mutex")
                    .window_mut(hwnd)
                {
                    w.style &= !WS_VSCROLL;
                }
            }
            other(state, hwnd, message, wparam, lparam)
        }
        WM_VSCROLL => {
            let (code, thumb) = (wparam & 0xFFFF, (wparam >> 16) as u16 as usize);
            edit(&mut |l| {
                let visible = l.visible(size.1);
                let top = match code {
                    0 => l.top.saturating_sub(1),
                    1 => l.top + 1,
                    2 => l.top.saturating_sub(visible),
                    3 => l.top + visible,
                    4 | 5 => thumb,
                    6 => 0,
                    7 => l.items.len(),
                    _ => l.top,
                };
                l.set_top(top, size.1);
                0
            });
            repaint();
            Ok(0)
        }
        LB_ADDSTRING | LB_INSERTSTRING => {
            let text = text_of(state, &i, lparam);
            let at = if message == LB_ADDSTRING {
                None
            } else {
                index_of(wparam, usize::MAX)
            };
            let index = edit(&mut |l| {
                let index = match at {
                    Some(at) if !sorted => l.insert(at, text.clone()),
                    _ => l.add(text.clone(), sorted),
                };
                index as u64
            });
            repaint();
            Ok(index)
        }
        LB_DELETESTRING => {
            let done = edit(&mut |l| match index_of(wparam, l.items.len()) {
                Some(at) => {
                    l.delete(at);
                    l.items.len() as u64
                }
                None => LB_ERR,
            });
            repaint();
            Ok(done)
        }
        LB_RESETCONTENT => {
            edit(&mut |l| {
                l.clear();
                0
            });
            repaint();
            Ok(0)
        }
        LB_GETCOUNT => Ok(edit(&mut |l| l.items.len() as u64)),
        LB_GETTEXTLEN => Ok(edit(&mut |l| {
            result_of(index_of(wparam, l.items.len()).map(|at| l.items[at].text.chars().count()))
        })),
        LB_GETTEXT => {
            let found = with(state, hwnd, |c| {
                index_of(wparam, c.list.items.len()).map(|at| c.list.items[at].text.clone())
            });
            match found {
                Some(text) if lparam != 0 => {
                    let capacity = text.chars().count() as u64 + 1;
                    Ok(write_truncated(state, i.unicode, &text, lparam, capacity)
                        .map_or(LB_ERR, |n| n))
                }
                _ => Ok(LB_ERR),
            }
        }
        LB_GETITEMDATA => Ok(edit(&mut |l| {
            index_of(wparam, l.items.len()).map_or(LB_ERR, |at| l.items[at].data)
        })),
        LB_SETITEMDATA => Ok(edit(&mut |l| match index_of(wparam, l.items.len()) {
            Some(at) => {
                l.items[at].data = lparam;
                0
            }
            None => LB_ERR,
        })),
        LB_SETCURSEL => {
            if multi(style) {
                return Ok(LB_ERR);
            }
            let done = edit(&mut |l| {
                let requested = wparam as u32 as i32;
                if requested < 0 {
                    l.sel = None;
                    return LB_ERR; // clearing answers LB_ERR (documented)
                }
                match index_of(wparam, l.items.len()) {
                    Some(at) => {
                        l.sel = Some(at);
                        l.caret = at;
                        l.ensure_visible(at, size.1);
                        at as u64
                    }
                    None => LB_ERR,
                }
            });
            repaint();
            Ok(done)
        }
        LB_GETCURSEL => Ok(edit(&mut |l| {
            if multi(style) {
                if l.items.is_empty() {
                    LB_ERR
                } else {
                    l.caret as u64
                }
            } else {
                result_of(l.sel)
            }
        })),
        LB_GETSEL => Ok(edit(&mut |l| match index_of(wparam, l.items.len()) {
            Some(at) if multi(style) => u64::from(l.items[at].selected),
            Some(at) => u64::from(l.sel == Some(at)),
            None => LB_ERR,
        })),
        LB_SETSEL => {
            if !multi(style) {
                return Ok(LB_ERR);
            }
            let done = edit(&mut |l| {
                let at = lparam as u32 as i32;
                if at < 0 {
                    l.items.iter_mut().for_each(|i| i.selected = wparam != 0);
                    0
                } else if let Some(at) = index_of(lparam, l.items.len()) {
                    l.items[at].selected = wparam != 0;
                    0
                } else {
                    LB_ERR
                }
            });
            repaint();
            Ok(done)
        }
        LB_GETSELCOUNT => Ok(if multi(style) {
            edit(&mut |l| l.selected_count() as u64)
        } else {
            LB_ERR
        }),
        LB_GETSELITEMS => {
            if !multi(style) {
                return Ok(LB_ERR);
            }
            let chosen: Vec<u32> = with(state, hwnd, |c| {
                c.list
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| i.selected)
                    .map(|(n, _)| n as u32)
                    .take(wparam as usize)
                    .collect()
            });
            let bytes: Vec<u8> = chosen.iter().flat_map(|n| n.to_le_bytes()).collect();
            if !bytes.is_empty() && state.host.write(lparam as usize, &bytes).is_err() {
                return Ok(LB_ERR);
            }
            Ok(chosen.len() as u64)
        }
        LB_FINDSTRING | LB_FINDSTRINGEXACT | LB_SELECTSTRING => {
            let text = text_of(state, &i, lparam);
            let start = index_of(wparam, usize::MAX);
            let found = edit(&mut |l| {
                let found = l.find(start, &text, message == LB_FINDSTRINGEXACT);
                if let (LB_SELECTSTRING, Some(at), false) = (message, found, multi(style)) {
                    l.sel = Some(at);
                    l.caret = at;
                    l.ensure_visible(at, size.1);
                }
                result_of(found)
            });
            if message == LB_SELECTSTRING {
                repaint();
            }
            Ok(found)
        }
        LB_GETTOPINDEX => Ok(edit(&mut |l| l.top as u64)),
        LB_SETTOPINDEX => {
            let done = edit(&mut |l| match index_of(wparam, l.items.len()) {
                Some(at) => {
                    l.set_top(at, size.1);
                    0
                }
                None => LB_ERR,
            });
            repaint();
            Ok(done)
        }
        LB_GETITEMRECT => {
            let (at, height, width) = with(state, hwnd, |c| {
                (
                    index_of(wparam, c.list.items.len()).map(|at| at as i64 - c.list.top as i64),
                    c.list.item_height(),
                    size.0,
                )
            });
            let Some(row) = at else {
                return Ok(LB_ERR);
            };
            let top = (row * i64::from(height)) as i32;
            let rect: Vec<u8> = [0, top, width, top + height]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect();
            Ok(if state.host.write(lparam as usize, &rect).is_ok() {
                0
            } else {
                LB_ERR
            })
        }
        LB_SETCARETINDEX => {
            let done = edit(&mut |l| match index_of(wparam, l.items.len()) {
                Some(at) => {
                    l.caret = at;
                    l.ensure_visible(at, size.1);
                    0
                }
                None => LB_ERR,
            });
            repaint();
            Ok(done)
        }
        LB_GETCARETINDEX => Ok(edit(&mut |l| l.caret as u64)),
        LB_SETITEMHEIGHT => {
            edit(&mut |l| {
                l.height = (lparam as i32).max(1);
                0
            });
            repaint();
            Ok(0)
        }
        LB_GETITEMHEIGHT => Ok(edit(&mut |l| l.item_height() as u64)),
        LB_INITSTORAGE => Ok(wparam.max(1)),
        LB_ITEMFROMPOINT => {
            let (x, y) = (
                i32::from(lparam as u16 as i16),
                i32::from((lparam >> 16) as u16 as i16),
            );
            let outside = x < 0 || y < 0 || x >= size.0 || y >= size.1;
            let index = edit(&mut |l| {
                let at = item_at(l, y).unwrap_or(0);
                // Past the last item is outside too.
                let past = (l.top as i64 + i64::from(y.div_euclid(l.item_height())))
                    >= l.items.len() as i64;
                (at as u64 & 0xFFFF) | (u64::from(outside || past) << 16)
            });
            Ok(index)
        }
        input::WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if !enabled(state, hwnd) {
                return Ok(0);
            }
            let (x, y) = (
                i32::from(lparam as u16 as i16),
                i32::from((lparam >> 16) as u16 as i16),
            );
            // A drop-down list has the mouse while it is dropped: a click
            // outside it closes it, and it does not take the focus.
            let dropdown = combo_owner(state, hwnd);
            if let Some(owner) = dropdown {
                if x < 0 || y < 0 || x >= size.0 || y >= size.1 {
                    send_here(state, owner, super::combobox::INTERNAL_OUTSIDE, 0, 0)
                        .map_err(GuestExit)?;
                    return Ok(0);
                }
            } else if !with(state, hwnd, |c| c.focused) {
                input::set_focus(state, hwnd).map_err(GuestExit)?;
            }
            let list = with(state, hwnd, |c| c.list.clone());
            let Some(index) = item_at(&list, y) else {
                return Ok(0);
            };
            if message == WM_LBUTTONDBLCLK {
                tell(state, hwnd, style, LBN_DBLCLK)?;
                return Ok(0);
            }
            input::set_capture(state, hwnd).map_err(GuestExit)?;
            let changed = with(state, hwnd, |c| {
                c.tracking = true;
                let changed = choose(&mut c.list, style, index, wparam);
                c.list.ensure_visible(index, size.1);
                changed
            });
            repaint();
            if changed {
                tell(state, hwnd, style, LBN_SELCHANGE)?;
            }
            Ok(0)
        }
        input::WM_MOUSEMOVE => {
            let (x, y) = (
                i32::from(lparam as u16 as i16),
                i32::from((lparam >> 16) as u16 as i16),
            );
            // A drop-down list highlights what the mouse is over, silently.
            if combo_owner(state, hwnd).is_some() {
                let list = with(state, hwnd, |c| c.list.clone());
                if x >= 0 && x < size.0 && y >= 0 && y < size.1 {
                    if let Some(index) = item_at(&list, y) {
                        with(state, hwnd, |c| {
                            c.list.sel = Some(index);
                            c.list.caret = index;
                        });
                        repaint();
                    }
                }
                return Ok(0);
            }
            if with(state, hwnd, |c| c.tracking)
                && state.windows.lock().expect("windows mutex").input.capture == hwnd
                && style & LBS_MULTIPLESEL == 0
            {
                let list = with(state, hwnd, |c| c.list.clone());
                let Some(index) = item_at(&list, y) else {
                    return Ok(0);
                };
                let changed = with(state, hwnd, |c| {
                    let flags = if style & LBS_EXTENDEDSEL != 0 {
                        input::MK_SHIFT
                    } else {
                        0
                    };
                    let changed = choose(&mut c.list, style, index, flags);
                    c.list.ensure_visible(index, size.1);
                    changed
                });
                repaint();
                if changed {
                    tell(state, hwnd, style, LBN_SELCHANGE)?;
                }
            }
            Ok(0)
        }
        // A drop-down list keeps the mouse when the button comes up: it
        // tells its combo box to take what was chosen.
        input::WM_LBUTTONUP if combo_owner(state, hwnd).is_some() => {
            let owner = combo_owner(state, hwnd).expect("checked");
            let (x, y) = (
                i32::from(lparam as u16 as i16),
                i32::from((lparam >> 16) as u16 as i16),
            );
            let tracking = with(state, hwnd, |c| std::mem::take(&mut c.tracking));
            repaint();
            if tracking && x >= 0 && x < size.0 && y >= 0 && y < size.1 {
                send_here(state, owner, super::combobox::INTERNAL_COMMIT, 0, 0)
                    .map_err(GuestExit)?;
            }
            Ok(0)
        }
        input::WM_LBUTTONUP | input::WM_CAPTURECHANGED => {
            with(state, hwnd, |c| c.tracking = false);
            if state.windows.lock().expect("windows mutex").input.capture == hwnd {
                input::set_capture(state, 0).map_err(GuestExit)?;
            }
            repaint();
            Ok(0)
        }
        input::WM_MOUSEWHEEL => {
            let notches = i32::from((wparam >> 16) as u16 as i16) / 120;
            edit(&mut |l| {
                let top = l.top as i64 - i64::from(notches * WHEEL_LINES);
                l.set_top(top.max(0) as usize, size.1);
                0
            });
            repaint();
            Ok(0)
        }
        input::WM_KEYDOWN => {
            let list = with(state, hwnd, |c| c.list.clone());
            if list.items.is_empty() {
                return Ok(0);
            }
            let last = list.items.len() - 1;
            let page = list.visible(size.1).saturating_sub(1).max(1);
            // Keys move from the selection (from the caret in a list that
            // takes several); with nothing selected they choose the first.
            let from = if multi(style) {
                Some(list.caret)
            } else {
                list.sel
            };
            let target = match wparam {
                VK_UP => Some(from.map_or(0, |at| at.saturating_sub(1))),
                VK_DOWN => Some(from.map_or(0, |at| (at + 1).min(last))),
                VK_HOME => Some(0),
                VK_END => Some(last),
                VK_PRIOR => Some(from.map_or(0, |at| at.saturating_sub(page))),
                VK_NEXT => Some(from.map_or(0, |at| (at + page).min(last))),
                _ => None,
            };
            let changed = match target {
                // A multiple-selection list moves its caret and leaves
                // the choosing to the space bar.
                Some(at) if style & LBS_MULTIPLESEL != 0 => {
                    with(state, hwnd, |c| {
                        c.list.caret = at;
                        c.list.ensure_visible(at, size.1);
                    });
                    false
                }
                Some(at) => {
                    let shift = state
                        .windows
                        .lock()
                        .expect("windows mutex")
                        .input
                        .is_down(input::VK_SHIFT);
                    with(state, hwnd, |c| {
                        let flags = if shift && style & LBS_EXTENDEDSEL != 0 {
                            input::MK_SHIFT
                        } else {
                            0
                        };
                        let changed = choose(&mut c.list, style, at, flags);
                        c.list.ensure_visible(at, size.1);
                        changed
                    })
                }
                None if wparam == VK_SPACE && multi(style) => with(state, hwnd, |c| {
                    let at = c.list.caret;
                    choose(&mut c.list, style, at, MK_CONTROL)
                }),
                None => return Ok(0),
            };
            repaint();
            if changed {
                tell(state, hwnd, style, LBN_SELCHANGE)?;
            }
            Ok(0)
        }
        input::WM_CHAR => {
            // Typing a letter goes to the next item that starts with it.
            let Some(ch) = char::from_u32(wparam as u32).filter(|c| !c.is_control()) else {
                return Ok(0);
            };
            let changed = with(state, hwnd, |c| {
                let start = if multi(style) {
                    Some(c.list.caret)
                } else {
                    c.list.sel
                };
                let found = c.list.find(start, &ch.to_string(), false)?;
                let changed = choose(&mut c.list, style, found, 0);
                c.list.ensure_visible(found, size.1);
                Some(changed)
            });
            repaint();
            if changed == Some(true) {
                tell(state, hwnd, style, LBN_SELCHANGE)?;
            }
            Ok(0)
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let focused = message == WM_SETFOCUS;
            with(state, hwnd, |c| c.focused = focused);
            repaint();
            tell(
                state,
                hwnd,
                style,
                if focused { LBN_SETFOCUS } else { LBN_KILLFOCUS },
            )?;
            Ok(0)
        }
        _ => other(state, hwnd, message, wparam, lparam),
    }
}

/// The list's messages that carry a string a caller of the other encoding
/// must have converted (see `deliver`).
pub(super) fn takes_string(message: u32) -> bool {
    matches!(
        message,
        LB_ADDSTRING | LB_INSERTSTRING | LB_FINDSTRING | LB_FINDSTRINGEXACT | LB_SELECTSTRING
    )
}

/// For a message that writes an item's text into a buffer whose size is not
/// told (`LB_GETTEXT`, `CB_GETLBTEXT`), the message that asks how long it
/// is: `deliver` uses it to convert what is written between encodings.
pub(super) fn text_getter(message: u32) -> Option<u32> {
    match message {
        LB_GETTEXT => Some(LB_GETTEXTLEN),
        super::combobox::CB_GETLBTEXT => Some(super::combobox::CB_GETLBTEXTLEN),
        _ => None,
    }
}

fn paint_list<H: Host>(
    c: &Canvas<'_, '_, H>,
    style: u32,
    ex_style: u32,
    control: &ControlState,
    size: (i32, i32),
    disabled: bool,
) {
    paint_border(c, style, ex_style);
    let list = &control.list;
    let text_width = size.0;
    let height = list.item_height();
    c.fill(
        &Rect::new(0, 0, size.0, size.1),
        color(if disabled {
            COLOR_BTNFACE
        } else {
            COLOR_WINDOW
        }),
    );
    let visible = list.visible(size.1) + 1;
    for (row, index) in (list.top..list.items.len()).take(visible).enumerate() {
        let item = &list.items[index];
        let y = row as i32 * height;
        let selected = if multi(style) {
            item.selected
        } else {
            list.sel == Some(index)
        };
        let (fg, bg) = if selected {
            (color(COLOR_HIGHLIGHTTEXT), Some(color(COLOR_HIGHLIGHT)))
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
        if let Some(bg) = bg {
            c.fill(&Rect::new(0, y, text_width, y + height), bg);
        }
        c.text(
            TEXT_MARGIN,
            y + (height - GLYPH_HEIGHT) / 2,
            &item.text,
            fg,
            None,
        );
        if control.focused && index == list.caret {
            focus_rect(c, &Rect::new(0, y, text_width, y + height));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(texts: &[&str]) -> List {
        let mut l = List::default();
        for t in texts {
            l.add((*t).to_string(), false);
        }
        l
    }

    fn texts(l: &List) -> Vec<&str> {
        l.items.iter().map(|i| i.text.as_str()).collect()
    }

    #[test]
    fn sorted_lists_keep_case_insensitive_order() {
        let mut l = List::default();
        for t in ["pear", "Apple", "fig", "apple"] {
            l.add(t.to_string(), true);
        }
        assert_eq!(
            texts(&l),
            ["Apple", "apple", "fig", "pear"],
            "equal items keep arrival order"
        );
        assert_eq!(l.add("banana".into(), true), 2);
    }

    #[test]
    fn inserting_and_deleting_move_the_selection_with_the_items() {
        let mut l = list(&["a", "b", "c"]);
        l.sel = Some(1);
        l.insert(0, "z".into());
        assert_eq!(l.sel, Some(2), "still on b");
        l.delete(0);
        assert_eq!(l.sel, Some(1));
        l.delete(1);
        assert_eq!(l.sel, None, "the selected item went");
        assert!(!l.delete(9));
        assert_eq!(l.insert(99, "end".into()), 2, "past the end is the end");
    }

    #[test]
    fn finding_wraps_and_matches_prefixes_or_whole_items() {
        let l = list(&["Apple", "apricot", "Banana", "cherry"]);
        assert_eq!(l.find(None, "ap", false), Some(0));
        assert_eq!(
            l.find(Some(0), "ap", false),
            Some(1),
            "after the start item"
        );
        assert_eq!(l.find(Some(1), "ap", false), Some(0), "and round again");
        assert_eq!(l.find(None, "banana", true), Some(2));
        assert_eq!(l.find(None, "ban", true), None);
        assert_eq!(List::default().find(None, "x", false), None);
    }

    #[test]
    fn scrolling_keeps_the_index_in_view_and_the_last_page_full() {
        let mut l = list(&["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]);
        let height = 3 * ITEM_HEIGHT + 4; // three whole items
        assert_eq!(l.visible(height), 3);
        l.ensure_visible(5, height);
        assert_eq!(l.top, 3, "the item at the bottom");
        l.ensure_visible(1, height);
        assert_eq!(l.top, 1, "the item at the top");
        l.set_top(99, height);
        assert_eq!(l.top, 7, "the last page is full");
    }

    #[test]
    fn choosing_follows_the_selection_style() {
        let mut single = list(&["a", "b", "c"]);
        assert!(choose(&mut single, 0, 1, 0) && single.sel == Some(1));
        assert!(!choose(&mut single, 0, 1, 0), "already chosen: no change");

        let mut multi = list(&["a", "b", "c"]);
        assert!(choose(&mut multi, LBS_MULTIPLESEL, 0, 0));
        assert!(choose(&mut multi, LBS_MULTIPLESEL, 2, 0));
        assert_eq!(multi.selected_count(), 2);
        assert!(
            choose(&mut multi, LBS_MULTIPLESEL, 0, 0),
            "a second click unchooses"
        );
        assert_eq!(multi.selected_count(), 1);

        let mut ext = list(&["a", "b", "c", "d"]);
        choose(&mut ext, LBS_EXTENDEDSEL, 1, 0);
        choose(&mut ext, LBS_EXTENDEDSEL, 3, input::MK_SHIFT);
        let chosen: Vec<bool> = ext.items.iter().map(|i| i.selected).collect();
        assert_eq!(
            chosen,
            [false, true, true, true],
            "shift extends from the anchor"
        );
        choose(&mut ext, LBS_EXTENDEDSEL, 0, MK_CONTROL);
        assert_eq!(ext.selected_count(), 4, "control adds one");
        choose(&mut ext, LBS_EXTENDEDSEL, 2, 0);
        assert_eq!(
            ext.selected_count(),
            1,
            "a plain click leaves only that one"
        );
    }

    #[test]
    fn points_and_indexes_name_items() {
        let mut l = list(&["a", "b", "c"]);
        l.top = 1;
        assert_eq!(item_at(&l, 0), Some(1));
        assert_eq!(item_at(&l, ITEM_HEIGHT), Some(2));
        assert_eq!(
            item_at(&l, 5 * ITEM_HEIGHT),
            Some(2),
            "past the end: the last"
        );
        assert_eq!(item_at(&l, -50), Some(0), "above: the first");
        assert_eq!(item_at(&List::default(), 3), None);
        assert_eq!(index_of(u64::MAX, 3), None);
        assert_eq!(index_of(2, 3), Some(2));
        assert_eq!(index_of(3, 3), None);
    }
}
