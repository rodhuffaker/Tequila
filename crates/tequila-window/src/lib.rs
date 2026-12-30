//! tequila-window: window classes, windows and message queues (Phase 10 /
//! TQ21, Campaign 2).
//!
//! The windowing model with nothing drawn: what a window *is* (its class,
//! owner thread, parent, styles, text, window procedure, extra bytes) and
//! how messages reach it (one posted-message queue per thread, plus the
//! quit request `PostQuitMessage` leaves behind). There is no display, no
//! input and no painting yet; "host capabilities are defined as actual
//! requirements emerge" (`docs/ARCHITECTURE.md`), and nothing here needs a
//! pixel.
//!
//! Like `tequila-registry`, this is host-independent and Windows-neutral
//! where it can be: it holds window state and queued messages, not the
//! byte layouts of `WNDCLASSEX`, `CREATESTRUCT` or `MSG`, which are the ABI
//! adapter's job (`tequila-runtime`'s `behaviors/window.rs`). Calling a
//! window procedure is the adapter's job too: nothing in this crate runs
//! guest code, so none of it is ever locked while guest code runs.
//!
//! A [`WindowSystem`] is one process's. Windows are shared by the threads
//! of a process (any thread may post to any window), but each window
//! belongs to the thread that created it, and its messages go to that
//! thread's queue.

mod class;
mod input;
mod menu;
pub use menu::{MenuItem, Menus};
pub mod metrics;
mod queue;
mod timer;
mod window;

pub use class::{Class, ClassKey};
pub use input::InputState;
pub use metrics::CW_USEDEFAULT;
pub use queue::{Filter, Message, Next, Sent, WindowFilter, PAINT_MESSAGE};
pub use timer::{Timer, MAX_INTERVAL, MIN_INTERVAL, TIMER_MESSAGE};
pub use window::{Placement, Window, WindowSpec};

use std::collections::HashMap;

use tequila_gdi::Rect;

use metrics::{WS_CHILD, WS_CLIPCHILDREN, WS_VISIBLE};

use queue::Queue;

/// What [`WindowSystem::place_window`] changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub moved: bool,
    pub resized: bool,
}

/// Why an operation on a [`WindowSystem`] was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowError {
    /// A class of that name is already registered.
    ClassExists,
    /// No class has that name or atom.
    ClassNotFound,
    /// The class still has windows, so it cannot be unregistered.
    ClassHasWindows,
    /// No window has that handle (never created, or destroyed).
    InvalidWindow,
    /// Every class atom is in use.
    TooManyClasses,
    /// The guard on windows alive at once was reached.
    TooManyWindows,
}

/// The most windows alive at once in one process: a guard against a
/// runaway program exhausting the host, not a Windows limit (Windows'
/// own default per-process quota is 10,000 USER objects).
pub const MAX_WINDOWS: usize = 10_000;

/// Class atoms come from the range Windows gives registered (as opposed to
/// system) classes, `0xC000..=0xFFFF`.
const FIRST_ATOM: u16 = 0xC000;

/// The first window handle, and the step between them. Windows' own values
/// are opaque, small, and never kernel handles; these are arbitrary but
/// fixed, so runs are repeatable (Tequila-specific; see
/// docs/BEHAVIOR_LEDGER.md).
/// Stable pseudo-handle returned by `GetDesktopWindow`.
pub const DESKTOP_WINDOW: u64 = 0x0001_0010;
const FIRST_HWND: u64 = 0x0001_0018;
const HWND_STEP: u64 = 4;

#[derive(Default)]
pub struct WindowSystem {
    classes: Vec<Class>,
    next_atom: u16,
    windows: HashMap<u64, Window>,
    /// Creation order, so a window's children are found (and destroyed) in
    /// the order they were made.
    order: Vec<u64>,
    next_hwnd: u64,
    queues: HashMap<u32, Queue>,
    /// The screen's size, for default window sizes.
    screen: (u32, u32),
    /// The host's real DPI, for non-client frame sizes (`96` = no scaling).
    dpi: u32,
    /// How many top-level windows have taken a default position, for the
    /// cascade.
    cascade: u32,
    next_sent: u64,
    /// Every timer, in the order set.
    timers: Vec<Timer>,
    next_thread_timer: u64,
    /// Focus, activation, capture, the cursor and the keyboard.
    pub input: InputState,
    /// What each keyboard message types, for `TranslateMessage` to find:
    /// (window, message, `wParam`, `lParam`, time, the character). Oldest first, and
    /// only the most recent few are kept.
    key_text: std::collections::VecDeque<(u64, u32, u64, u64, u32, char)>,
    /// Answers to sent messages, by id: `None` while the sender waits,
    /// `Some(result)` once answered, gone once the sender has it (or gave
    /// up).
    replies: HashMap<u64, Option<u64>>,
}

