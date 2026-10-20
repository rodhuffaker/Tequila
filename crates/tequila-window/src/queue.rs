use std::collections::VecDeque;

/// A posted message. `time` is when it was posted, in the same
/// milliseconds `GetTickCount` counts, and `pt` where the cursor was then,
/// in screen coordinates (`MSG.pt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    pub hwnd: u64,
    pub message: u32,
    pub wparam: u64,
    pub lparam: u64,
    pub time: u32,
    pub pt: (i32, i32),
}

/// Which windows' messages `GetMessage`/`PeekMessage` look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowFilter {
    /// Every window of the thread, and messages posted to the thread
    /// itself (`hWnd` `NULL`).
    Any,
    /// Only messages posted to the thread itself (`hWnd` `-1`).
    ThreadOnly,
    /// Only this window's.
    Window(u64),
}

/// `GetMessage`/`PeekMessage`'s filter: whose messages, and which message
/// numbers (`min == max == 0` means all of them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Filter {
    pub window: WindowFilter,
    pub min: u32,
    pub max: u32,
}

impl Filter {
    pub const ALL: Filter = Filter {
        window: WindowFilter::Any,
        min: 0,
        max: 0,
    };

    /// Whether `WM_PAINT` for `hwnd` passes. A window filter also admits
    /// paint messages for descendants, as `GetMessage`/`PeekMessage` do.
    pub(crate) fn accepts_paint(&self, hwnd: u64, descendant: bool) -> bool {
        let window = match self.window {
            WindowFilter::Any => true,
            WindowFilter::ThreadOnly => false,
            WindowFilter::Window(parent) => hwnd == parent || descendant,
        };
        let number =
            (self.min == 0 && self.max == 0) || (self.min..=self.max).contains(&PAINT_MESSAGE);
        window && number
    }

    pub(crate) fn accepts(&self, m: &Message) -> bool {
        let window = match self.window {
            WindowFilter::Any => true,
            WindowFilter::ThreadOnly => m.hwnd == 0,
            WindowFilter::Window(hwnd) => m.hwnd == hwnd,
        };
        let number = (self.min == 0 && self.max == 0) || (self.min..=self.max).contains(&m.message);
        window && number
    }
}

/// What a queue has for a reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Message(Message),
    /// `PostQuitMessage(code)` was called and nothing the filter accepts is
    /// posted ahead of it. Quitting ignores the filter: `GetMessage`
    /// documents that it always retrieves `WM_QUIT`.
    Quit(i32),
    /// This window needs painting: `WM_PAINT`.
    Paint(u64),
}

/// `WM_PAINT`'s number, which a message filter's range applies to like any
/// other.
pub const PAINT_MESSAGE: u32 = 0x000F;

/// A message sent to a window of another thread: it waits in that
/// thread's queue until the thread next looks at its queue (`GetMessage`,
/// `PeekMessage`, `WaitMessage`, or its own wait for a send of its own to be
/// answered), which runs the window procedure there and answers the
/// sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sent {
    /// Assigned by [`crate::WindowSystem::send_to`].
    pub id: u64,
    pub hwnd: u64,
    pub message: u32,
    pub wparam: u64,
    pub lparam: u64,
    /// The sending thread.
    pub from: u32,
    /// Whether the sender's text is UTF-16 (it called a `W` function).
    pub wide: bool,
    /// Whether the sender waits for the result (`SendMessage`), or not
    /// (`SendNotifyMessage`).
    pub wants_reply: bool,
}

/// A sent message the thread is running now, innermost last.
#[derive(Debug, Clone, Copy)]
struct Receiving {
    id: u64,
    wants_reply: bool,
    replied: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Queue {
    posted: VecDeque<Message>,
    /// Keyboard and mouse messages: after posted messages and a pending
    /// quit, before painting, the order Windows retrieves them in.
    input: VecDeque<Message>,
    quit: Option<i32>,
    sent: VecDeque<Sent>,
    receiving: Vec<Receiving>,
    /// A message was posted (or a quit asked for) since the thread last
    /// looked at its queue. Windows
    /// keeps the same distinction: `WaitMessage` and
    /// `MsgWaitForMultipleObjects` wait for *new* input, not for input
    /// that is merely still there.
    fresh: bool,
}

impl Queue {
    pub(crate) fn post(&mut self, message: Message) {
        self.posted.push_back(message);
        self.fresh = true;
    }

