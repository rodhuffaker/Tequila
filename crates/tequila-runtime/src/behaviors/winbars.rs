//! The scroll bars of ordinary windows (TQ52): `WS_VSCROLL` and
//! `WS_HSCROLL`, `SetScrollInfo` and its relatives on `SB_HORZ` and
//! `SB_VERT`, `ShowScrollBar`.
//!
//! A scroll bar is part of a window's non-client area: it takes 16 pixels
//! from the right of the client area (a vertical bar) or the bottom (a
//! horizontal one), so `GetClientRect`, `AdjustWindowRect` and everything
//! that follows from a client size already account for it
//! (`tequila_window::metrics::insets`). Nothing draws it into the window's
//! own bitmap: like the menu bar it is drawn onto the frame as it is
//! presented ([`compose`]), from the range, page and position the program
//! last set, so the program's painting never has to know about it. A
//! top-level window's surface is its client area plus its bars.
//!
//! Using one with the mouse is done before the program sees the mouse
//! ([`route`]): a press on an arrow, on the track or on the thumb, and what
//! follows until the button comes up, is turned into `WM_HSCROLL` and
//! `WM_VSCROLL` messages for the window (`SB_LINEUP` and its relatives, and
//! `SB_THUMBTRACK` while a thumb is dragged), and the program's mouse
//! messages do not see it. As in Windows, the bar does not move itself: the
//! program answers with `SetScrollInfo`, except that a thumb follows the
//! mouse, for the drawing, until it is let go.
//!
//! A bar is shown while its style bit is set, and `SetScrollInfo`,
//! `SetScrollPos` and `SetScrollRange` set and clear the bit as Windows'
//! do: a bar with nothing to scroll is hidden (unless `SIF_DISABLENOSCROLL`
//! says to keep it, disabled), and one that has something to scroll is
//! shown, even on a window that was made without one. Showing or hiding a
//! bar changes the client area, so the window gets a `WM_SIZE`.

use std::sync::Arc;

use tequila_gdi::{Bitmap, Rect};
use tequila_host::Host;
use tequila_window::{metrics, Message, WindowSystem};

use super::controls::{color, Drawing, COLOR_BTNFACE};
use super::place;
use super::scrollbar::{geometry, paint_bar, Bar, Drag, Part, SB_CTL, SB_HORZ, SB_VERT, THICKNESS};
use super::state::ProcessState;
use super::window::fail;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const SCROLL_SHOW: &str = "SCROLL.SHOW";

const DLLS: &[&str] = &["user32.dll"];

const WM_HSCROLL: u32 = 0x0114;
const WM_VSCROLL: u32 = 0x0115;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_MOUSEMOVE: u32 = 0x0200;

const SB_LINEUP: u64 = 0;
const SB_LINEDOWN: u64 = 1;
const SB_PAGEUP: u64 = 2;
const SB_PAGEDOWN: u64 = 3;
const SB_THUMBPOSITION: u64 = 4;
const SB_THUMBTRACK: u64 = 5;
const SB_ENDSCROLL: u64 = 8;
const SB_BOTH: u32 = 3;

const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;

type State<'h, H> = ProcessState<'h, H>;

/// Where a window's scroll bars are, in its client coordinates: outside the
/// client area, to the right and below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rects {
    pub vertical: Option<Rect>,
    pub horizontal: Option<Rect>,
    /// The square where the two meet, when both are showing.
    pub corner: Option<Rect>,
}

pub(super) fn rects(client_width: i32, client_height: i32, style: u32) -> Rects {
    let vertical = style & metrics::WS_VSCROLL != 0;
    let horizontal = style & metrics::WS_HSCROLL != 0;
    Rects {
        vertical: vertical
            .then(|| Rect::new(client_width, 0, client_width + THICKNESS, client_height)),
        horizontal: horizontal
            .then(|| Rect::new(0, client_height, client_width, client_height + THICKNESS)),
        corner: (vertical && horizontal).then(|| {
            Rect::new(
                client_width,
                client_height,
                client_width + THICKNESS,
                client_height + THICKNESS,
            )
        }),
    }
}

/// How much a window's bars add to its client area's width and height.
pub(super) fn extra_of(style: u32) -> (i32, i32) {
    (
        if style & metrics::WS_VSCROLL != 0 {
            THICKNESS
        } else {
            0
        },
        if style & metrics::WS_HSCROLL != 0 {
            THICKNESS
        } else {
            0
        },
    )
}

