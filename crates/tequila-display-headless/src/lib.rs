//! tequila-display-headless: a display host with no screen (TQ22c).
//!
//! A supported backend, not a test double. Every surface is kept in
//! memory with the last frame presented to it, so what an application
//! drew can be read back exactly: pixel by pixel, or as a hash. That makes
//! GUI behavior testable without a desktop (CI has none), and it is what a
//! comparison against real Windows needs: the same program's surface from
//! both, compared pixel for pixel.
//!
//! Nothing here depends on the host operating system.

use std::collections::BTreeMap;
use std::sync::Mutex;

use tequila_host::{
    DisplayError, DisplayEvent, DisplayHost, EventHandler, Frame, SurfaceId, SurfaceSpec,
};

/// The screen size a headless display reports unless told otherwise.
/// Fixed, so default window sizes (derived from it) are repeatable.
pub const DEFAULT_SCREEN: (u32, u32) = (1024, 768);

/// One surface as the headless display holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Surface {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub title: String,
    pub visible: bool,
    /// Whether it has the keyboard focus.
    pub focused: bool,
    /// The last frame presented: its size and BGRA8 pixels. `None` until
    /// the first.
    pub frame: Option<(u32, u32, Vec<u8>)>,
    /// How many frames have been presented.
    pub presents: u64,
}

impl Surface {
    /// The pixel at (`x`, `y`) of the last frame, as `0xAARRGGBB`.
    pub fn pixel(&self, x: u32, y: u32) -> Option<u32> {
        let (w, h, pixels) = self.frame.as_ref()?;
        if x >= *w || y >= *h {
            return None;
        }
        let at = ((y * w + x) * 4) as usize;
        let p = &pixels[at..at + 4];
        Some(u32::from_le_bytes([p[0], p[1], p[2], p[3]]))
    }
}

pub struct HeadlessDisplay {
    screen: (u32, u32),
    state: Mutex<State>,
    handler: Mutex<Option<EventHandler>>,
}

#[derive(Default)]
struct State {
    next: u64,
    surfaces: BTreeMap<u64, Surface>,
}

impl Default for HeadlessDisplay {
    fn default() -> Self {
        Self::new()
    }
}

impl HeadlessDisplay {
    pub fn new() -> Self {
        Self::with_screen(DEFAULT_SCREEN.0, DEFAULT_SCREEN.1)
    }

    pub fn with_screen(width: u32, height: u32) -> Self {
        Self {
            screen: (width, height),
            state: Mutex::new(State::default()),
            handler: Mutex::new(None),
        }
    }

    /// Acts as the user would on surface `id`, and tells the program: a
    /// resize or move changes the surface first, as a real host's would.
    /// This is how the host side of a GUI is tested with no screen.
    /// Returns whether the surface exists (the program is told either way,
    /// as a real host may report on a surface it has just lost).
    pub fn inject(&self, id: SurfaceId, event: DisplayEvent) -> bool {
        let exists = self
            .with(id, |s| match event {
                DisplayEvent::Resized { width, height } => {
                    s.width = width;
                    s.height = height;
                }
                DisplayEvent::Moved { x, y } => {
                    s.x = x;
                    s.y = y;
                }
                DisplayEvent::Focus { focused } => s.focused = focused,
                _ => {}
            })
            .is_ok();
        let handler = self.handler.lock().expect("headless mutex").clone();
        if let Some(handler) = handler {
            handler(id, event);
        }
        exists
    }

    /// A copy of surface `id` as it is now.
    pub fn surface(&self, id: SurfaceId) -> Option<Surface> {
        self.state
            .lock()
            .expect("headless mutex")
            .surfaces
            .get(&id.0)
            .cloned()
    }

    /// Every live surface, oldest first.
    pub fn surfaces(&self) -> Vec<(SurfaceId, Surface)> {
        let state = self.state.lock().expect("headless mutex");
        state
            .surfaces
            .iter()
            .map(|(id, s)| (SurfaceId(*id), s.clone()))
            .collect()
    }

    fn with<R>(&self, id: SurfaceId, f: impl FnOnce(&mut Surface) -> R) -> Result<R, DisplayError> {
        let mut state = self.state.lock().expect("headless mutex");
        state
            .surfaces
            .get_mut(&id.0)
            .map(f)
            .ok_or(DisplayError::NoSuchSurface)
    }
}

impl DisplayHost for HeadlessDisplay {
    fn screen_size(&self) -> (u32, u32) {
        self.screen
    }

    fn create_surface(&self, spec: &SurfaceSpec) -> Result<SurfaceId, DisplayError> {
        let mut state = self.state.lock().expect("headless mutex");
        state.next += 1;
        let id = state.next;
        state.surfaces.insert(
            id,
            Surface {
                x: spec.x,
                y: spec.y,
                width: spec.width,
                height: spec.height,
                title: spec.title.clone(),
                visible: spec.visible,
                focused: false,
                frame: None,
                presents: 0,
            },
        );
        Ok(SurfaceId(id))
    }

