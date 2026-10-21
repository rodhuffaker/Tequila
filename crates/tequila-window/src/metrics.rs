//! Window geometry the way Windows computes it: the non-client area a style
//! implies, and the default size and position `CW_USEDEFAULT` stands for.
//! Values are Windows 10's at 96 DPI (INFERRED; see
//! docs/BEHAVIOR_LEDGER.md).

use tequila_gdi::Rect;

pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_CHILD: u32 = 0x4000_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_DISABLED: u32 = 0x0800_0000;
pub const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
pub const WS_CLIPCHILDREN: u32 = 0x0200_0000;
pub const WS_CAPTION: u32 = 0x00C0_0000;
pub const WS_VSCROLL: u32 = 0x0020_0000;
pub const WS_HSCROLL: u32 = 0x0010_0000;
pub const WS_BORDER: u32 = 0x0080_0000;
pub const WS_DLGFRAME: u32 = 0x0040_0000;
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;

/// Class styles: repaint all of a window when its width / height changes.
pub const CS_VREDRAW: u32 = 0x0001;
pub const CS_HREDRAW: u32 = 0x0002;
/// The window class wants a double-click message after two close presses.
pub const CS_DBLCLKS: u32 = 0x0008;

/// `CW_USEDEFAULT`, as the `int` `CreateWindowEx` receives.
pub const CW_USEDEFAULT: i32 = i32::MIN;

/// `SM_CYCAPTION`.
pub const CAPTION_HEIGHT: i32 = 23;
/// `SM_CXSIZEFRAME` + `SM_CXPADDEDBORDER`: a sizing border's width.
pub const SIZE_FRAME: i32 = 8;
/// `SM_CXFIXEDFRAME`: a dialog frame's width.
pub const FIXED_FRAME: i32 = 3;
/// `SM_CXVSCROLL` and `SM_CYHSCROLL`: a scroll bar's thickness.
pub const SCROLL_BAR: i32 = 16;
/// `SM_CXBORDER`.
pub const BORDER: i32 = 1;
/// `SM_CXEDGE`: `WS_EX_CLIENTEDGE`'s sunken edge.
pub const EDGE: i32 = 2;

/// A 96-dpi constant, scaled to `dpi` (never less than 1 if the constant
/// itself is positive). The same scaling `GetSystemMetricsForDpi` applies.
pub fn at(value: i32, dpi: u32) -> i32 {
    let scaled = value * dpi as i32 / 96;
    if value > 0 {
        scaled.max(1)
    } else {
        scaled
    }
}

/// How far the client area is inset from the window's edges on each side
/// (left, top, right, bottom), for a window of this style at this DPI: what
/// `AdjustWindowRectEx` adds, scaled for `GetSystemMetricsForDpi`. A scroll
/// bar (`WS_VSCROLL`, `WS_HSCROLL`) is part of it.
pub fn insets(style: u32, ex_style: u32, dpi: u32) -> Rect {
    let frame = if style & WS_THICKFRAME != 0 {
        at(SIZE_FRAME, dpi)
    } else if style & WS_DLGFRAME != 0 {
        at(FIXED_FRAME, dpi)
    } else if style & WS_BORDER != 0 {
        at(BORDER, dpi)
    } else {
        0
    };
    let edge = if ex_style & WS_EX_CLIENTEDGE != 0 {
        at(EDGE, dpi)
    } else {
        0
    };
    let caption = if style & WS_CAPTION == WS_CAPTION {
        at(CAPTION_HEIGHT, dpi)
    } else {
        0
    };
    let side = frame + edge;
    // A scroll bar takes room from the client area, on the right for a
    // vertical one and at the bottom for a horizontal one.
    let vertical = if style & WS_VSCROLL != 0 {
        at(SCROLL_BAR, dpi)
    } else {
        0
    };
    let horizontal = if style & WS_HSCROLL != 0 {
        at(SCROLL_BAR, dpi)
    } else {
        0
    };
    Rect::new(side, side + caption, side + vertical, side + horizontal)
}

/// The style a new window really gets: an overlapped window (neither
/// child nor pop-up) always has a caption and clips its siblings, whatever
/// was asked for (documented for `WS_OVERLAPPED`).
pub fn effective_style(style: u32) -> u32 {
    if style & (WS_CHILD | WS_POPUP) == 0 {
        style | WS_CAPTION | WS_CLIPSIBLINGS
    } else {
        style
    }
}

/// Where `CreateWindowEx` puts a window, `CW_USEDEFAULT` resolved.
/// Documented: only an overlapped window takes a default; for a child or
/// pop-up it means zero. The defaults themselves are Tequila's: overlapped
/// windows cascade 26 pixels at a time from (26, 26), and are three
/// quarters of the screen in each direction.
pub fn place(
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    screen: (u32, u32),
    cascade: u32,
) -> Rect {
    let overlapped = style & (WS_CHILD | WS_POPUP) == 0;
    let (x, y) = if x != CW_USEDEFAULT {
        (x, y)
    } else if overlapped {
        let step = 26 * (1 + (cascade % 8) as i32);
        (step, step)
    } else {
        (0, 0)
    };
    let (width, height) = if width != CW_USEDEFAULT {
        (width, height)
    } else if overlapped {
        ((screen.0 * 3 / 4) as i32, (screen.1 * 3 / 4) as i32)
    } else {
        (0, 0)
    };
    Rect::new(
        x,
        y,
        x.saturating_add(width.max(0)),
        y.saturating_add(height.max(0)),
    )
}
