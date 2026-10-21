//! Keyboard and mouse state (TQ22f): which window has the focus, which is
//! active, which has captured the mouse, where the cursor is, and which keys
//! are down.
//!
//! Windows keeps most of this per thread (per input queue). Tequila keeps
//! one set per process, which matches a program whose windows all belong to
//! one thread, as nearly all GUI programs' do (see docs/BEHAVIOR_LEDGER.md).

/// Keys that toggle each time they are pressed: `VK_CAPITAL`, `VK_NUMLOCK`,
/// `VK_SCROLL`.
const TOGGLES: [u8; 3] = [0x14, 0x90, 0x91];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputState {
    /// The window with the keyboard focus, 0 for none.
    pub focus: u64,
    /// The active top-level window, 0 for none.
    pub active: u64,
    /// The window that has captured the mouse, 0 for none.
    pub capture: u64,
    /// The cursor's position on the screen.
    pub cursor: (i32, i32),
    /// Last click eligible to begin a Windows double click: target, button,
    /// screen point, and `GetTickCount` time.
    last_click: Option<(u64, u8, (i32, i32), u32)>,
    /// Per virtual-key code: bit 7 down, bit 0 toggled.
    keys: [u8; 256],
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            focus: 0,
            active: 0,
            capture: 0,
            cursor: (0, 0),
            last_click: None,
            keys: [0; 256],
        }
    }
}

impl InputState {
    /// Real Windows' default double-click rectangle, `SM_CXDOUBLECLK`/
    /// `SM_CYDOUBLECLK`: 4 pixels at 96 DPI, scaled by the system's real
    /// DPI (`GetSystemMetricsForDpi`). Tequila does not yet report or
    /// scale for the host's real DPI (`GetDeviceCaps`'s `LOGPIXELSX`/`Y`
    /// are hardcoded to 96 regardless of the host display), so on a real
    /// HiDPI screen everything renders much smaller on-screen than it
    /// should, making 4 *physical* pixels a far stricter target than two
    /// real clicks can reliably land within — observed in practice as a
    /// double-click going undetected and misfiring as two independent
    /// single clicks instead. Until Tequila knows the host's real DPI,
    /// use a fixed, more forgiving radius instead of the bare 96-DPI
    /// value.
    const DOUBLE_CLICK_TOLERANCE: u32 = 16;

    /// Whether this press completes a double click for a class that opts in.
    /// Windows uses a 500 ms default interval.
    pub fn double_click(
        &mut self,
        hwnd: u64,
        button: u8,
        point: (i32, i32),
        time: u32,
        enabled: bool,
    ) -> bool {
        let previous = self.last_click.take();
        let is_double = enabled
            && previous.is_some_and(|(old_hwnd, old_button, old_point, old_time)| {
                old_hwnd == hwnd
                    && old_button == button
                    && time.wrapping_sub(old_time) <= 500
                    && point.0.abs_diff(old_point.0) <= Self::DOUBLE_CLICK_TOLERANCE
                    && point.1.abs_diff(old_point.1) <= Self::DOUBLE_CLICK_TOLERANCE
            });
        if enabled && !is_double {
            self.last_click = Some((hwnd, button, point, time));
        }
        is_double
    }

    pub fn is_down(&self, vk: u8) -> bool {
        self.keys[vk as usize] & 0x80 != 0
    }

    /// Records a key (or mouse button) going down or up; returns whether it
    /// was down before. A toggle key's toggle flips each time it goes down.
    pub fn set_key(&mut self, vk: u8, down: bool) -> bool {
        let was = self.is_down(vk);
        let k = &mut self.keys[vk as usize];
        if down {
            if !was && TOGGLES.contains(&vk) {
                *k ^= 0x01;
            }
            *k |= 0x80;
        } else {
            *k &= !0x80;
        }
        was
    }

    /// `GetKeyState`'s `SHORT`: the high bit if down, the low bit if
    /// toggled.
    pub fn key_state(&self, vk: u8) -> u16 {
        let k = self.keys[vk as usize];
        (if k & 0x80 != 0 { 0x8000 } else { 0 }) | u16::from(k & 0x01)
    }

    /// Forgets `hwnd` wherever it is the focus, active or capturing window.
    pub(crate) fn forget(&mut self, hwnd: u64) {
        for slot in [&mut self.focus, &mut self.active, &mut self.capture] {
            if *slot == hwnd {
                *slot = 0;
            }
        }
    }
}