    fn destroy_surface(&self, id: SurfaceId) {
        self.state
            .lock()
            .expect("headless mutex")
            .surfaces
            .remove(&id.0);
    }

    fn resize_surface(&self, id: SurfaceId, width: u32, height: u32) -> Result<(), DisplayError> {
        self.with(id, |s| {
            s.width = width;
            s.height = height;
        })
    }

    fn set_title(&self, id: SurfaceId, title: &str) -> Result<(), DisplayError> {
        self.with(id, |s| s.title = title.to_string())
    }

    fn set_visible(&self, id: SurfaceId, visible: bool) -> Result<(), DisplayError> {
        self.with(id, |s| s.visible = visible)
    }

    fn move_surface(&self, id: SurfaceId, x: i32, y: i32) -> Result<(), DisplayError> {
        self.with(id, |s| {
            s.x = x;
            s.y = y;
        })
    }

    /// Granted at once, as a window manager with nothing else to do would:
    /// whichever surface had the focus loses it, and both are reported.
    fn focus_surface(&self, id: SurfaceId) -> Result<(), DisplayError> {
        let previous = {
            let state = self.state.lock().expect("headless mutex");
            if !state.surfaces.contains_key(&id.0) {
                return Err(DisplayError::NoSuchSurface);
            }
            state
                .surfaces
                .iter()
                .find(|(_, s)| s.focused)
                .map(|(other, _)| SurfaceId(*other))
        };
        if previous == Some(id) {
            return Ok(());
        }
        if let Some(previous) = previous {
            self.inject(previous, DisplayEvent::Focus { focused: false });
        }
        self.inject(id, DisplayEvent::Focus { focused: true });
        Ok(())
    }

    fn set_event_handler(&self, handler: EventHandler) {
        *self.handler.lock().expect("headless mutex") = Some(handler);
    }

    fn present(&self, id: SurfaceId, frame: Frame<'_>) -> Result<(), DisplayError> {
        if frame.pixels.len() != frame.width as usize * frame.height as usize * 4 {
            return Err(DisplayError::BadFrame);
        }
        self.with(id, |s| {
            s.frame = Some((frame.width, frame.height, frame.pixels.to_vec()));
            s.presents += 1;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> SurfaceSpec {
        SurfaceSpec {
            x: 10,
            y: 20,
            width: 2,
            height: 1,
            title: "t".into(),
            owner: None,
            visible: false,
            decorations: true,
            transparent: false,
            active: true,
        }
    }

    #[test]
    fn a_surface_keeps_its_state_and_last_frame() {
        let d = HeadlessDisplay::new();
        let id = d.create_surface(&spec()).unwrap();
        d.set_title(id, "hello").unwrap();
        d.set_visible(id, true).unwrap();
        let pixels = [1, 2, 3, 255, 4, 5, 6, 255];
        d.present(
            id,
            Frame {
                width: 2,
                height: 1,
                pixels: &pixels,
            },
        )
        .unwrap();
        let s = d.surface(id).unwrap();
        assert_eq!(
            (s.title.as_str(), s.visible, s.presents),
            ("hello", true, 1)
        );
        assert_eq!(s.pixel(1, 0), Some(0xFF06_0504));
        assert_eq!(s.pixel(2, 0), None);
    }

    #[test]
    fn injected_events_change_the_surface_and_reach_the_handler() {
        let d = HeadlessDisplay::new();
        let id = d.create_surface(&spec()).unwrap();
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        d.set_event_handler(std::sync::Arc::new(move |id, e| {
            sink.lock().unwrap().push((id, e))
        }));
        let resize = DisplayEvent::Resized {
            width: 7,
            height: 9,
        };
        assert!(d.inject(id, resize));
        assert_eq!(
            (d.surface(id).unwrap().width, d.surface(id).unwrap().height),
            (7, 9)
        );
        d.move_surface(id, 3, 4).unwrap();
        assert_eq!((d.surface(id).unwrap().x, d.surface(id).unwrap().y), (3, 4));
        assert_eq!(*seen.lock().unwrap(), vec![(id, resize)]);
    }

    #[test]
    fn bad_frames_and_missing_surfaces_are_errors() {
        let d = HeadlessDisplay::new();
        let id = d.create_surface(&spec()).unwrap();
        let short = Frame {
            width: 2,
            height: 1,
            pixels: &[0; 4],
        };
        assert_eq!(d.present(id, short), Err(DisplayError::BadFrame));
        d.destroy_surface(id);
        d.destroy_surface(id); // gone already: not an error
        assert_eq!(d.set_title(id, "x"), Err(DisplayError::NoSuchSurface));
        assert!(d.surfaces().is_empty());
    }
}