/// The extra width and height of `hwnd`'s surface for its own bars.
pub(super) fn extra<H: Host>(state: &State<'_, H>, hwnd: u64) -> (u32, u32) {
    let style = state
        .windows
        .lock()
        .expect("windows mutex")
        .window(hwnd)
        .map_or(0, |w| w.style);
    let (w, h) = extra_of(style);
    (w as u32, h as u32)
}

// ---- drawing ------------------------------------------------------------------------------

/// Whether composition will add scroll bars outside the client bitmap. Used
/// by the complete-frame fast path before it reuses the client's hash.
pub(super) fn has_present_overlay<H: Host>(state: &State<'_, H>, top: u64) -> bool {
    let ws = state.windows.lock().expect("windows mutex");
    std::iter::once(top).chain(ws.descendants(top)).any(|hwnd| {
        ws.window(hwnd).is_some_and(|window| {
            window.style & (metrics::WS_VSCROLL | metrics::WS_HSCROLL) != 0
                && ws.is_visible(hwnd)
                && ws.client_rect(hwnd).is_some()
        })
    })
}

/// Draws on the frame being presented.
struct FrameCanvas<'a> {
    bitmap: std::cell::RefCell<&'a mut Bitmap>,
    clip: Rect,
}

impl Drawing for FrameCanvas<'_> {
    fn fill(&self, rect: &Rect, colorref: u32) {
        self.bitmap
            .borrow_mut()
            .fill(rect, &self.clip, tequila_gdi::pixel_of(colorref));
    }
    fn frame(&self, rect: &Rect, colorref: u32) {
        let (l, t, r, b) = (rect.left, rect.top, rect.right, rect.bottom);
        for edge in [
            Rect::new(l, t, r, t + 1),
            Rect::new(l, b - 1, r, b),
            Rect::new(l, t, l + 1, b),
            Rect::new(r - 1, t, r, b),
        ] {
            self.fill(&edge, colorref);
        }
    }
}

/// What is needed to draw one window's bars.
struct Item {
    origin: (i32, i32),
    client: (i32, i32),
    style: u32,
    bars: [Bar; 3],
    drag: Option<(usize, Drag)>,
    held: Option<(usize, Part)>,
    enabled: bool,
}

/// Draws the scroll bars of `top` and of every visible window under it onto
/// `client`, the bitmap of `top`'s client area, which grows by the room
/// `top`'s own bars need.
pub(super) fn compose<H: Host>(state: &State<'_, H>, top: u64, client: Bitmap) -> Bitmap {
    let windows: Vec<(u64, (i32, i32), (i32, i32), u32, bool)> = {
        let ws = state.windows.lock().expect("windows mutex");
        let mut all = vec![top];
        all.extend(ws.descendants(top));
        all.into_iter()
            .filter_map(|h| {
                let w = ws.window(h)?;
                if w.style & (metrics::WS_VSCROLL | metrics::WS_HSCROLL) == 0 || !ws.is_visible(h) {
                    return None;
                }
                let c = ws.client_rect(h)?;
                let origin = if h == top {
                    (0, 0)
                } else {
                    ws.offset_in_top_level(h)?
                };
                Some((
                    h,
                    origin,
                    (c.width(), c.height()),
                    w.style,
                    ws.is_enabled(h),
                ))
            })
            .collect()
    };
    if windows.is_empty() {
        return client;
    }
    let items: Vec<Item> = {
        let controls = state.controls.lock().expect("controls mutex");
        windows
            .into_iter()
            .map(|(h, origin, client, style, enabled)| {
                let c = controls.get(&h);
                Item {
                    origin,
                    client,
                    style,
                    bars: c.map_or_else(Default::default, |c| c.bars),
                    drag: c.and_then(|c| c.nc_drag),
                    held: c.and_then(|c| c.nc_held),
                    enabled,
                }
            })
            .collect()
    };
    let (ew, eh) = extra_of(
        state
            .windows
            .lock()
            .expect("windows mutex")
            .window(top)
            .map_or(0, |w| w.style),
    );
    let mut frame = client;
    let (width, height) = (frame.width() as i32 + ew, frame.height() as i32 + eh);
    if (ew, eh) != (0, 0) {
        frame.resize(width as u32, height as u32, 0xFFF0_F0F0);
    }
    let clip = frame.bounds();
    let canvas = FrameCanvas {
        bitmap: std::cell::RefCell::new(&mut frame),
        clip,
    };
    for item in &items {
        let r = rects(item.client.0, item.client.1, item.style);
        let shift = |r: &Rect| r.offset(item.origin.0, item.origin.1);
        for (rect, which, vertical) in [(r.vertical, SB_VERT, true), (r.horizontal, SB_HORZ, false)]
        {
            let Some(rect) = rect else {
                continue;
            };
            let bar = item.bars[which as usize];
            let thumb = item
                .drag
                .filter(|(w, _)| *w == which as usize)
                .map_or(bar.pos, |(_, d)| d.pos);
            let held = item
                .held
                .filter(|(w, _)| *w == which as usize)
                .map_or(Part::None, |(_, p)| p);
            let at = shift(&rect);
            paint_bar(
                &canvas,
                (at.left, at.top),
                (rect.width(), rect.height()),
                vertical,
                &bar,
                thumb,
                held,
                !item.enabled || !bar.scrollable(),
            );
        }
        if let Some(corner) = r.corner {
            canvas.fill(&shift(&corner), color(COLOR_BTNFACE));
        }
    }
    drop(canvas);
    frame
}

