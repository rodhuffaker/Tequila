//! tequila-gdi: Tequila's own software rendering (TQ22c/d, Campaign 2).
//!
//! Every window's pixels are drawn here, by Tequila, into a BGRA8
//! [`Bitmap`]: never by a host graphics API. The same program therefore
//! renders the same pixels under every display host, which is what lets a
//! headless run be compared pixel for pixel with a visible one, or with
//! real Windows.
//!
//! This crate holds pixels and the Windows-neutral operations on them
//! (rectangles, fills, hashing) plus the few Windows constants that are
//! really about color ([`sys_color`]). Device contexts, brushes as handles
//! and the Win32 calls are the ABI adapter's (`tequila-runtime`).

mod bitmap;
mod brush;
mod dib;
mod draw;
mod font;
mod rect;
mod region;
mod shapes;

pub use bitmap::Bitmap;
pub use brush::{
    hatch_image, HS_BDIAGONAL, HS_CROSS, HS_DIAGCROSS, HS_FDIAGONAL, HS_HORIZONTAL, HS_VERTICAL,
};
pub use dib::DibInfo;
pub use draw::{glyph, text_extent, Rop, GLYPH_HEIGHT, GLYPH_WIDTH};
pub use font::{layout, Font, LayoutFlags, Line, Metrics};
pub use rect::Rect;
pub use region::{CombineMode, Region};
pub use shapes::{arc_points, ArcKind};

/// A Windows `COLORREF` (`0x00BBGGRR`) as a BGRA8 pixel (`0xAARRGGBB`),
/// opaque.
pub fn pixel_of(colorref: u32) -> u32 {
    let (r, g, b) = (
        colorref & 0xFF,
        (colorref >> 8) & 0xFF,
        (colorref >> 16) & 0xFF,
    );
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

/// Windows 10's default system colors (`GetSysColor`), as `COLORREF`s,
/// indexed by `COLOR_*`. INFERRED: the values of the default "Windows"
/// theme as widely documented; see docs/BEHAVIOR_LEDGER.md.
const SYS_COLORS: [u32; 31] = [
    rgb(0xC8, 0xC8, 0xC8), // COLOR_SCROLLBAR
    rgb(0x00, 0x00, 0x00), // COLOR_BACKGROUND
    rgb(0x99, 0xB4, 0xD1), // COLOR_ACTIVECAPTION
    rgb(0xBF, 0xCD, 0xDB), // COLOR_INACTIVECAPTION
    rgb(0xF0, 0xF0, 0xF0), // COLOR_MENU
    rgb(0xFF, 0xFF, 0xFF), // COLOR_WINDOW
    rgb(0x64, 0x64, 0x64), // COLOR_WINDOWFRAME
    rgb(0x00, 0x00, 0x00), // COLOR_MENUTEXT
    rgb(0x00, 0x00, 0x00), // COLOR_WINDOWTEXT
    rgb(0x00, 0x00, 0x00), // COLOR_CAPTIONTEXT
    rgb(0xB4, 0xB4, 0xB4), // COLOR_ACTIVEBORDER
    rgb(0xF4, 0xF7, 0xFC), // COLOR_INACTIVEBORDER
    rgb(0xAB, 0xAB, 0xAB), // COLOR_APPWORKSPACE
    rgb(0x00, 0x78, 0xD7), // COLOR_HIGHLIGHT
    rgb(0xFF, 0xFF, 0xFF), // COLOR_HIGHLIGHTTEXT
    rgb(0xF0, 0xF0, 0xF0), // COLOR_BTNFACE
    rgb(0xA0, 0xA0, 0xA0), // COLOR_BTNSHADOW
    rgb(0x6D, 0x6D, 0x6D), // COLOR_GRAYTEXT
    rgb(0x00, 0x00, 0x00), // COLOR_BTNTEXT
    rgb(0x00, 0x00, 0x00), // COLOR_INACTIVECAPTIONTEXT
    rgb(0xFF, 0xFF, 0xFF), // COLOR_BTNHIGHLIGHT
    rgb(0x69, 0x69, 0x69), // COLOR_3DDKSHADOW
    rgb(0xE3, 0xE3, 0xE3), // COLOR_3DLIGHT
    rgb(0x00, 0x00, 0x00), // COLOR_INFOTEXT
    rgb(0xFF, 0xFF, 0xE1), // COLOR_INFOBK
    rgb(0x00, 0x00, 0x00), // (unused)
    rgb(0x00, 0x66, 0xCC), // COLOR_HOTLIGHT
    rgb(0xB9, 0xD1, 0xEA), // COLOR_GRADIENTACTIVECAPTION
    rgb(0xD7, 0xE4, 0xF2), // COLOR_GRADIENTINACTIVECAPTION
    rgb(0x33, 0x99, 0xFF), // COLOR_MENUHILIGHT
    rgb(0xF0, 0xF0, 0xF0), // COLOR_MENUBAR
];

/// `RGB(r, g, b)`: a `COLORREF`.
pub const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

/// `GetSysColor(index)`, or `None` for an index Windows does not define.
pub fn sys_color(index: u32) -> Option<u32> {
    SYS_COLORS.get(index as usize).copied()
}

#[cfg(test)]
mod tests;
