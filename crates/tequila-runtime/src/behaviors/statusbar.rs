//! Native status bars: part text, geometry, and CreateStatusWindowA/W.
use super::window::{self, ClassName, CreateError, GuestExit, NewWindow, Scratch};
use super::{controls, paint, place, state::ProcessState};
use crate::{evidence::Evidence, registry::Registry};
use std::sync::Arc;
use tequila_gdi::{Rect, GLYPH_HEIGHT, GLYPH_WIDTH};
use tequila_host::Host;
use tequila_window::Placement;

const CLASS: &str = "msctls_statusbar32";
const SIMPLE_ID: usize = 255;
const WM_CREATE: u32 = 1;
const WM_SIZE: u32 = 5;
const WM_GETTEXT: u32 = 13;
const WM_GETTEXTLENGTH: u32 = 14;
const SB_SETTEXTA: u32 = 0x401;
const SB_GETTEXTA: u32 = 0x402;
const SB_GETTEXTLENGTHA: u32 = 0x403;
const SB_SETPARTS: u32 = 0x404;
const SB_GETPARTS: u32 = 0x406;
const SB_GETBORDERS: u32 = 0x407;
const SB_SETMINHEIGHT: u32 = 0x408;
const SB_SIMPLE: u32 = 0x409;
const SB_GETRECT: u32 = 0x40a;
const SB_SETTEXTW: u32 = 0x40b;
const SB_GETTEXTLENGTHW: u32 = 0x40c;
const SB_GETTEXTW: u32 = 0x40d;
const SB_ISSIMPLE: u32 = 0x40e;

#[derive(Debug, Clone, Default)]
struct Part {
    text: String,
    flags: u32,
}

#[derive(Debug, Clone)]
pub(super) struct Status {
    edges: Vec<i32>,
    parts: Vec<Part>,
    simple_part: Part,
    simple: bool,
    min_height: i32,
}
impl Default for Status {
    fn default() -> Self {
        Self {
            edges: vec![-1],
            parts: vec![Part::default()],
            simple_part: Part::default(),
            simple: false,
            min_height: 0,
        }
    }
}
impl Status {
    fn part(&self, index: usize) -> Option<&Part> {
        if index == SIMPLE_ID {
            Some(&self.simple_part)
        } else {
            self.parts.get(index)
        }
    }
    fn part_mut(&mut self, index: usize) -> Option<&mut Part> {
        if index == SIMPLE_ID {
            Some(&mut self.simple_part)
        } else {
            self.parts.get_mut(index)
        }
    }
    fn rect(&self, index: usize, width: i32, height: i32) -> Option<Rect> {
        let edge = *self.edges.get(index)?;
        let left = if index == 0 {
            0
        } else {
            self.edges[index - 1].saturating_add(2)
        };
        Some(Rect::new(
            left,
            2,
            if edge == -1 { width } else { edge },
            height,
        ))
    }
}

fn layout<H: Host>(s: &ProcessState<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    let Some(info) = controls::info(s, hwnd) else {
        return Ok(());
    };
    if info.style & 4 != 0 {
        return Ok(());
    } // CCS_NORESIZE
    let parent = s
        .windows
        .lock()
        .expect("windows mutex")
        .client_rect(info.parent);
    let Some(parent) = parent else {
        return Ok(());
    };
    let height = controls::with(s, hwnd, |c| c.status.min_height.max(GLYPH_HEIGHT + 2) + 4);
    let y = if info.style & 3 == 1 {
        0
    } else {
        parent.height().saturating_sub(height)
    };
    place::place(
        s,
        hwnd,
        Rect::new(0, y, parent.width(), y.saturating_add(height)),
        false,
    )
    .map_err(GuestExit)?;
    paint::invalidate(s, hwnd);
    Ok(())
}