// ---- the mouse ---------------------------------------------------------------------------------

/// What [`route`] did with a mouse event.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Route {
    /// Not the scroll bars': deliver it as usual.
    Pass,
    /// Taken; `redraw` if a bar looks different and must be presented again.
    Taken { redraw: bool },
}

/// Which bar `(x, y)`, a point in `target`'s client coordinates, is on, and
/// where in it.
fn bar_at(style: u32, client: (i32, i32), x: i32, y: i32) -> Option<(usize, Rect, bool)> {
    let r = rects(client.0, client.1, style);
    let inside = |r: &Rect| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    if let Some(v) = r.vertical.filter(inside) {
        return Some((SB_VERT as usize, v, true));
    }
    if let Some(h) = r.horizontal.filter(inside) {
        return Some((SB_HORZ as usize, h, false));
    }
    None
}

/// Tells `hwnd` what the user did to its scroll bar `which`.
pub(super) fn scroll_message(
    ws: &mut WindowSystem,
    hwnd: u64,
    which: usize,
    code: u64,
    pos: i32,
    time: u32,
) {
    let Some(owner) = ws.window(hwnd).map(|w| w.thread) else {
        return;
    };
    let message = if which == SB_VERT as usize {
        WM_VSCROLL
    } else {
        WM_HSCROLL
    };
    ws.post_input(
        owner,
        Message {
            hwnd,
            message,
            wparam: code | (u64::from(pos as u16) << 16),
            lparam: 0,
            time,
            pt: ws.input.cursor,
        },
    );
}