    pub(crate) fn post_input(&mut self, message: Message) {
        self.input.push_back(message);
        self.fresh = true;
    }

    pub(crate) fn has_pending_input(&self) -> bool {
        !self.input.is_empty()
    }

    /// A second request before the first is retrieved replaces its code.
    pub(crate) fn post_quit(&mut self, code: i32) {
        self.quit = Some(code);
        self.fresh = true;
    }

    pub(crate) fn next(&mut self, filter: &Filter, remove: bool) -> Option<Next> {
        self.fresh = false;
        if let Some(i) = self.posted.iter().position(|m| filter.accepts(m)) {
            let message = self.posted[i];
            if remove {
                self.posted.remove(i);
            }
            return Some(Next::Message(message));
        }
        if let Some(code) = self.quit {
            if remove {
                self.quit = None;
            }
            return Some(Next::Quit(code));
        }
        let i = self.input.iter().position(|m| filter.accepts(m))?;
        let message = self.input[i];
        if remove {
            self.input.remove(i);
        }
        Some(Next::Message(message))
    }

    pub(crate) fn discard_window(&mut self, hwnd: u64) {
        self.posted.retain(|m| m.hwnd != hwnd);
        self.input.retain(|m| m.hwnd != hwnd);
    }

    /// A waiting sent message is new input until it runs, whenever the
    /// thread last looked; it does not touch `fresh`, which is about posted
    /// messages and quits.
    pub(crate) fn push_sent(&mut self, sent: Sent) {
        self.sent.push_back(sent);
    }

    /// The oldest waiting sent message, now being received.
    pub(crate) fn take_sent(&mut self) -> Option<Sent> {
        let sent = self.sent.pop_front()?;
        self.receiving.push(Receiving {
            id: sent.id,
            wants_reply: sent.wants_reply,
            replied: false,
        });
        Some(sent)
    }

    /// Removes a sent message nobody has started on yet; whether it was
    /// there.
    pub(crate) fn withdraw(&mut self, id: u64) -> bool {
        let before = self.sent.len();
        self.sent.retain(|s| s.id != id);
        self.sent.len() != before
    }

    /// The innermost message being received is done: `Some(id)` if its
    /// sender still needs its answer.
    pub(crate) fn finish(&mut self) -> Option<u64> {
        let r = self.receiving.pop()?;
        (r.wants_reply && !r.replied).then_some(r.id)
    }

    /// `ReplyMessage`: answers the innermost message being received early;
    /// `Some(id)` if there was one still unanswered.
    pub(crate) fn reply_early(&mut self) -> Option<u64> {
        let r = self.receiving.last_mut()?;
        if r.replied || !r.wants_reply {
            return None;
        }
        r.replied = true;
        Some(r.id)
    }

    pub(crate) fn in_send(&self) -> bool {
        !self.receiving.is_empty()
    }

    pub(crate) fn has_sent(&self) -> bool {
        !self.sent.is_empty()
    }

    /// Whether anything is waiting, or (`only_new`) whether anything has
    /// arrived since the thread last looked.
    pub(crate) fn has_input(&self, only_new: bool) -> bool {
        if only_new {
            self.fresh || !self.sent.is_empty()
        } else {
            !self.sent.is_empty()
                || !self.posted.is_empty()
                || !self.input.is_empty()
                || self.quit.is_some()
        }
    }

    pub(crate) fn mark_seen(&mut self) {
        self.fresh = false;
    }

    /// Every sender still waiting on this queue (messages not yet taken,
    /// and messages taken but not yet answered): the ids to answer when the
    /// thread is gone.
    pub(crate) fn unanswered(&self) -> Vec<u64> {
        let waiting = self.sent.iter().filter(|s| s.wants_reply).map(|s| s.id);
        let running = self
            .receiving
            .iter()
            .filter(|r| r.wants_reply && !r.replied)
            .map(|r| r.id);
        waiting.chain(running).collect()
    }
}