impl WindowSystem {
    pub fn new() -> Self {
        Self {
            next_atom: FIRST_ATOM,
            next_hwnd: FIRST_HWND,
            screen: (1024, 768),
            dpi: 96,
            ..Self::default()
        }
    }

    /// The screen's size, as the display reports it.
    pub fn set_screen(&mut self, width: u32, height: u32) {
        self.screen = (width, height);
    }

    pub fn screen(&self) -> (u32, u32) {
        self.screen
    }

    /// The host's real DPI, as the display reports it (`96` = no scaling).
    pub fn set_dpi(&mut self, dpi: u32) {
        self.dpi = dpi;
    }

    pub fn dpi(&self) -> u32 {
        self.dpi
    }

    // ---- classes -------------------------------------------------------------

    /// Registers `class` (its `atom` is ignored and assigned here) and
    /// returns its atom. Names are unique, case-insensitively.
    pub fn register_class(&mut self, mut class: Class) -> Result<u16, WindowError> {
        if self.find_class(&ClassKey::Name(&class.name)).is_some() {
            return Err(WindowError::ClassExists);
        }
        let atom = self.next_atom;
        if atom == 0 {
            return Err(WindowError::TooManyClasses);
        }
        self.next_atom = atom.checked_add(1).unwrap_or(0);
        class.atom = atom;
        class.extra_bytes = vec![0; class.class_extra as usize];
        self.classes.push(class);
        Ok(atom)
    }

    /// Registers one of the system's own classes (the dialog class, say)
    /// under its fixed atom, from the range below the one applications'
    /// classes get.
    pub fn register_system_class(
        &mut self,
        mut class: Class,
        atom: u16,
    ) -> Result<u16, WindowError> {
        if self.find_class(&ClassKey::Name(&class.name)).is_some()
            || self.find_class(&ClassKey::Atom(atom)).is_some()
        {
            return Err(WindowError::ClassExists);
        }
        class.atom = atom;
        class.extra_bytes = vec![0; class.class_extra as usize];
        self.classes.push(class);
        Ok(atom)
    }

    /// Removes a class no window still uses.
    pub fn unregister_class(&mut self, key: &ClassKey<'_>) -> Result<(), WindowError> {
        let index = self.find_class(key).ok_or(WindowError::ClassNotFound)?;
        let atom = self.classes[index].atom;
        if self.windows.values().any(|w| w.class_atom == atom) {
            return Err(WindowError::ClassHasWindows);
        }
        self.classes.remove(index);
        Ok(())
    }

    pub fn class(&self, key: &ClassKey<'_>) -> Option<&Class> {
        self.find_class(key).map(|i| &self.classes[i])
    }

    pub fn class_mut(&mut self, key: &ClassKey<'_>) -> Option<&mut Class> {
        self.find_class(key).map(|i| &mut self.classes[i])
    }

    fn find_class(&self, key: &ClassKey<'_>) -> Option<usize> {
        self.classes.iter().position(|c| key.matches(c))
    }

    // ---- windows -------------------------------------------------------------

