//! Scroll bars (TQ48): the `SCROLLBAR` control, the geometry a scroll bar
//! is drawn and hit-tested with (also used by the list box's own scroll
//! bar), and `SetScrollInfo` and its relatives.
//!
//! A scroll bar holds a range, a page size and a position, as Windows'
//! does: positions run from `min` to `max - page + 1` (to `max` if the page
//! is 0). It does not move by itself when a program's user clicks an arrow
//! or the track: it tells its parent (`WM_HSCROLL` or `WM_VSCROLL`, with
//! `SB_LINEUP` and its relatives) and the program moves it with
//! `SetScrollInfo` or `SetScrollPos`. Only dragging the thumb moves it, and
//! only for the drawing until the mouse is let go.
//!
//! The scroll bars of ordinary windows (`SB_HORZ`, `SB_VERT`, `WS_VSCROLL`)
//! keep their range, page and position here too (the calls below), and are
//! drawn and used with the mouse by `winbars.rs`.

use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_gdi::Rect;
use tequila_host::Host;

use super::controls::*;
use super::input;
use super::paint;
use super::state::ProcessState;
use super::win32::*;
use super::window::{fail, read_bytes, send_notice, GuestExit};
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const SCROLL_INFO: &str = "SCROLL.INFO";

const DLLS: &[&str] = &["user32.dll"];

pub(super) const SB_HORZ: u32 = 0;
pub(super) const SB_VERT: u32 = 1;
pub(super) const SB_CTL: u32 = 2;

pub(super) const SBS_VERT: u32 = 0x0001;

const SB_LINEUP: u64 = 0;
const SB_LINEDOWN: u64 = 1;
const SB_PAGEUP: u64 = 2;
const SB_PAGEDOWN: u64 = 3;
const SB_THUMBPOSITION: u64 = 4;
const SB_THUMBTRACK: u64 = 5;
const SB_TOP: u64 = 6;
const SB_BOTTOM: u64 = 7;
const SB_ENDSCROLL: u64 = 8;

pub(super) const WM_HSCROLL: u32 = 0x0114;
pub(super) const WM_VSCROLL: u32 = 0x0115;

const SBM_SETPOS: u32 = 0x00E0;
const SBM_GETPOS: u32 = 0x00E1;
const SBM_SETRANGE: u32 = 0x00E2;
const SBM_GETRANGE: u32 = 0x00E3;
const SBM_ENABLE_ARROWS: u32 = 0x00E4;
const SBM_SETRANGEREDRAW: u32 = 0x00E6;
const SBM_SETSCROLLINFO: u32 = 0x00E9;
const SBM_GETSCROLLINFO: u32 = 0x00EA;

const SIF_RANGE: u32 = 0x1;
const SIF_PAGE: u32 = 0x2;
const SIF_POS: u32 = 0x4;
const SIF_DISABLENOSCROLL: u32 = 0x8;
const SIF_TRACKPOS: u32 = 0x10;
/// `sizeof(SCROLLINFO)`.
const SCROLLINFO_SIZE: usize = 28;

const VK_PRIOR: u64 = 0x21;
const VK_NEXT: u64 = 0x22;
const VK_UP: u64 = 0x26;
const VK_DOWN: u64 = 0x28;

/// A scroll bar's thickness, and the size of an arrow button
/// (`SM_CXVSCROLL`).
pub(super) const THICKNESS: i32 = 16;
/// The smallest a thumb gets (`SM_CXHTHUMB`).
const MIN_THUMB: i32 = 16;

/// A scroll bar's range, page and position (Windows' `SCROLLINFO`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Bar {
    pub min: i32,
    pub max: i32,
    pub page: u32,
    pub pos: i32,
}

impl Bar {
    /// The largest position: `max`, less the page (but one) if there is one.
    pub(super) fn max_pos(&self) -> i32 {
        if self.page == 0 {
            self.max
        } else {
            (self.max - self.page as i32 + 1).max(self.min)
        }
    }

    pub(super) fn clamp(&self, pos: i32) -> i32 {
        pos.clamp(self.min, self.max_pos().max(self.min))
    }

    /// Whether there is anything to scroll.
    pub(super) fn scrollable(&self) -> bool {
        self.max_pos() > self.min
    }
}