/// Takes a mouse event for a window's scroll bar, if it is one: `message`
/// is `WM_LBUTTONDOWN`, `WM_LBUTTONUP` or `WM_MOUSEMOVE`, and the cursor is
/// already where the event puts it. Called with the window system locked,
/// as mouse events are routed.
///
/// Any `WM_VSCROLL`/`WM_HSCROLL` this triggers is collected into `pending`
/// (`hwnd, which, code, pos`) rather than posted here: posting needs the
/// dispatcher lock taken *before* `windows mutex`, the reverse of the
/// order `ws` is already held under by the caller that is routing this
/// event, so the caller posts `pending` itself only after dropping `ws`.
pub(super) fn route<H: Host>(
    state: &State<'_, H>,
    ws: &mut WindowSystem,
    top: u64,
    message: u32,
    _time: u32,
    pending: &mut Vec<(u64, usize, u64, i32)>,
) -> Route {
    let (cx, cy) = ws.input.cursor;
    let tracking = *state.nc_scroll.lock().expect("nc scroll mutex");
    // A bar is being used: everything belongs to it until the button is up.
    if let Some((hwnd, which)) = tracking {
        let Some(style) = ws.window(hwnd).map(|w| w.style) else {
            *state.nc_scroll.lock().expect("nc scroll mutex") = None;
            return Route::Pass;
        };
        let (Some(c), Some((ox, oy))) = (ws.client_rect(hwnd), ws.client_origin(hwnd)) else {
            return Route::Pass;
        };
        let client = (c.width(), c.height());
        let rect = {
            let r = rects(client.0, client.1, style);
            if which == SB_VERT as usize {
                r.vertical
            } else {
                r.horizontal
            }
        };
        let vertical = which == SB_VERT as usize;
        let mut controls = state.controls.lock().expect("controls mutex");
        let control = controls.entry(hwnd).or_default();
        match message {
            WM_MOUSEMOVE => {
                let (Some(drag), Some(rect)) = (
                    control.nc_drag.filter(|(w, _)| *w == which).map(|(_, d)| d),
                    rect,
                ) else {
                    return Route::Taken { redraw: false };
                };
                let bar = control.bars[which];
                let g = geometry(rect.width(), rect.height(), vertical, &bar, bar.pos);
                let along = if vertical { cy - oy } else { cx - ox };
                let pos = g.pos_at(&bar, along - drag.grab);
                if pos == drag.pos {
                    return Route::Taken { redraw: false };
                }
                control.nc_drag = Some((which, Drag { pos, ..drag }));
                drop(controls);
                pending.push((hwnd, which, SB_THUMBTRACK, pos));
                Route::Taken { redraw: true }
            }
            WM_LBUTTONUP => {
                let drag = control.nc_drag.take();
                control.nc_held = None;
                drop(controls);
                *state.nc_scroll.lock().expect("nc scroll mutex") = None;
                if let Some((_, d)) = drag {
                    pending.push((hwnd, which, SB_THUMBPOSITION, d.pos));
                }
                pending.push((hwnd, which, SB_ENDSCROLL, 0));
                Route::Taken { redraw: true }
            }
            _ => Route::Taken { redraw: false },
        }
    } else if message == WM_LBUTTONDOWN {
        let target = if ws.input.capture != 0 {
            ws.input.capture
        } else {
            ws.window_at(top, cx, cy)
        };
        let (Some(w), Some(c), Some((ox, oy))) = (
            ws.window(target),
            ws.client_rect(target),
            ws.client_origin(target),
        ) else {
            return Route::Pass;
        };
        let (style, client) = (w.style, (c.width(), c.height()));
        let Some((which, rect, vertical)) = bar_at(style, client, cx - ox, cy - oy) else {
            return Route::Pass;
        };
        if !ws.is_enabled(target) {
            return Route::Taken { redraw: false };
        }
        let mut controls = state.controls.lock().expect("controls mutex");
        let control = controls.entry(target).or_default();
        let bar = control.bars[which];
        let g = geometry(rect.width(), rect.height(), vertical, &bar, bar.pos);
        let (px, py) = (cx - ox - rect.left, cy - oy - rect.top);
        let part = g.hit(px, py);
        if part == Part::None {
            return Route::Taken { redraw: false };
        }
        control.nc_held = matches!(part, Part::ArrowA | Part::ArrowB).then_some((which, part));
        control.nc_drag = (part == Part::Thumb).then(|| {
            (
                which,
                Drag {
                    grab: (if vertical { py } else { px }) - g.thumb_start(),
                    pos: bar.pos,
                },
            )
        });
        drop(controls);
        *state.nc_scroll.lock().expect("nc scroll mutex") = Some((target, which));
        let code = match part {
            Part::ArrowA => Some(SB_LINEUP),
            Part::ArrowB => Some(SB_LINEDOWN),
            Part::PageA => Some(SB_PAGEUP),
            Part::PageB => Some(SB_PAGEDOWN),
            _ => None,
        };
        if let Some(code) = code {
            pending.push((target, which, code, 0));
        }
        Route::Taken { redraw: true }
    } else {
        Route::Pass
    }
}

// ---- showing and hiding -------------------------------------------------------------------------

/// The window's client area has changed size (a bar came or went): its
/// surface, if it has one, follows, the program is told with `WM_SIZE`, and
/// everything is painted again.
fn client_changed<H: Host>(state: &State<'_, H>, hwnd: u64) -> Result<(), u64> {
    let (top, size, is_top) = {
        let ws = state.windows.lock().expect("windows mutex");
        let Some(c) = ws.client_rect(hwnd) else {
            return Ok(());
        };
        (
            ws.top_level(hwnd).unwrap_or(hwnd),
            (c.width() as u32, c.height() as u32),
            ws.window(hwnd).is_some_and(|w| w.parent == 0),
        )
    };
    if is_top {
        super::paint::resize_surface(state, hwnd, size.0, size.1, false);
    }
    super::paint::invalidate(state, hwnd);
    place::send_size(state, hwnd)?;
    super::paint::invalidate_presentation(state, top);
    super::paint::present(state, top);
    Ok(())
}

/// Something about a window's bars (a position) changed that does not show
/// or hide one: present the frame again.
pub(super) fn refresh<H: Host>(state: &State<'_, H>, hwnd: u64) {
    let top = state.windows.lock().expect("windows mutex").top_level(hwnd);
    if let Some(top) = top {
        super::paint::invalidate_presentation(state, top);
        super::paint::present(state, top);
    }
}

