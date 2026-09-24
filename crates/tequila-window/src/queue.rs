use std::collections::VecDeque;

/// A posted message. `time` is when it was posted, in the same
/// milliseconds `GetTickCount` counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    pub hwnd: u64,
    pub message: u32,
    pub wparam: u64,
    pub lparam: u64,
    pub time: u32,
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

    fn accepts(&self, m: &Message) -> bool {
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
}

#[derive(Debug, Default)]
pub(crate) struct Queue {
    posted: VecDeque<Message>,
    quit: Option<i32>,
}

impl Queue {
    pub(crate) fn post(&mut self, message: Message) {
        self.posted.push_back(message);
    }

    /// A second request before the first is retrieved replaces its code.
    pub(crate) fn post_quit(&mut self, code: i32) {
        self.quit = Some(code);
    }

    pub(crate) fn next(&mut self, filter: &Filter, remove: bool) -> Option<Next> {
        if let Some(i) = self.posted.iter().position(|m| filter.accepts(m)) {
            let message = self.posted[i];
            if remove {
                self.posted.remove(i);
            }
            return Some(Next::Message(message));
        }
        let code = self.quit?;
        if remove {
            self.quit = None;
        }
        Some(Next::Quit(code))
    }

    pub(crate) fn discard_window(&mut self, hwnd: u64) {
        self.posted.retain(|m| m.hwnd != hwnd);
    }
}