/// Where the parts of a scroll bar are, in its own client coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Geometry {
    pub vertical: bool,
    pub arrow_a: Rect,
    pub arrow_b: Rect,
    pub track: Rect,
    /// `None` when there is nothing to scroll.
    pub thumb: Option<Rect>,
}

/// A part of a scroll bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Part {
    #[default]
    None,
    ArrowA,
    ArrowB,
    PageA,
    PageB,
    Thumb,
}

/// Splits `length` pixels of a `thickness`-wide bar into arrows, track and
/// thumb, with the thumb at `pos`.
pub(super) fn geometry(width: i32, height: i32, vertical: bool, bar: &Bar, pos: i32) -> Geometry {
    let (length, thickness) = if vertical {
        (height, width)
    } else {
        (width, height)
    };
    let arrow = thickness.min(length / 2).max(0);
    let track_len = (length - 2 * arrow).max(0);
    // Lays a segment out along the bar's length and across its thickness.
    let along = |start: i32, len: i32| {
        if vertical {
            Rect::new(0, start, width, start + len)
        } else {
            Rect::new(start, 0, start + len, height)
        }
    };
    let thumb = bar.scrollable().then(|| {
        let total = i64::from(bar.max) - i64::from(bar.min) + 1;
        let size = if bar.page > 0 {
            (i64::from(track_len) * i64::from(bar.page) / total) as i32
        } else {
            MIN_THUMB
        }
        .clamp(MIN_THUMB.min(track_len), track_len);
        let range = i64::from(bar.max_pos()) - i64::from(bar.min);
        let offset = i64::from(track_len - size) * (i64::from(bar.clamp(pos)) - i64::from(bar.min))
            / range.max(1);
        along(arrow + offset as i32, size)
    });
    Geometry {
        vertical,
        arrow_a: along(0, arrow),
        arrow_b: along(length - arrow, arrow),
        track: along(arrow, track_len),
        thumb,
    }
}

impl Geometry {
    /// Which part the point (`x`, `y`) is on.
    pub(super) fn hit(&self, x: i32, y: i32) -> Part {
        let inside = |r: &Rect| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        if inside(&self.arrow_a) {
            return Part::ArrowA;
        }
        if inside(&self.arrow_b) {
            return Part::ArrowB;
        }
        if !inside(&self.track) {
            return Part::None;
        }
        let along = if self.vertical { y } else { x };
        match &self.thumb {
            Some(t) if inside(t) => Part::Thumb,
            Some(t) if along < if self.vertical { t.top } else { t.left } => Part::PageA,
            Some(_) => Part::PageB,
            None => Part::None,
        }
    }

    /// The position a thumb dragged so that its start is `start` pixels
    /// along the bar would have.
    pub(super) fn pos_at(&self, bar: &Bar, start: i32) -> i32 {
        let Some(thumb) = &self.thumb else {
            return bar.min;
        };
        let (first, size, room) = if self.vertical {
            (self.track.top, thumb.height(), self.track.height())
        } else {
            (self.track.left, thumb.width(), self.track.width())
        };
        let slack = i64::from((room - size).max(1));
        let moved = i64::from((start - first).clamp(0, room - size));
        let range = i64::from(bar.max_pos()) - i64::from(bar.min);
        (i64::from(bar.min) + (moved * range + slack / 2) / slack) as i32
    }

    /// Where a thumb starts along the bar.
    pub(super) fn thumb_start(&self) -> i32 {
        self.thumb
            .map_or(0, |t| if self.vertical { t.top } else { t.left })
    }
}

/// What a scroll bar is doing with the mouse: a thumb being dragged, and
/// where it grabbed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Drag {
    /// How far from the thumb's start the mouse went down.
    pub grab: i32,
    /// The position the thumb is at now.
    pub pos: i32,
}

