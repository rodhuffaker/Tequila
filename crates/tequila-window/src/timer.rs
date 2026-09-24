//! Timers (TQ23): `SetTimer`'s `WM_TIMER`, which like `WM_PAINT` is never
//! queued but made up when a thread looks at its queue and a timer of its
//! is due. Times are milliseconds on whatever clock the caller uses (the
//! runtime passes `GetTickCount`'s), so this module never reads a clock and
//! is exactly testable.

/// A timer: its owner, what it is set on, and when it is next due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timer {
    pub thread: u32,
    /// The window its `WM_TIMER`s are for; 0 for a thread timer.
    pub hwnd: u64,
    pub id: u64,
    pub interval: u64,
    /// The `TIMERPROC` to call instead of the window procedure, or 0.
    pub proc: u64,
    pub due: u64,
}

/// `USER_TIMER_MINIMUM` and `USER_TIMER_MAXIMUM`: shorter or longer
/// intervals are clamped to these (documented).
pub const MIN_INTERVAL: u64 = 0x0A;
pub const MAX_INTERVAL: u64 = 0x7FFF_FFFF;

/// Thread timers' ids are chosen by the system; these are arbitrary but
/// fixed, so runs repeat (Tequila-specific).
pub(crate) const FIRST_THREAD_TIMER: u64 = 0x7FF0;

/// `WM_TIMER`'s number, which a message filter's range applies to.
pub const TIMER_MESSAGE: u32 = 0x0113;
