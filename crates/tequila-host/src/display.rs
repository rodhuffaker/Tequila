//! Displays: where a top-level window's pixels go.
//!
//! Tequila draws every window itself, in software, into its own BGRA8
//! buffers; a display host only shows finished frames. That keeps
//! rendering deterministic and identical across hosts (the headless
//! backend and a real Linux one produce the same pixels), and it keeps
//! Windows' USER semantics out of any window system's hands: a host
//! surface is only a place to put pixels, never a window in the Windows
//! sense.
//!
//! One surface is one top-level window's client area. The host is free to
//! frame it with its own decorations; Windows' non-client area (caption,
//! borders) is modeled by `tequila-window`, not drawn here.
//!
//! Only what a real requirement has produced is defined: creating,
//! moving, resizing, titling, showing and destroying surfaces, presenting
//! frames, and the few things a user does to a surface that the program
//! must hear about ([`DisplayEvent`]). Input arrives with the backend work
//! that needs it.

use std::fmt;
use std::sync::Arc;

/// A host surface, as a display host numbers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SurfaceId(pub u64);

/// A surface-local rectangle as `(left, top, right, bottom)`, with an
/// inclusive left/top and exclusive right/bottom edge.
pub type SurfaceRect = (i32, i32, i32, i32);

/// What a new surface starts as. `x`/`y` are the requested screen position
/// of its top-left corner; a host may place it elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceSpec {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub title: String,
    /// Existing display surface that owns this popup or dialog, if any.
    pub owner: Option<SurfaceId>,
    pub visible: bool,
    /// Whether the host should draw its normal window frame around this
    /// surface. Layered Win32 popups supply their own shape and frame.
    pub decorations: bool,
    /// Whether transparent pixels in presented frames reveal the desktop.
    pub transparent: bool,
    /// Whether the host may give this surface the input focus when it maps.
    /// False for a window the guest shows without activating it (e.g. a
    /// `WS_EX_NOACTIVATE` combo-box dropdown or menu): taking the host focus
    /// would make the owner form lose activation and tear the popup down.
    pub active: bool,
}

/// A frame to present: `height` rows of `width` pixels, each 4 bytes in
/// B, G, R, A order, rows `width * 4` bytes apart with no padding.
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub pixels: &'a [u8],
}

/// Something that happened to a surface on the host's side, which the
/// program that owns it must be told about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayEvent {
    /// The user asked to close it (the window manager's close button).
    CloseRequested,
    /// It is now this size (the user resized it, or the host did).
    Resized { width: u32, height: u32 },
    /// Its top-left corner is now here, in screen coordinates.
    Moved { x: i32, y: i32 },
    /// It gained or lost the keyboard focus (became, or stopped being, the
    /// window the user is working in).
    Focus { focused: bool },
    /// A key went down or up while it had the focus. `scancode` is the PC
    /// keyboard's (set 1) scan code, with `0x100` added for the keys whose
    /// code is `E0`-prefixed ("extended"), or 0 if unknown. `text` is what
    /// the key types under the user's keyboard layout, if anything.
    Key {
        key: Key,
        scancode: u32,
        pressed: bool,
        text: Option<char>,
    },
    /// The pointer is now at (`x`, `y`), relative to the surface's top-left
    /// corner (possibly outside it, while a button is held).
    PointerMoved { x: i32, y: i32 },
    /// A pointer button went down or up, where the pointer last was.
    PointerButton {
        button: PointerButton,
        pressed: bool,
    },
    /// The wheel turned: 120 per notch, positive away from the user.
    Wheel { delta: i32 },
}

/// A key, named for what it is on a US PC keyboard, not for any operating
/// system's key codes. Keys this list does not name are `Other`, known only
/// by their scan code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// `A` to `Z`.
    Letter(char),
    /// `0` to `9` on the main keyboard.
    Digit(u8),
    /// `0` to `9` on the numeric keypad.
    Numpad(u8),
    /// F1 to F24.
    Function(u8),
    Enter,
    Escape,
    Backspace,
    Tab,
    Space,
    Left,
    Up,
    Right,
    Down,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    CapsLock,
    Shift,
    Control,
    Alt,
    Semicolon,
    Equal,
    Comma,
    Minus,
    Period,
    Slash,
    Backquote,
    BracketLeft,
    Backslash,
    BracketRight,
    Quote,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// Where a display host delivers [`DisplayEvent`]s. It may be called from