/// Draws a scroll bar of `width` by `height` pixels at (`x`, `y`) on the
/// canvas. `thumb_pos` is where the thumb is drawn, and `held` the arrow
/// that is being pressed.
pub(super) fn paint_bar(
    c: &impl Drawing,
    at: (i32, i32),
    (width, height): (i32, i32),
    vertical: bool,
    bar: &Bar,
    thumb_pos: i32,
    held: Part,
    disabled: bool,
) {
    let g = geometry(width, height, vertical, bar, thumb_pos);
    let shift = |r: &Rect| Rect::new(r.left + at.0, r.top + at.1, r.right + at.0, r.bottom + at.1);
    c.fill(&shift(&g.track), color(COLOR_SCROLLBAR));
    let button = |r: &Rect, pressed: bool| {
        let r = shift(r);
        c.fill(&r, color(COLOR_BTNFACE));
        if pressed {
            c.frame(&r, color(COLOR_BTNSHADOW));
        } else {
            bevel(c, &r, color(COLOR_BTNHIGHLIGHT), color(COLOR_3DDKSHADOW));
            let inner = Rect::new(r.left + 1, r.top + 1, r.right - 1, r.bottom - 1);
            bevel(c, &inner, color(COLOR_BTNHIGHLIGHT), color(COLOR_BTNSHADOW));
        }
        r
    };
    let ink = color(if disabled {
        COLOR_GRAYTEXT
    } else {
        COLOR_BTNTEXT
    });
    for (rect, part, forward) in [
        (&g.arrow_a, Part::ArrowA, false),
        (&g.arrow_b, Part::ArrowB, true),
    ] {
        let r = button(rect, held == part);
        // A small triangle pointing along the bar.
        let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        for i in 0..3 {
            let n = if forward { 2 - i } else { i };
            if vertical {
                let y = if forward { cy - 1 + i } else { cy + 1 - i };
                c.fill(&Rect::new(cx - n, y, cx + n + 1, y + 1), ink);
            } else {
                let x = if forward { cx - 1 + i } else { cx + 1 - i };
                c.fill(&Rect::new(x, cy - n, x + 1, cy + n + 1), ink);
            }
        }
    }
    if let Some(thumb) = &g.thumb {
        button(thumb, false);
    }
}

// ---- the control ------------------------------------------------------------------------------

fn bar_of<H: Host>(state: &ProcessState<'_, H>, hwnd: u64, which: usize) -> Bar {
    with(state, hwnd, |c| c.bars[which])
}

fn set_bar<H: Host>(state: &ProcessState<'_, H>, hwnd: u64, which: usize, bar: Bar) {
    with(state, hwnd, |c| c.bars[which] = bar);
}

/// Sets what `mask` says of `bar` from a `SCROLLINFO` at `ptr`; returns
/// the position now.
fn apply_info<H: Host>(
    state: &ProcessState<'_, H>,
    hwnd: u64,
    which: usize,
    ptr: u64,
) -> Option<(i32, u32)> {
    let raw = read_bytes(state, ptr, SCROLLINFO_SIZE)?;
    let word = |at: usize| i32::from_le_bytes(raw[at..at + 4].try_into().expect("4 bytes"));
    let mask = word(4) as u32;
    let mut bar = bar_of(state, hwnd, which);
    if mask & SIF_RANGE != 0 {
        bar.min = word(8);
        bar.max = word(12).max(bar.min);
    }
    if mask & SIF_PAGE != 0 {
        bar.page = word(16) as u32;
    }
    if mask & SIF_POS != 0 {
        bar.pos = word(20);
    }
    bar.pos = bar.clamp(bar.pos);
    set_bar(state, hwnd, which, bar);
    Some((bar.pos, mask))
}

/// Writes a `SCROLLINFO`'s fields that `mask` asks for.
fn write_info<H: Host>(state: &ProcessState<'_, H>, hwnd: u64, which: usize, ptr: u64) -> bool {
    let Some(raw) = read_bytes(state, ptr, SCROLLINFO_SIZE) else {
        return false;
    };
    let mask = u32::from_le_bytes(raw[4..8].try_into().expect("4 bytes"));
    let bar = bar_of(state, hwnd, which);
    let mut out = raw;
    let mut put = |at: usize, value: i32| out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    if mask & SIF_RANGE != 0 {
        put(8, bar.min);
        put(12, bar.max);
    }
    if mask & SIF_PAGE != 0 {
        put(16, bar.page as i32);
    }
    if mask & SIF_POS != 0 {
        put(20, bar.pos);
    }
    if mask & SIF_TRACKPOS != 0 {
        put(24, with(state, hwnd, |c| c.drag.map_or(bar.pos, |d| d.pos)));
    }
    state.host.write(ptr as usize, &out).is_ok()
}

