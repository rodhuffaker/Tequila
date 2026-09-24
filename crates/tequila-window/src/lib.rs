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
mod queue;
mod window;

pub use class::{Class, ClassKey};
pub use queue::{Filter, Message, Next, Sent, WindowFilter};
pub use window::{Rect, Window, WindowSpec};

use std::collections::HashMap;

use queue::Queue;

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
const FIRST_HWND: u64 = 0x0001_0010;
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
    next_sent: u64,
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
            ..Self::default()
        }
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
        let window = Window {
            hwnd,
            class_atom,
            thread,
            parent: spec.parent,
            style: spec.style,
            ex_style: spec.ex_style,
            text: String::new(),
            wndproc,
            unicode,
            user_data: 0,
            id: spec.id,
            instance: spec.instance,
            extra: vec![0; extra],
            rect: spec.rect,
            destroying: false,
        };
        self.windows.insert(hwnd, window);
        self.order.push(hwnd);
        // A thread that owns a window has a queue for its messages.
        self.queues.entry(thread).or_default();
        Ok(hwnd)
    }

    pub fn is_window(&self, hwnd: u64) -> bool {
        self.windows.contains_key(&hwnd)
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

    /// Asks `thread` to quit with `code` once its queue has nothing else
    /// for it.
    pub fn post_quit(&mut self, thread: u32, code: i32) {
        self.queues.entry(thread).or_default().post_quit(code);
    }

    /// The next message for `thread` that `filter` accepts, removed from
    /// the queue if `remove`; see [`Next`].
    pub fn next(&mut self, thread: u32, filter: &Filter, remove: bool) -> Option<Next> {
        self.queues.get_mut(&thread)?.next(filter, remove)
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
    pub fn has_input(&self, thread: u32, only_new: bool) -> bool {
        self.queues
            .get(&thread)
            .is_some_and(|q| q.has_input(only_new))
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