    /// Creates a window of `spec.class`, owned by `thread`. Its window
    /// procedure and character set start as its class's; its text starts
    /// empty (setting it is `WM_NCCREATE`'s job, the adapter's to send).
    pub fn create_window(&mut self, spec: WindowSpec<'_>, thread: u32) -> Result<u64, WindowError> {
        let class = self.class(&spec.class).ok_or(WindowError::ClassNotFound)?;
        let (class_atom, wndproc, unicode, extra) = (
            class.atom,
            class.wndproc,
            class.unicode,
            class.window_extra as usize,
        );
        if spec.parent != 0 && !self.is_window(spec.parent) {
            return Err(WindowError::InvalidWindow);
        }
        if self.windows.len() >= MAX_WINDOWS {
            return Err(WindowError::TooManyWindows);
        }
        let hwnd = self.next_hwnd;
        self.next_hwnd += HWND_STEP;
        let style = metrics::effective_style(spec.style);
        let p = spec.placement;
        if style & WS_CHILD == 0 && p.x == CW_USEDEFAULT {
            self.cascade += 1;
        }
        let rect = metrics::place(
            style,
            p.x,
            p.y,
            p.width,
            p.height,
            self.screen,
            self.cascade.saturating_sub(1),
        );
        // hWndParent is a parent only for WS_CHILD windows. For every
        // other window style it is the owner, so overlapped windows remain
        // top-level and get their own display surface.
        let (parent, owner) = if style & WS_CHILD == 0 && spec.parent != 0 {
            (0, spec.parent)
        } else {
            (spec.parent, 0)
        };
        let window = Window {
            hwnd,
            class_atom,
            thread,
            parent,
            owner,
            style,
            ex_style: spec.ex_style,
            text: String::new(),
            wndproc,
            unicode,
            user_data: 0,
            id: spec.id,
            instance: spec.instance,
            extra: vec![0; extra],
            rect,
            update: Rect::default(),
            erase: false,
            hit_transparent: false,
            destroying: false,
        };
        self.windows.insert(hwnd, window);
        self.order.push(hwnd);
        // A thread that owns a window has a queue for its messages.
        self.queues.entry(thread).or_default();
        // A window born with WS_VISIBLE must receive its initial WM_PAINT.
        // `ShowWindow` cannot provide this later: callers commonly pass
        // WS_VISIBLE to CreateWindowEx, so a subsequent show sees the flag
        // already set and quite correctly reports no visibility transition.
        if style & metrics::WS_VISIBLE != 0 {
            self.invalidate_shown(hwnd);
        }
        Ok(hwnd)
    }

    pub fn is_window(&self, hwnd: u64) -> bool {
        hwnd == DESKTOP_WINDOW || self.windows.contains_key(&hwnd)
    }

    pub fn window(&self, hwnd: u64) -> Option<&Window> {
        self.windows.get(&hwnd)
    }

    pub fn window_mut(&mut self, hwnd: u64) -> Option<&mut Window> {
        self.windows.get_mut(&hwnd)
    }

    /// `hwnd` and every window under it, parents before their children,
    /// siblings in creation order: the order `WM_DESTROY` is sent in.
    pub fn subtree(&self, hwnd: u64) -> Vec<u64> {
        let mut out = Vec::new();
        if self.is_window(hwnd) {
            self.collect_subtree(hwnd, &mut out);
        }
        out
    }

    fn collect_subtree(&self, hwnd: u64, out: &mut Vec<u64>) {
        out.push(hwnd);
        for &child in &self.order {
            if self.windows.get(&child).is_some_and(|w| w.parent == hwnd) {
                self.collect_subtree(child, out);
            }
        }
    }

    /// Forgets `hwnd`, and discards every message still posted to it (a
    /// destroyed window's queued messages are never delivered).
    pub fn remove_window(&mut self, hwnd: u64) -> Option<Window> {
        let window = self.windows.remove(&hwnd)?;
        self.input.forget(hwnd);
        self.timers.retain(|t| t.hwnd != hwnd);
        self.order.retain(|&h| h != hwnd);
        for queue in self.queues.values_mut() {
            queue.discard_window(hwnd);
        }
        Some(window)
    }

    // ---- message queues ------------------------------------------------------

    /// Whether `thread` has a message queue: it has one once it has used
    /// any windowing function (Windows creates it the same way, on first
    /// use).
    pub fn has_queue(&self, thread: u32) -> bool {
        self.queues.contains_key(&thread)
    }

    /// Gives `thread` a queue if it has none.
    pub fn ensure_queue(&mut self, thread: u32) {
        self.queues.entry(thread).or_default();
    }

    /// Appends `message` to `thread`'s queue, creating it if need be.
    pub fn post(&mut self, thread: u32, message: Message) {
        self.queues.entry(thread).or_default().post(message);
    }

    /// Appends a keyboard or mouse message to `thread`'s input messages.
    pub fn post_input(&mut self, thread: u32, message: Message) {
        self.queues.entry(thread).or_default().post_input(message);
    }

    /// Whether any thread has keyboard or mouse messages it has not
    /// retrieved yet.
    pub fn input_pending(&self) -> bool {
        self.queues.values().any(|q| q.has_pending_input())
    }