/// Tells a scroll bar's parent what the user did to it.
fn tell_parent<H: Host>(
    state: &ProcessState<'_, H>,
    hwnd: u64,
    code: u64,
    pos: i32,
) -> Result<(), GuestExit> {
    let Some(i) = info(state, hwnd) else {
        return Ok(());
    };
    if i.parent == 0 {
        return Ok(());
    }
    let message = if i.style & SBS_VERT != 0 {
        WM_VSCROLL
    } else {
        WM_HSCROLL
    };
    let wparam = code | (u64::from(pos as u16) << 16);
    send_notice(state, i.parent, message, wparam, hwnd)
        .map(|_| ())
        .map_err(GuestExit)
}

/// The window procedure of `SCROLLBAR`.
pub(super) fn scrollbar_proc<H: Host>(
    state: &ProcessState<'_, H>,
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
) -> Result<u64, GuestExit> {
    let Some(i) = info(state, hwnd) else {
        return Ok(0);
    };
    let vertical = i.style & SBS_VERT != 0;
    let size = {
        let ws = state.windows.lock().expect("windows mutex");
        ws.client_rect(hwnd)
            .map_or((0, 0), |r| (r.width(), r.height()))
    };
    let pos_of = |x: i32, y: i32| if vertical { y } else { x };
    match message {
        WM_PAINT => {
            let control = with(state, hwnd, |c| c.clone());
            let bar = control.bars[SB_CTL as usize];
            let thumb_pos = control.drag.map_or(bar.pos, |d| d.pos);
            let disabled = !enabled(state, hwnd);
            paint::paint_native(state, hwnd, |c| {
                paint_bar(
                    c,
                    (0, 0),
                    size,
                    vertical,
                    &bar,
                    thumb_pos,
                    control.held,
                    disabled,
                );
            });
            Ok(0)
        }
        WM_GETDLGCODE => Ok(DLGC_WANTARROWS),
        SBM_SETPOS | SBM_SETRANGE | SBM_SETRANGEREDRAW | SBM_SETSCROLLINFO => {
            let which = SB_CTL as usize;
            let mut bar = bar_of(state, hwnd, which);
            let before = bar.pos;
            let redraw = match message {
                SBM_SETPOS => {
                    bar.pos = bar.clamp(wparam as i32);
                    lparam != 0
                }
                SBM_SETRANGE | SBM_SETRANGEREDRAW => {
                    bar.min = wparam as i32;
                    bar.max = (lparam as i32).max(bar.min);
                    bar.pos = bar.clamp(bar.pos);
                    message == SBM_SETRANGEREDRAW
                }
                _ => {
                    set_bar(state, hwnd, which, bar);
                    let pos =
                        apply_info(state, hwnd, which, lparam).map_or(bar.pos, |(pos, _)| pos);
                    if wparam != 0 {
                        paint::invalidate(state, hwnd);
                    }
                    return Ok(pos as u32 as u64);
                }
            };
            set_bar(state, hwnd, which, bar);
            if redraw {
                paint::invalidate(state, hwnd);
            }
            Ok(if message == SBM_SETPOS {
                before as u32 as u64
            } else {
                0
            })
        }
        SBM_GETPOS => Ok(bar_of(state, hwnd, SB_CTL as usize).pos as u32 as u64),
        SBM_GETRANGE => {
            let bar = bar_of(state, hwnd, SB_CTL as usize);
            for (ptr, value) in [(wparam, bar.min), (lparam, bar.max)] {
                if ptr != 0 {
                    let _ = state.host.write(ptr as usize, &value.to_le_bytes());
                }
            }
            Ok(0)
        }
        SBM_GETSCROLLINFO => Ok(u64::from(write_info(state, hwnd, SB_CTL as usize, lparam))),
        SBM_ENABLE_ARROWS => Ok(1),
        input::WM_LBUTTONDOWN => {
            let (x, y) = (
                i32::from(lparam as u16 as i16),
                i32::from((lparam >> 16) as u16 as i16),
            );
            let bar = bar_of(state, hwnd, SB_CTL as usize);
            let g = geometry(size.0, size.1, vertical, &bar, bar.pos);
            let part = g.hit(x, y);
            if part == Part::None || !enabled(state, hwnd) {
                return Ok(0);
            }
            input::set_capture(state, hwnd).map_err(GuestExit)?;
            with(state, hwnd, |c| {
                c.held = if matches!(part, Part::ArrowA | Part::ArrowB) {
                    part
                } else {
                    Part::None
                };
                c.drag = (part == Part::Thumb).then(|| Drag {
                    grab: pos_of(x, y) - g.thumb_start(),
                    pos: bar.pos,
                });
            });
            paint::invalidate(state, hwnd);
            match part {
                Part::ArrowA => tell_parent(state, hwnd, SB_LINEUP, 0)?,
                Part::ArrowB => tell_parent(state, hwnd, SB_LINEDOWN, 0)?,
                Part::PageA => tell_parent(state, hwnd, SB_PAGEUP, 0)?,
                Part::PageB => tell_parent(state, hwnd, SB_PAGEDOWN, 0)?,
                _ => {}
            }
            Ok(0)
        }
        input::WM_MOUSEMOVE => {
            let Some(drag) = with(state, hwnd, |c| c.drag) else {
                return Ok(0);
            };
            let (x, y) = (
                i32::from(lparam as u16 as i16),
                i32::from((lparam >> 16) as u16 as i16),
            );
            let bar = bar_of(state, hwnd, SB_CTL as usize);
            let g = geometry(size.0, size.1, vertical, &bar, bar.pos);
            let pos = g.pos_at(&bar, pos_of(x, y) - drag.grab);
            if pos != drag.pos {
                with(state, hwnd, |c| c.drag = Some(Drag { pos, ..drag }));
                paint::invalidate(state, hwnd);
                tell_parent(state, hwnd, SB_THUMBTRACK, pos)?;
            }
            Ok(0)
        }
        input::WM_LBUTTONUP | input::WM_CAPTURECHANGED => {
            let (drag, held) = with(state, hwnd, |c| {
                (c.drag.take(), std::mem::take(&mut c.held))
            });
            if state.windows.lock().expect("windows mutex").input.capture == hwnd {
                input::set_capture(state, 0).map_err(GuestExit)?;
            }
            if drag.is_some() || held != Part::None {
                paint::invalidate(state, hwnd);
            }
            if message == input::WM_LBUTTONUP {
                if let Some(d) = drag {
                    tell_parent(state, hwnd, SB_THUMBPOSITION, d.pos)?;
                }
                if drag.is_some() || held != Part::None {
                    tell_parent(state, hwnd, SB_ENDSCROLL, 0)?;
                }
            }
            Ok(0)
        }
        input::WM_KEYDOWN => {
            let code = match (wparam, vertical) {
                (VK_UP, true) | (VK_LEFT, false) => Some(SB_LINEUP),
                (VK_DOWN, true) | (VK_RIGHT, false) => Some(SB_LINEDOWN),
                (VK_PRIOR, _) => Some(SB_PAGEUP),
                (VK_NEXT, _) => Some(SB_PAGEDOWN),
                (VK_HOME, _) => Some(SB_TOP),
                (VK_END, _) => Some(SB_BOTTOM),
                _ => None,
            };
            if let Some(code) = code {
                tell_parent(state, hwnd, code, 0)?;
            }
            Ok(0)
        }
        input::WM_KEYUP
            if matches!(
                wparam,
                VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT | VK_PRIOR | VK_NEXT | VK_HOME | VK_END
            ) =>
        {
            tell_parent(state, hwnd, SB_ENDSCROLL, 0)?;
            Ok(0)
        }
        _ => other(state, hwnd, message, wparam, lparam),
    }
}