/// A window's bar `which` (`SB_HORZ` or `SB_VERT`) has a new range, page or
/// position: it is shown if there is something to scroll (or
/// `keep_when_empty`), hidden if not, and presented again.
pub(super) fn update<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    which: u32,
    keep_when_empty: bool,
) -> Result<(), u64> {
    if which != SB_HORZ && which != SB_VERT {
        return Ok(());
    }
    let scrollable = state
        .controls
        .lock()
        .expect("controls mutex")
        .get(&hwnd)
        .is_some_and(|c| c.bars[which as usize].scrollable());
    let flag = if which == SB_VERT {
        metrics::WS_VSCROLL
    } else {
        metrics::WS_HSCROLL
    };
    let want = scrollable || keep_when_empty;
    let (toggled, top) = {
        let mut ws = state.windows.lock().expect("windows mutex");
        let toggled = ws.window_mut(hwnd).is_some_and(|w| {
            let has = w.style & flag != 0;
            if has != want {
                w.style ^= flag;
            }
            has != want
        });
        (toggled, ws.top_level(hwnd))
    };
    if toggled {
        client_changed(state, hwnd)
    } else {
        if let Some(top) = top {
            super::paint::invalidate_presentation(state, top);
            super::paint::present(state, top);
        }
        Ok(())
    }
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // BOOL ShowScrollBar(HWND, int wBar, BOOL bShow): shows or hides a bar
    // (both for SB_BOTH); the window's client area changes with it.
    let s = state.clone();
    registry.register(
        SCROLL_SHOW,
        Evidence::Documented,
        DLLS,
        "ShowScrollBar",
        3,
        move |call| {
            let (hwnd, bar, show) = (call.u64(0), call.u64(1) as u32, call.u64(2) as u32 != 0);
            if !s.windows.lock().expect("windows mutex").is_window(hwnd) {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            }
            if bar == SB_CTL {
                super::window::show(&s, hwnd, show); // a scroll bar control is a window
                return call.set_return_u64(1);
            }
            let flags = match bar {
                SB_HORZ => metrics::WS_HSCROLL,
                SB_VERT => metrics::WS_VSCROLL,
                SB_BOTH => metrics::WS_HSCROLL | metrics::WS_VSCROLL,
                _ => return fail(&s, call, 0, 87),
            };
            let changed = {
                let mut ws = s.windows.lock().expect("windows mutex");
                ws.window_mut(hwnd).is_some_and(|w| {
                    let before = w.style;
                    if show {
                        w.style |= flags;
                    } else {
                        w.style &= !flags;
                    }
                    before != w.style
                })
            };
            if changed {
                if let Err(code) = client_changed(&s, hwnd) {
                    return call.request_exit(code);
                }
            }
            call.set_return_u64(1);
        },
    );

    // BOOL EnableScrollBar(HWND, UINT wSBflags, UINT wArrows): accepted; the
    // arrows are not drawn disabled separately.
    let s = state.clone();
    registry.register(
        SCROLL_SHOW,
        Evidence::Inferred,
        DLLS,
        "EnableScrollBar",
        3,
        move |call| {
            if !s
                .windows
                .lock()
                .expect("windows mutex")
                .is_window(call.u64(0))
            {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            }
            call.set_return_u64(1);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_are_outside_the_client_area() {
        let none = rects(100, 80, 0);
        assert_eq!(
            (none.vertical, none.horizontal, none.corner),
            (None, None, None)
        );
        let v = rects(100, 80, metrics::WS_VSCROLL);
        assert_eq!(v.vertical, Some(Rect::new(100, 0, 116, 80)));
        assert_eq!(v.horizontal, None);
        let both = rects(100, 80, metrics::WS_VSCROLL | metrics::WS_HSCROLL);
        assert_eq!(both.horizontal, Some(Rect::new(0, 80, 100, 96)));
        assert_eq!(both.corner, Some(Rect::new(100, 80, 116, 96)));
        assert_eq!(extra_of(metrics::WS_HSCROLL), (0, 16));
        assert_eq!(
            extra_of(metrics::WS_VSCROLL | metrics::WS_HSCROLL),
            (16, 16)
        );
    }

    #[test]
    fn a_point_is_on_at_most_one_bar() {
        let style = metrics::WS_VSCROLL | metrics::WS_HSCROLL;
        assert_eq!(
            bar_at(style, (100, 80), 105, 10).map(|b| b.0),
            Some(SB_VERT as usize)
        );
        assert_eq!(
            bar_at(style, (100, 80), 10, 85).map(|b| b.0),
            Some(SB_HORZ as usize)
        );
        assert!(
            bar_at(style, (100, 80), 105, 85).is_none(),
            "the corner is no bar"
        );
        assert!(
            bar_at(style, (100, 80), 50, 40).is_none(),
            "the client area"
        );
        assert!(bar_at(0, (100, 80), 105, 10).is_none());
    }
}