pub(super) fn proc<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    message: u32,
    w: u64,
    l: u64,
) -> Result<u64, GuestExit> {
    let unicode = controls::info(s, hwnd).is_some_and(|i| i.unicode);
    match message {
        WM_CREATE => {
            let text = window::window_text(s, hwnd).unwrap_or_default();
            controls::with(s, hwnd, |c| c.status.parts[0].text = text);
            layout(s, hwnd)?;
            Ok(0)
        }
        WM_SIZE => {
            layout(s, hwnd)?;
            Ok(0)
        }
        SB_SETPARTS => {
            if w == 0 || w > 256 {
                return Ok(0);
            }
            let Some(bytes) = window::read_bytes(s, l, w as usize * 4) else {
                return Ok(0);
            };
            let edges: Vec<_> = bytes
                .chunks_exact(4)
                .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
                .collect();
            // Invalid edge lists leave the previous parts and their text intact.
            if edges.iter().enumerate().any(|(i, e)| {
                (*e < 0 && !(*e == -1 && i + 1 == edges.len()))
                    || (i > 0 && *e != -1 && *e < edges[i - 1])
            }) {
                return Ok(0);
            }
            controls::with(s, hwnd, |c| {
                c.status.parts.resize(edges.len(), Part::default());
                c.status.edges = edges;
            });
            paint::invalidate(s, hwnd);
            Ok(1)
        }
        SB_GETPARTS => {
            let edges = controls::with(s, hwnd, |c| c.status.edges.clone());
            if w != 0 && l != 0 {
                let bytes: Vec<_> = edges
                    .iter()
                    .take(w.min(edges.len() as u64) as usize)
                    .flat_map(|e| e.to_le_bytes())
                    .collect();
                if s.host.write(l as usize, &bytes).is_err() {
                    return Ok(0);
                }
            }
            Ok(edges.len() as u64)
        }
        SB_SETTEXTA | SB_SETTEXTW | controls::WM_SETTEXT => {
            let (index, flags, wide) = if message == controls::WM_SETTEXT {
                (0, 0, unicode)
            } else {
                (
                    (w & 0xff) as usize,
                    w as u32 & 0xff00,
                    message == SB_SETTEXTW,
                )
            };
            // Owner draw and reading-direction variants need distinct protocols.
            if flags & !(0x100 | 0x200) != 0 {
                return Ok(0);
            }
            let text = if l == 0 {
                String::new()
            } else {
                let Some(text) = window::read_text(s, wide, l) else {
                    return Ok(0);
                };
                text
            };
            let changed = controls::with(s, hwnd, |c| {
                let Some(part) = c.status.part_mut(index) else {
                    return false;
                };
                *part = Part {
                    text: text.clone(),
                    flags,
                };
                true
            });
            if changed {
                if index == 0 {
                    window::set_window_text(s, hwnd, text);
                }
                paint::invalidate(s, hwnd);
            }
            Ok(u64::from(changed))
        }
        SB_GETTEXTA | SB_GETTEXTW | SB_GETTEXTLENGTHA | SB_GETTEXTLENGTHW | WM_GETTEXT
        | WM_GETTEXTLENGTH => {
            let window_message = matches!(message, WM_GETTEXT | WM_GETTEXTLENGTH);
            let index = if window_message { 0 } else { w as usize };
            let Some(part) = controls::with(s, hwnd, |c| c.status.part(index).cloned()) else {
                return Ok(0);
            };
            let wide = if window_message {
                unicode
            } else {
                matches!(message, SB_GETTEXTW | SB_GETTEXTLENGTHW)
            };
            let length = window::text_units(&part.text, wide);
            let copied = if matches!(message, SB_GETTEXTA | SB_GETTEXTW | WM_GETTEXT) {
                let capacity = if window_message { w } else { length + 1 };
                let Some(copied) = window::write_truncated(s, wide, &part.text, l, capacity) else {
                    return Ok(0);
                };
                copied
            } else {
                length
            };
            Ok((copied & 0xffff) | (u64::from(part.flags) << 16))
        }
        SB_GETBORDERS => {
            let bytes: Vec<_> = [0i32, 2, 2]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect();
            Ok(u64::from(s.host.write(l as usize, &bytes).is_ok()))
        }
        SB_GETRECT => {
            let rect = s
                .windows
                .lock()
                .expect("windows mutex")
                .client_rect(hwnd)
                .unwrap_or_default();
            let Some(part) = controls::with(s, hwnd, |c| {
                c.status.rect(w as usize, rect.width(), rect.height())
            }) else {
                return Ok(0);
            };
            let bytes: Vec<_> = [part.left, part.top, part.right, part.bottom]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect();
            Ok(u64::from(s.host.write(l as usize, &bytes).is_ok()))
        }
        SB_SETMINHEIGHT => {
            if w <= 65535 {
                controls::with(s, hwnd, |c| c.status.min_height = w as i32);
            }
            // The documented caller sends WM_SIZE to apply the new minimum.
            Ok(0)
        }
        SB_SIMPLE => {
            let changed = controls::with(s, hwnd, |c| {
                let old = c.status.simple;
                c.status.simple = w != 0;
                old != c.status.simple
            });
            if changed {
                paint::invalidate(s, hwnd);
                if let Some(info) = controls::info(s, hwnd) {
                    let mut hdr = Vec::new();
                    hdr.extend(hwnd.to_le_bytes());
                    hdr.extend(info.id.to_le_bytes());
                    hdr.extend((-880i32).to_le_bytes());
                    hdr.extend([0; 4]);
                    if let Ok(hdr) = Scratch::new(s, &hdr) {
                        window::send_notice(s, info.parent, 0x4e, info.id, hdr.addr())
                            .map_err(GuestExit)?;
                    }
                }
            }
            Ok(0)
        }
        SB_ISSIMPLE => Ok(controls::with(s, hwnd, |c| u64::from(c.status.simple))),
        controls::WM_PAINT => {
            let status = controls::with(s, hwnd, |c| c.status.clone());
            paint::paint_native(s, hwnd, |canvas| {
                canvas.fill(
                    &Rect::new(0, 0, canvas.width, canvas.height),
                    controls::color(controls::COLOR_BTNFACE),
                );
                let parts: Vec<_> = if status.simple {
                    vec![(
                        &status.simple_part,
                        Rect::new(0, 2, canvas.width, canvas.height),
                    )]
                } else {
                    status
                        .parts
                        .iter()
                        .enumerate()
                        .filter_map(|(i, p)| {
                            status.rect(i, canvas.width, canvas.height).map(|r| (p, r))
                        })
                        .collect()
                };
                for (part, rect) in parts {
                    if rect.width() <= 0 {
                        continue;
                    }
                    if part.flags & 0x100 == 0 {
                        let (top, bottom) = if part.flags & 0x200 != 0 {
                            (controls::COLOR_BTNHIGHLIGHT, controls::COLOR_BTNSHADOW)
                        } else {
                            (controls::COLOR_BTNSHADOW, controls::COLOR_BTNHIGHLIGHT)
                        };
                        canvas.line(
                            rect.left,
                            rect.top,
                            rect.right - 1,
                            rect.top,
                            controls::color(top),
                        );
                        canvas.line(
                            rect.left,
                            rect.top,
                            rect.left,
                            rect.bottom - 1,
                            controls::color(top),
                        );
                        canvas.line(
                            rect.left,
                            rect.bottom - 1,
                            rect.right - 1,
                            rect.bottom - 1,
                            controls::color(bottom),
                        );
                        canvas.line(
                            rect.right - 1,
                            rect.top,
                            rect.right - 1,
                            rect.bottom - 1,
                            controls::color(bottom),
                        );
                    }
                    let text: String = part
                        .text
                        .chars()
                        .take((rect.width().saturating_sub(4) / GLYPH_WIDTH).max(0) as usize)
                        .collect();
                    canvas.text(
                        rect.left + 2,
                        rect.top + 1,
                        &text,
                        controls::color(controls::COLOR_BTNTEXT),
                        None,
                    );
                }
            });
            Ok(0)
        }
        _ => controls::other(s, hwnd, message, w, l),
    }
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for (symbol, wide) in [
        ("CreateStatusWindowA", false),
        ("CreateStatusWindowW", true),
    ] {
        let s = state.clone();
        registry.register(
            "CONTROL.STATUS.CREATE",
            Evidence::Documented,
            &["comctl32.dll"],
            symbol,
            4,
            move |call| {
                let name_ptr = call.u64(1);
                let name = if name_ptr == 0 {
                    None
                } else {
                    let Some(name) = window::read_text(&s, wide, name_ptr) else {
                        return window::fail(&s, call, 0, 998);
                    };
                    Some(name)
                };
                let class = match Scratch::text(&s, CLASS, wide) {
                    Ok(c) => c,
                    Err(e) => return window::fail(&s, call, 0, e),
                };
                let instance = s
                    .modules
                    .lock()
                    .expect("modules mutex")
                    .first()
                    .map_or(0, |m| m.base);
                match window::create_window_with(
                    &s,
                    NewWindow {
                        ex_style: 0,
                        class: ClassName::Name(CLASS.to_string()),
                        class_ptr: class.addr(),
                        name,
                        name_ptr,
                        style: call.u64(0) as u32,
                        rect: Placement {
                            x: i32::MIN,
                            y: i32::MIN,
                            width: i32::MIN,
                            height: i32::MIN,
                        },
                        parent: call.u64(2),
                        menu: u64::from(call.u64(3) as u32),
                        instance,
                        param: 0,
                        wide,
                        unicode: None,
                    },
                ) {
                    Ok(hwnd) => call.set_return_u64(hwnd),
                    Err(CreateError::Code(e)) => window::fail(&s, call, 0, e),
                    Err(CreateError::Refused) => call.set_return_u64(0),
                    Err(CreateError::Exit(e)) => call.request_exit(e),
                }
            },
        );
    }
}