// ---- SetScrollInfo and friends --------------------------------------------------------------------

/// The scroll bar a call's `nBar` names on `hwnd`: the control itself for
/// `SB_CTL`, else the window's own (drawn by `winbars.rs`).
fn which_bar(bar: u32) -> Option<usize> {
    matches!(bar, SB_HORZ | SB_VERT | SB_CTL).then_some(bar as usize)
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let check = |s: &ProcessState<'_, H>, call: &mut ImportCall| -> Option<(u64, usize)> {
        let hwnd = call.u64(0);
        if !s.windows.lock().expect("windows mutex").is_window(hwnd) {
            fail(s, call, 0, 1400);
            return None;
        }
        match which_bar(call.u64(1) as u32) {
            Some(which) => Some((hwnd, which)),
            None => {
                fail(s, call, 0, ERROR_INVALID_PARAMETER);
                None
            }
        }
    };

    // int SetScrollInfo(HWND, int nBar, LPCSCROLLINFO, BOOL redraw): the
    // position now.
    let s = state.clone();
    registry.register(
        SCROLL_INFO,
        Evidence::Documented,
        DLLS,
        "SetScrollInfo",
        4,
        move |call| {
            let Some((hwnd, which)) = check(&s, call) else {
                return;
            };
            match apply_info(&s, hwnd, which, call.u64(2)) {
                Some((pos, mask)) => {
                    if call.u64(3) as u32 != 0 {
                        paint::invalidate(&s, hwnd);
                    }
                    // A window's own bar is shown, hidden and redrawn to match.
                    if let Err(code) = super::winbars::update(
                        &s,
                        hwnd,
                        which as u32,
                        mask & SIF_DISABLENOSCROLL != 0,
                    ) {
                        return call.request_exit(code);
                    }
                    call.set_return_u64(pos as u32 as u64);
                }
                None => fail(&s, call, 0, ERROR_NOACCESS),
            }
        },
    );

    // BOOL GetScrollInfo(HWND, int nBar, LPSCROLLINFO)
    let s = state.clone();
    registry.register(
        SCROLL_INFO,
        Evidence::Documented,
        DLLS,
        "GetScrollInfo",
        3,
        move |call| {
            let Some((hwnd, which)) = check(&s, call) else {
                return;
            };
            if write_info(&s, hwnd, which, call.u64(2)) {
                call.set_return_u64(1);
            } else {
                fail(&s, call, 0, ERROR_NOACCESS);
            }
        },
    );

    // int SetScrollPos(HWND, int nBar, int pos, BOOL redraw): the previous
    // position. int GetScrollPos(HWND, int nBar).
    let s = state.clone();
    registry.register(
        SCROLL_INFO,
        Evidence::Documented,
        DLLS,
        "SetScrollPos",
        4,
        move |call| {
            let Some((hwnd, which)) = check(&s, call) else {
                return;
            };
            let mut bar = bar_of(&s, hwnd, which);
            let before = bar.pos;
            bar.pos = bar.clamp(call.u64(2) as i32);
            set_bar(&s, hwnd, which, bar);
            if call.u64(3) as u32 != 0 {
                paint::invalidate(&s, hwnd);
            }
            super::winbars::refresh(&s, hwnd);
            call.set_return_u64(before as u32 as u64);
        },
    );
    let s = state.clone();
    registry.register(
        SCROLL_INFO,
        Evidence::Documented,
        DLLS,
        "GetScrollPos",
        2,
        move |call| {
            let Some((hwnd, which)) = check(&s, call) else {
                return;
            };
            call.set_return_u64(bar_of(&s, hwnd, which).pos as u32 as u64);
        },
    );

    // BOOL SetScrollRange(HWND, int nBar, int min, int max, BOOL redraw)
    // BOOL GetScrollRange(HWND, int nBar, LPINT min, LPINT max)
    let s = state.clone();
    registry.register(
        SCROLL_INFO,
        Evidence::Documented,
        DLLS,
        "SetScrollRange",
        5,
        move |call| {
            let Some((hwnd, which)) = check(&s, call) else {
                return;
            };
            let mut bar = bar_of(&s, hwnd, which);
            bar.min = call.u64(2) as i32;
            bar.max = (call.u64(3) as i32).max(bar.min);
            bar.pos = bar.clamp(bar.pos);
            set_bar(&s, hwnd, which, bar);
            if call.u64(4) as u32 != 0 {
                paint::invalidate(&s, hwnd);
            }
            if let Err(code) = super::winbars::update(&s, hwnd, which as u32, false) {
                return call.request_exit(code);
            }
            call.set_return_u64(1);
        },
    );
    let s = state.clone();
    registry.register(
        SCROLL_INFO,
        Evidence::Documented,
        DLLS,
        "GetScrollRange",
        4,
        move |call| {
            let Some((hwnd, which)) = check(&s, call) else {
                return;
            };
            let bar = bar_of(&s, hwnd, which);
            for (ptr, value) in [(call.u64(2), bar.min), (call.u64(3), bar.max)] {
                if ptr != 0 && s.host.write(ptr as usize, &value.to_le_bytes()).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
            }
            call.set_return_u64(1);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(min: i32, max: i32, page: u32, pos: i32) -> Bar {
        Bar {
            min,
            max,
            page,
            pos,
        }
    }

    #[test]
    fn the_largest_position_leaves_room_for_the_page() {
        assert_eq!(bar(0, 99, 10, 0).max_pos(), 90);
        assert_eq!(bar(0, 99, 0, 0).max_pos(), 99);
        assert_eq!(
            bar(0, 5, 20, 0).max_pos(),
            0,
            "a page bigger than the range"
        );
        assert_eq!(bar(0, 99, 10, 0).clamp(500), 90);
        assert_eq!(bar(10, 99, 10, 0).clamp(-5), 10);
        assert!(bar(0, 99, 10, 0).scrollable() && !bar(0, 5, 20, 0).scrollable());
    }

    #[test]
    fn a_vertical_bar_is_arrows_a_track_and_a_thumb() {
        let b = bar(0, 99, 10, 0);
        let g = geometry(16, 116, true, &b, 0);
        assert_eq!(g.arrow_a, Rect::new(0, 0, 16, 16));
        assert_eq!(g.arrow_b, Rect::new(0, 100, 16, 116));
        assert_eq!(g.track, Rect::new(0, 16, 16, 100));
        // The page is a tenth of the range: a tenth of the 84-pixel track.
        assert_eq!(g.thumb, Some(Rect::new(0, 16, 16, 16 + 16)));
        let last = geometry(16, 116, true, &b, 90);
        assert_eq!(
            last.thumb.map(|t| t.bottom),
            Some(100),
            "the thumb ends at the track's end"
        );
        let flat = geometry(16, 116, true, &bar(0, 5, 20, 0), 0);
        assert_eq!(flat.thumb, None, "nothing to scroll: no thumb");
    }

    #[test]
    fn a_horizontal_bar_is_the_same_turned_round() {
        let g = geometry(116, 16, false, &bar(0, 99, 50, 0), 0);
        assert_eq!(g.arrow_a, Rect::new(0, 0, 16, 16));
        assert_eq!(g.thumb, Some(Rect::new(16, 0, 16 + 42, 16)));
    }

    #[test]
    fn clicks_land_on_the_part_they_hit() {
        let b = bar(0, 99, 10, 45);
        let g = geometry(16, 116, true, &b, 45);
        let thumb = g.thumb.expect("a thumb");
        assert_eq!(g.hit(5, 3), Part::ArrowA);
        assert_eq!(g.hit(5, 110), Part::ArrowB);
        assert_eq!(g.hit(5, thumb.top + 1), Part::Thumb);
        assert_eq!(g.hit(5, thumb.top - 1), Part::PageA);
        assert_eq!(g.hit(5, thumb.bottom), Part::PageB);
        assert_eq!(g.hit(50, 50), Part::None);
    }

    #[test]
    fn dragging_the_thumb_maps_back_to_a_position() {
        let b = bar(0, 99, 10, 0);
        let g = geometry(16, 116, true, &b, 0);
        assert_eq!(g.pos_at(&b, 0), 0, "before the track: the start");
        assert_eq!(g.pos_at(&b, 16), 0);
        assert_eq!(g.pos_at(&b, 84), 90, "as far as it goes: the largest");
        assert_eq!(g.pos_at(&b, 1000), 90);
        let half = g.pos_at(&b, 16 + (84 - 16) / 2);
        assert!((44..=46).contains(&half), "halfway is about {half}");
    }
}