/// any thread, including one of the host's own, and must not block.
pub type EventHandler = Arc<dyn Fn(SurfaceId, DisplayEvent) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayError {
    /// No surface has that id (never created, or destroyed).
    NoSuchSurface,
    /// A frame's size does not match its pixel data.
    BadFrame,
    /// The host could not do it.
    Host(String),
}

impl fmt::Display for DisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DisplayError::NoSuchSurface => write!(f, "no such surface"),
            DisplayError::BadFrame => write!(f, "frame size does not match its pixels"),
            DisplayError::Host(e) => write!(f, "display host: {e}"),
        }
    }
}

impl std::error::Error for DisplayError {}

/// A display host. Every method may be called from any guest thread.
pub trait DisplayHost: Send + Sync {
    /// The screen's size in pixels: what `GetSystemMetrics(SM_CXSCREEN)`
    /// and friends report, and what default window sizes derive from.
    fn screen_size(&self) -> (u32, u32);

    /// The host's real DPI: what `GetDeviceCaps`'s `LOGPIXELSX`/`LOGPIXELSY`
    /// and friends report. A DPI-aware guest scales its own UI and font
    /// metrics by `dpi() / 96`; Tequila's own rendering assumes the same
    /// ratio everywhere a size is derived from DPI. Defaults to 96 (no
    /// scaling) — every backend but a real HiDPI-aware desktop one should
    /// keep this default.
    fn dpi(&self) -> u32 {
        96
    }

    fn create_surface(&self, spec: &SurfaceSpec) -> Result<SurfaceId, DisplayError>;

    /// Destroying a surface that does not exist is not an error: it may
    /// already be gone on the host's side.
    fn destroy_surface(&self, id: SurfaceId);

    /// Changes a surface's size. What it shows until the next frame is
    /// presented is up to the host.
    fn resize_surface(&self, id: SurfaceId, width: u32, height: u32) -> Result<(), DisplayError>;

    fn set_title(&self, id: SurfaceId, title: &str) -> Result<(), DisplayError>;

    fn set_visible(&self, id: SurfaceId, visible: bool) -> Result<(), DisplayError>;

    /// Moves a surface's top-left corner to (`x`, `y`) on the screen. A
    /// host may place it elsewhere; if it does, it reports where with
    /// [`DisplayEvent::Moved`].
    fn move_surface(&self, id: SurfaceId, x: i32, y: i32) -> Result<(), DisplayError>;

    /// Asks for the surface to get the keyboard focus. The host decides;
    /// if it grants it, it reports [`DisplayEvent::Focus`].
    fn focus_surface(&self, id: SurfaceId) -> Result<(), DisplayError>;

    /// Applies the guest window's visible region. `None` restores the full
    /// rectangular surface; an empty vector hides it entirely.
    fn set_surface_region(
        &self,
        _id: SurfaceId,
        _region: Option<Vec<SurfaceRect>>,
    ) -> Result<(), DisplayError> {
        Ok(())
    }

    /// Where to deliver [`DisplayEvent`]s from now on, replacing any
    /// handler set before. A host may also report changes the program
    /// asked for itself (a resize it requested, say), so the handler must
    /// treat an event that changes nothing as nothing.
    fn set_event_handler(&self, handler: EventHandler);

    /// Shows `frame` on the surface. The frame's size is the surface's
    /// size from Tequila's side; a host whose surface is momentarily
    /// another size scales or crops as it sees fit.
    fn present(&self, id: SurfaceId, frame: Frame<'_>) -> Result<(), DisplayError>;

    /// Shows an owned ARGB pixel buffer. Backends can override this to move
    /// the buffer to their display thread without converting it to bytes or
    /// copying it again. The default adapts it to [`Frame`].
    fn present_pixels(
        &self,
        id: SurfaceId,
        width: u32,
        height: u32,
        pixels: Vec<u32>,
    ) -> Result<(), DisplayError> {
        if pixels.len() != width as usize * height as usize {
            return Err(DisplayError::BadFrame);
        }
        let mut bytes = Vec::with_capacity(pixels.len() * 4);
        for pixel in pixels {
            bytes.extend_from_slice(&pixel.to_le_bytes());
        }
        self.present(
            id,
            Frame {
                width,
                height,
                pixels: &bytes,
            },
        )
    }

    /// Returns a frame allocation that the display no longer needs, when one
    /// is available. Renderers can refill it to avoid allocating a full-size
    /// pixel buffer for every frame.
    fn take_recycled_pixels(&self, _len: usize) -> Option<Vec<u32>> {
        None
    }
}
