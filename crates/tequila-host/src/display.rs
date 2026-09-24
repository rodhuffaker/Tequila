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
//! resizing, titling, showing and destroying surfaces and presenting
//! frames. Input and host-initiated events arrive with the first backend
//! that has any.

use std::fmt;

/// A host surface, as a display host numbers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SurfaceId(pub u64);

/// What a new surface starts as. `x`/`y` are the requested screen position
/// of its top-left corner; a host may place it elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceSpec {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub title: String,
    pub visible: bool,
}

/// A frame to present: `height` rows of `width` pixels, each 4 bytes in
/// B, G, R, A order, rows `width * 4` bytes apart with no padding.
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub pixels: &'a [u8],
}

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

    fn create_surface(&self, spec: &SurfaceSpec) -> Result<SurfaceId, DisplayError>;

    /// Destroying a surface that does not exist is not an error: it may
    /// already be gone on the host's side.
    fn destroy_surface(&self, id: SurfaceId);

    /// Changes a surface's size. What it shows until the next frame is
    /// presented is up to the host.
    fn resize_surface(&self, id: SurfaceId, width: u32, height: u32) -> Result<(), DisplayError>;

    fn set_title(&self, id: SurfaceId, title: &str) -> Result<(), DisplayError>;

    fn set_visible(&self, id: SurfaceId, visible: bool) -> Result<(), DisplayError>;

    /// Shows `frame` on the surface. The frame's size is the surface's
    /// size from Tequila's side; a host whose surface is momentarily
    /// another size scales or crops as it sees fit.
    fn present(&self, id: SurfaceId, frame: Frame<'_>) -> Result<(), DisplayError>;
}