    /// Remembers what a keyboard message types, for `TranslateMessage`.
    pub fn remember_key_text(&mut self, m: &Message, c: char) {
        const KEEP: usize = 64;
        if self.key_text.len() == KEEP {
            self.key_text.pop_front();
        }
        self.key_text
            .push_back((m.hwnd, m.message, m.wparam, m.lparam, m.time, c));
    }

    /// What the keyboard message `m` typed, if it is one that typed
    /// something; forgotten once asked for.
    pub fn take_key_text(&mut self, m: &Message) -> Option<char> {
        let i = self.key_text.iter().position(|&(h, n, w, l, t, _)| {
            (h, n, w, l, t) == (m.hwnd, m.message, m.wparam, m.lparam, m.time)
        })?;
        self.key_text.remove(i).map(|(.., c)| c)
    }

    /// The window the mouse is over at screen point (`x`, `y`) inside
    /// top-level window `top`: the deepest visible window there, the
    /// topmost in Z-order of overlapping siblings. `top` itself if no child
    /// is there.
    pub fn window_at(&self, top: u64, x: i32, y: i32) -> u64 {
        let point = Rect::new(x, y, x + 1, y + 1);
        let mut here = top;
        'down: loop {
            // Popups such as menus are top-level windows owned by `here`,
            // not child windows. They still sit above their owner for mouse
            // hit-testing, so prefer a visible owned window at this point
            // before descending into the owner's child controls.
            // `order` is stored oldest first. Windows puts newly created
            // owned popups above older ones, so hit-test in reverse creation
            // order when several visible popups overlap.
            for owned in self.owned_by(here).into_iter().rev() {
                if self.is_visible(owned)
                    && !self.window(owned).is_some_and(|w| w.hit_transparent)
                    && self.window_rect(owned).is_some_and(|r| r.contains(&point))
                {
                    here = owned;
                    continue 'down;
                }
            }
            // Earlier-created siblings are above later-created ones in the
            // modeled Z-order (`children` already returns them topmost
            // first; unlike `owned_by` above, this list must not be
            // reversed). Prefer the topmost one when controls overlap.
            for child in self.children(here) {
                if self.is_visible(child)
                    && !self.window(child).is_some_and(|w| w.hit_transparent)
                    && self.window_rect(child).is_some_and(|r| r.contains(&point))
                {
                    here = child;
                    continue 'down;
                }
            }
            return here;
        }
    }

    /// `hwnd`'s children in Z-order, topmost first. Windows puts a new child
    /// at the bottom of its siblings (which is why a dialog's tab order is
    /// the order its controls were made in), so this is creation order.
    pub fn children(&self, hwnd: u64) -> Vec<u64> {
        self.order
            .iter()
            .copied()
            .filter(|h| self.windows.get(h).is_some_and(|w| w.parent == hwnd))
            .collect()
    }

    /// The windows `hwnd` owns, in creation order.
    pub fn owned_by(&self, hwnd: u64) -> Vec<u64> {
        self.order
            .iter()
            .copied()
            .filter(|h| self.windows.get(h).is_some_and(|w| w.owner == hwnd))
            .collect()
    }

    /// Whether `hwnd` and every window above it is enabled
    /// (`IsWindowEnabled`): none has `WS_DISABLED`.
    pub fn is_enabled(&self, hwnd: u64) -> bool {
        match self.window(hwnd) {
            Some(w) if w.style & metrics::WS_DISABLED == 0 => {
                w.parent == 0 || self.is_enabled(w.parent)
            }
            _ => false,
        }
    }

    /// Every top-level window in Z-order, topmost first. A new top-level
    /// window goes on top, so this is newest first (activation does not
    /// reorder them yet; see docs/BEHAVIOR_LEDGER.md).
    pub fn top_levels_z(&self) -> Vec<u64> {
        let mut tops = self.top_levels();
        tops.reverse();
        tops
    }

    /// Every window under `hwnd`, depth first: each child, then the windows
    /// under it (`EnumChildWindows`' order).
    pub fn descendants(&self, hwnd: u64) -> Vec<u64> {
        let mut out = self.subtree(hwnd);
        if !out.is_empty() {
            out.remove(0);
        }
        out
    }

    /// Asks `thread` to quit with `code` once its queue has nothing else
    /// for it.
    pub fn post_quit(&mut self, thread: u32, code: i32) {
        self.queues.entry(thread).or_default().post_quit(code);
    }

    /// The next message for `thread` that `filter` accepts, removed from
    /// the queue if `remove`; see [`Next`].
    ///
    /// Posted messages come first, then a pending quit, then `WM_PAINT` for
    /// a window that needs painting. `WM_PAINT` is never queued: it is
    /// made up whenever a window's update region is not empty, and stops
    /// once the window is validated (by `BeginPaint`, typically).
    ///
    /// Last of all comes `WM_TIMER`, for a timer of the thread that is due
    /// at `now`; taking it (`remove`) makes the timer due again one interval
    /// from `now`, so a timer that fell behind produces one message, not a
    /// backlog (documented).
    pub fn next(&mut self, thread: u32, filter: &Filter, remove: bool, now: u64) -> Option<Next> {
        let queued = self.queues.get_mut(&thread)?.next(filter, remove);
        queued
            .or_else(|| self.needs_paint(thread, filter).map(Next::Paint))
            .or_else(|| self.due_timer(thread, filter, remove, now))
    }

    // ---- timers ----------------------------------------------------------------------

    /// `SetTimer`: a timer for `hwnd` (0: for the thread itself) that is due
    /// every `interval` ms from `now`. Setting a timer that exists (the same
    /// window and id, or the same thread timer) restarts it. Returns the
    /// timer's id: `id` for a window timer, a new one for a new thread
    /// timer.
    pub fn set_timer(
        &mut self,
        thread: u32,
        hwnd: u64,
        id: u64,
        interval: u64,
        proc: u64,
        now: u64,
    ) -> Result<u64, WindowError> {
        if hwnd != 0 && !self.is_window(hwnd) {
            return Err(WindowError::InvalidWindow);
        }
        let interval = interval.clamp(MIN_INTERVAL, MAX_INTERVAL);
        let existing = self
            .timers
            .iter()
            .position(|t| t.hwnd == hwnd && t.id == id && (hwnd != 0 || t.thread == thread));
        let id = match (existing, hwnd) {
            (Some(_), _) | (None, 1..) => id,
            (None, 0) => {
                self.queues.entry(thread).or_default();
                self.next_thread_timer += 1;
                timer::FIRST_THREAD_TIMER + self.next_thread_timer
            }
        };
        let owner = if hwnd == 0 {
            thread
        } else {
            self.windows[&hwnd].thread
        };
        let t = Timer {
            thread: owner,
            hwnd,
            id,
            interval,
            proc,
            due: now + interval,
        };
        match existing {
            Some(i) => self.timers[i] = t,
            None => self.timers.push(t),
        }
        Ok(id)
    }

    /// `KillTimer`: whether there was such a timer. Its `WM_TIMER`s stop,
    /// including one that was due but not yet taken.
    pub fn kill_timer(&mut self, thread: u32, hwnd: u64, id: u64) -> bool {
        let before = self.timers.len();
        self.timers
            .retain(|t| !(t.hwnd == hwnd && t.id == id && (hwnd != 0 || t.thread == thread)));
        self.timers.len() != before
    }

    /// Whether a timer for `hwnd` with this id has `proc` as its
    /// `TIMERPROC`: what `DispatchMessage` checks before calling one.
    pub fn has_timer_proc(&self, hwnd: u64, id: u64, proc: u64) -> bool {
        self.timers
            .iter()
            .any(|t| t.hwnd == hwnd && t.id == id && t.proc == proc)
    }

    /// When `thread`'s next timer is due, if it has any: how long a thread
    /// waiting for a message may sleep.
    pub fn next_timer_due(&self, thread: u32) -> Option<u64> {
        self.timers
            .iter()
            .filter(|t| t.thread == thread)
            .map(|t| t.due)
            .min()
    }

    /// The earliest of `thread`'s timers that is due at `now` and that
    /// `filter` accepts, as `WM_TIMER`: `wParam` its id, `lParam` its
    /// `TIMERPROC`.
    fn due_timer(&mut self, thread: u32, filter: &Filter, remove: bool, now: u64) -> Option<Next> {
        let i = self
            .timers
            .iter()
            .enumerate()
            .filter(|(_, t)| t.thread == thread && t.due <= now)
            .filter(|(_, t)| {
                filter.accepts(&Message {
                    hwnd: t.hwnd,
                    message: TIMER_MESSAGE,
                    wparam: 0,
                    lparam: 0,
                    time: 0,
                    pt: (0, 0),
                })
            })
            .min_by_key(|(_, t)| t.due)
            .map(|(i, _)| i)?;
        let t = self.timers[i];
        if remove {
            self.timers[i].due = now + t.interval;
        }
        Some(Next::Message(Message {
            hwnd: t.hwnd,
            message: TIMER_MESSAGE,
            wparam: t.id,
            lparam: t.proc,
            time: now as u32,
            pt: self.input.cursor,
        }))
    }

    // ---- geometry ------------------------------------------------------------------

    /// The client area in client coordinates: `(0, 0)` to its size.
    pub fn client_rect(&self, hwnd: u64) -> Option<Rect> {
        let w = self.window(hwnd)?;
        let inset = metrics::insets(w.style, w.ex_style, self.dpi);
        let width = (w.rect.width() - inset.left - inset.right).max(0);
        let height = (w.rect.height() - inset.top - inset.bottom - w.menu_height()).max(0);
        Some(Rect::sized(width, height))
    }

    /// Where the client area's top-left corner is in screen coordinates.
    pub fn client_origin(&self, hwnd: u64) -> Option<(i32, i32)> {
        let w = self.window(hwnd)?;
        let inset = metrics::insets(w.style, w.ex_style, self.dpi);
        let (px, py) = if w.parent == 0 {
            (0, 0)
        } else {
            self.client_origin(w.parent)?
        };
        Some((
            px + w.rect.left + inset.left,
            py + w.rect.top + inset.top + w.menu_height(),
        ))
    }

    /// The window in screen coordinates, non-client area included.
    pub fn window_rect(&self, hwnd: u64) -> Option<Rect> {
        let w = self.window(hwnd)?;
        let (px, py) = if w.parent == 0 {
            (0, 0)
        } else {
            self.client_origin(w.parent)?
        };
        Some(w.rect.offset(px, py))
    }

    /// The top-level window `hwnd` is inside (itself, if it is one).
    pub fn top_level(&self, hwnd: u64) -> Option<u64> {
        let w = self.window(hwnd)?;
        if w.parent == 0 {
            Some(hwnd)
        } else {
            self.top_level(w.parent)
        }
    }

    /// Where `hwnd`'s client area sits inside its top-level window's client
    /// area: what its drawing is offset by on the top-level's surface.
    pub fn offset_in_top_level(&self, hwnd: u64) -> Option<(i32, i32)> {
        let top = self.top_level(hwnd)?;
        let (x, y) = self.client_origin(hwnd)?;
        let (tx, ty) = self.client_origin(top)?;
        Some((x - tx, y - ty))
    }

    /// Every top-level window, in creation order.
    pub fn top_levels(&self) -> Vec<u64> {
        self.order
            .iter()
            .copied()
            .filter(|h| self.windows.get(h).is_some_and(|w| w.parent == 0))
            .collect()
    }

    /// Whether `hwnd` and every window above it has `WS_VISIBLE`
    /// (`IsWindowVisible`).
    pub fn is_visible(&self, hwnd: u64) -> bool {
        match self.window(hwnd) {
            Some(w) if w.style & WS_VISIBLE != 0 => w.parent == 0 || self.is_visible(w.parent),
            _ => false,
        }
    }

    /// Sets or clears `WS_VISIBLE`; returns whether it was set. A window
    /// that becomes visible needs painting all over, and so does every
    /// visible window under it.
    pub fn set_visible(&mut self, hwnd: u64, visible: bool) -> Option<bool> {
        let w = self.window_mut(hwnd)?;
        let was = w.style & WS_VISIBLE != 0;
        if visible {
            w.style |= WS_VISIBLE;
        } else {
            w.style &= !WS_VISIBLE;
        }
        if visible && !was {
            self.invalidate_shown(hwnd);
        }
        Some(was)
    }

    /// Moves and/or resizes `hwnd` to `rect` (the whole window, in its
    /// parent's client coordinates, or the screen's for a top-level
    /// window). What needs painting afterwards is invalidated with
    /// erasing: all of it if its class has `CS_HREDRAW`/`CS_VREDRAW` and its
    /// size changed that way, otherwise only the area that is newly
    /// exposed. `None` for a window that is gone.
    pub fn place_window(&mut self, hwnd: u64, rect: Rect) -> Option<Placed> {
        let before = self.client_rect(hwnd)?;
        let w = self.window_mut(hwnd)?;
        let old = std::mem::replace(&mut w.rect, rect);
        let class_style = self
            .class(&ClassKey::Atom(self.windows[&hwnd].class_atom))
            .map_or(0, |c| c.style);
        let after = self.client_rect(hwnd).expect("still there");
        let placed = Placed {
            moved: (old.left, old.top) != (rect.left, rect.top),
            resized: before != after,
        };
        if placed.resized && self.is_visible(hwnd) {
            let redraw_all = (class_style & metrics::CS_HREDRAW != 0
                && before.width() != after.width())
                || (class_style & metrics::CS_VREDRAW != 0 && before.height() != after.height());
            if redraw_all {
                self.invalidate(hwnd, None, true, true);
            } else {
                // The strips to the right of and below what was there.
                let right = Rect::new(before.right, 0, after.right, after.bottom);
                let below = Rect::new(0, before.bottom, after.right, after.bottom);
                self.invalidate(hwnd, Some(right.union(&below)), true, true);
            }
        }
        Some(placed)
    }

    /// Invalidates (with erasing) all of `hwnd` and the windows under it
    /// that are visible: what showing a window does.
    pub fn invalidate_shown(&mut self, hwnd: u64) {
        for h in self.subtree(hwnd) {
            if self.is_visible(h) {
                self.invalidate(h, None, true, false);
            }
        }
    }

    // ---- painting ------------------------------------------------------------------

    /// Adds `rect` (client coordinates; `None` for the whole client area) to
    /// `hwnd`'s update region, and asks for erasing if `erase`. As
    /// `InvalidateRect` does, the windows under it are invalidated too where
    /// they overlap, unless it has `WS_CLIPCHILDREN` (or `children` is
    /// false). Returns whether the window exists.
    pub fn invalidate(
        &mut self,
        hwnd: u64,
        rect: Option<Rect>,
        erase: bool,
        children: bool,
    ) -> bool {
        let Some(client) = self.client_rect(hwnd) else {
            return false;
        };
        let r = rect.unwrap_or(client).intersect(&client);
        let clip_children = self
            .window(hwnd)
            .is_some_and(|w| w.style & WS_CLIPCHILDREN != 0);
        if !r.is_empty() {
            let w = self.window_mut(hwnd).expect("checked");
            w.update = w.update.union(&r);
            w.erase |= erase;
        }
        if children && !clip_children && !r.is_empty() {
            let (ox, oy) = self.client_origin(hwnd).expect("checked");
            let kids: Vec<u64> = self
                .order
                .iter()
                .copied()
                .filter(|c| self.windows.get(c).is_some_and(|w| w.parent == hwnd))
                .collect();
            for kid in kids {
                let (kx, ky) = self.client_origin(kid).expect("live child");
                let in_kid = r.offset(ox - kx, oy - ky);
                self.invalidate(kid, Some(in_kid), erase, true);
            }
        }
        true
    }

    /// Removes `rect` (`None`: everything) from the update region. The
    /// region is one rectangle, so a part that does not cover it all
    /// leaves it as it is.
    pub fn validate(&mut self, hwnd: u64, rect: Option<Rect>) -> bool {
        let Some(w) = self.window_mut(hwnd) else {
            return false;
        };
        if rect.is_none_or(|r| r.contains(&w.update)) {
            w.update = Rect::default();
            w.erase = false;
        }
        true
    }

    /// The first of `thread`'s windows that is visible and needs painting,
    /// parents before children, and accepted by `filter`.
    fn needs_paint(&self, thread: u32, filter: &Filter) -> Option<u64> {
        self.order.iter().copied().find(|&h| {
            let w = &self.windows[&h];
            let descendant = match filter.window {
                WindowFilter::Window(parent) => {
                    let mut ancestor = w.parent;
                    let mut found = false;
                    while ancestor != 0 {
                        if ancestor == parent {
                            found = true;
                            break;
                        }
                        ancestor = self.windows.get(&ancestor).map_or(0, |w| w.parent);
                    }
                    found
                }
                WindowFilter::Any | WindowFilter::ThreadOnly => false,
            };
            w.thread == thread
                && !w.update.is_empty()
                && self.is_visible(h)
                && filter.accepts_paint(h, descendant)
        })
    }

    // ---- sent messages ----------------------------------------------------------

    /// Queues `sent` (its `id` is assigned here) for `thread` to run, and
    /// returns the id a waiting sender collects its answer by. `None` if
    /// `thread` has no queue to receive it.
    pub fn send_to(&mut self, thread: u32, mut sent: Sent) -> Option<u64> {
        let queue = self.queues.get_mut(&thread)?;
        self.next_sent += 1;
        sent.id = self.next_sent;
        if sent.wants_reply {
            self.replies.insert(sent.id, None);
        }
        queue.push_sent(sent);
        Some(sent.id)
    }

    /// The oldest message sent to `thread` that it has not yet run. It
    /// counts as being received until [`WindowSystem::finish_sent`].
    pub fn take_sent(&mut self, thread: u32) -> Option<Sent> {
        self.queues.get_mut(&thread)?.take_sent()
    }

    /// `thread` has finished running the innermost message it received:
    /// its sender gets `result`, unless `ReplyMessage` already answered.
    pub fn finish_sent(&mut self, thread: u32, result: u64) {
        if let Some(id) = self.queues.get_mut(&thread).and_then(Queue::finish) {
            self.answer(id, result);
        }
    }

    /// `ReplyMessage`: answers the message `thread` is running now, early.
    /// `false` if it is not running one, or it was answered already.
    pub fn reply_early(&mut self, thread: u32, result: u64) -> bool {
        match self.queues.get_mut(&thread).and_then(Queue::reply_early) {
            Some(id) => {
                self.answer(id, result);
                true
            }
            None => false,
        }
    }

    /// Whether `thread` is running a message another thread sent it.
    pub fn in_send(&self, thread: u32) -> bool {
        self.queues.get(&thread).is_some_and(Queue::in_send)
    }

    /// Whether `thread` has sent messages waiting to be run.
    pub fn has_sent(&self, thread: u32) -> bool {
        self.queues.get(&thread).is_some_and(Queue::has_sent)
    }

    /// The answer to sent message `id`, once there is one; collecting it
    /// forgets it.
    pub fn take_reply(&mut self, id: u64) -> Option<u64> {
        let answer = (*self.replies.get(&id)?)?;
        self.replies.remove(&id);
        Some(answer)
    }

    /// The sender of `id` gives up waiting (a timeout): the message is
    /// withdrawn if no one has started on it, and any later answer is
    /// dropped.
    pub fn abandon(&mut self, id: u64) {
        self.replies.remove(&id);
        for queue in self.queues.values_mut() {
            if queue.withdraw(id) {
                break;
            }
        }
    }

    fn answer(&mut self, id: u64, result: u64) {
        if let Some(slot) = self.replies.get_mut(&id) {
            *slot = Some(result);
        }
    }

    // ---- waiting for input ------------------------------------------------------

    /// Whether `thread` has anything in its queue, or (`only_new`) whether
    /// anything has arrived since it last looked.
    ///
    /// A timer due at `now` counts as input, like a window that needs
    /// painting.
    pub fn has_input(&self, thread: u32, only_new: bool, now: u64) -> bool {
        self.queues
            .get(&thread)
            .is_some_and(|q| q.has_input(only_new))
            || self.needs_paint(thread, &Filter::ALL).is_some()
            || self.next_timer_due(thread).is_some_and(|due| due <= now)
    }

    /// `thread` has looked at its queue: nothing in it is new any more.
    pub fn mark_seen(&mut self, thread: u32) {
        if let Some(q) = self.queues.get_mut(&thread) {
            q.mark_seen();
        }
    }

    /// `thread` has ended. Its queue goes with it, every sender still
    /// waiting on it is answered with 0 (as Windows answers a
    /// `SendMessage` whose receiving thread ends), and its windows are
    /// destroyed, with those under them. No window procedure can run for a
    /// thread that is gone, so nothing is sent to them. Returns the
    /// destroyed windows.
    pub fn thread_exited(&mut self, thread: u32) -> Vec<u64> {
        self.timers.retain(|t| t.thread != thread);
        if let Some(queue) = self.queues.remove(&thread) {
            for id in queue.unanswered() {
                self.answer(id, 0);
            }
        }
        let owned: Vec<u64> = self
            .order
            .iter()
            .copied()
            .filter(|h| self.windows.get(h).is_some_and(|w| w.thread == thread))
            .collect();
        let mut destroyed = Vec::new();
        for hwnd in owned {
            for h in self.subtree(hwnd).into_iter().rev() {
                self.remove_window(h);
                destroyed.push(h);
            }
        }
        destroyed
    }
}

#[cfg(test)]
mod tests;
