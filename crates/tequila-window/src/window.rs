use tequila_gdi::Rect;

use crate::ClassKey;

/// A window's position and size as `CreateWindowEx` asked for them, in the
/// parent's client coordinates (the screen's, for a top-level window).
/// Any of them may be [`crate::CW_USEDEFAULT`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// What `CreateWindowEx` asks for, minus its text (see
/// [`crate::WindowSystem::create_window`]).
#[derive(Debug, Clone, Copy)]
pub struct WindowSpec<'a> {
    pub class: ClassKey<'a>,
    pub style: u32,
    pub ex_style: u32,
    pub placement: Placement,
    pub parent: u64,
    /// The menu handle, or for a child window its identifier.
    pub id: u64,
    pub instance: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub hwnd: u64,
    pub class_atom: u16,
    /// The thread that created it: the one whose queue its messages go to,
    /// and the only one allowed to destroy it.
    pub thread: u32,
    pub parent: u64,
    /// The window that owns this one, for a pop-up made with a parent
    /// (`WS_POPUP` and a non-NULL `hWndParent`): it is not a child, but it
    /// is destroyed with its owner and `GetParent`/`GetWindow(GW_OWNER)`
    /// name it. Zero otherwise.
    pub owner: u64,
    pub style: u32,
    pub ex_style: u32,
    pub text: String,
    pub wndproc: u64,
    /// Whether `wndproc` expects UTF-16 text in messages.
    pub unicode: bool,
    pub user_data: u64,
    pub id: u64,
    pub instance: u64,
    /// `cbWndExtra` bytes, zeroed at creation.
    pub extra: Vec<u8>,
    /// The whole window, non-client area included: in screen coordinates
    /// for a top-level window, in its parent's client coordinates for a
    /// child (`GetWindowRect` converts to the screen's).
    pub rect: Rect,
    /// The part of the client area that needs painting (client
    /// coordinates), kept as one bounding rectangle rather than a true
    /// region (see docs/BEHAVIOR_LEDGER.md). Empty when none does.
    pub update: Rect,
    /// Whether `BeginPaint` must erase the background first.
    pub erase: bool,
    /// Mouse hit-testing passes through it to the windows beneath
    /// (`HTTRANSPARENT`): what a group box or an ordinary static control
    /// answers `WM_NCHITTEST` with. The controls set it.
    pub hit_transparent: bool,
    /// `DestroyWindow` has begun on it: its `WM_DESTROY` has been or is
    /// being sent, and destroying it again does nothing.
    pub destroying: bool,
}

impl Window {
    pub fn menu_height(&self) -> i32 {
        if self.style & crate::metrics::WS_CHILD == 0 && self.id != 0 {
            19
        } else {
            0
        }
    }

    /// The `size`-byte value at `offset` in the extra bytes, if it fits.
    pub fn extra_get(&self, offset: usize, size: usize) -> Option<u64> {
        let bytes = self.extra.get(offset..offset.checked_add(size)?)?;
        let mut value = [0u8; 8];
        value[..size].copy_from_slice(bytes);
        Some(u64::from_le_bytes(value))
    }

    /// Stores the low `size` bytes of `value` at `offset`; returns what was
    /// there, or `None` (changing nothing) if it does not fit.
    pub fn extra_set(&mut self, offset: usize, size: usize, value: u64) -> Option<u64> {
        let previous = self.extra_get(offset, size)?;
        self.extra[offset..offset + size].copy_from_slice(&value.to_le_bytes()[..size]);
        Some(previous)
    }
}
