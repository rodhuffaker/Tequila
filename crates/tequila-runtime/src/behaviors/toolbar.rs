//! Horizontal, image-free toolbar buttons. Image resources and image lists
//! fail explicitly until their rendering behavior is implemented.
use super::window::{self, ClassName, CreateError, GuestExit, NewWindow, Scratch};
use super::{controls, input, paint, place, state::ProcessState};
use crate::{evidence::Evidence, registry::Registry};
use std::sync::Arc;
use tequila_gdi::{Bitmap, Rect};
use tequila_host::Host;
use tequila_window::Placement;

const CLASS: &str = "ToolbarWindow32";
const LIMIT: usize = 256;
#[derive(Clone, Debug)]
struct Button {
    bytes: [u8; 32],
    text: String,
}
impl Button {
    fn id(&self) -> u32 {
        u32::from_le_bytes(self.bytes[4..8].try_into().unwrap())
    }
    fn image(&self) -> i32 {
        i32::from_le_bytes(self.bytes[..4].try_into().unwrap())
    }
    fn state(&self) -> u8 {
        self.bytes[8]
    }
    fn separator(&self) -> bool {
        self.bytes[9] & 1 != 0
    }
}
#[derive(Clone, Debug)]
pub(super) struct Toolbar {
    buttons: Vec<Button>,
    images: Vec<Bitmap>,
    size: (i32, i32),
    struct_size: u64,
    held: Option<u32>,
}
impl Default for Toolbar {
    fn default() -> Self {
        Self {
            buttons: Vec::new(),
            images: Vec::new(),
            size: (24, 22),
            struct_size: 0,
            held: None,
        }
    }
}
impl Toolbar {
    fn rect(&self, index: usize) -> Option<Rect> {
        let mut x = 0i32;
        for (i, b) in self.buttons.iter().enumerate() {
            let width = if b.state() & 8 != 0 {
                0
            } else if b.separator() {
                i32::from_le_bytes(b.bytes[..4].try_into().unwrap()).max(8)
            } else {
                self.size.0
            };
            let rect = Rect::new(x, 0, x.saturating_add(width), self.size.1);
            if i == index {
                return Some(rect);
            }
            x = rect.right;
        }
        None
    }
    fn index(&self, id: u32) -> Option<usize> {
        self.buttons.iter().position(|b| b.id() == id)
    }
    fn hit(&self, l: u64) -> Option<u32> {
        let x = l as u16 as i16 as i32;
        let y = (l >> 16) as u16 as i16 as i32;
        self.buttons.iter().enumerate().find_map(|(i, b)| {
            let r = self.rect(i)?;
            (!b.separator()
                && b.state() & 12 == 4
                && x >= r.left
                && x < r.right
                && y >= r.top
                && y < r.bottom)
                .then_some(b.id())
        })
    }
}
fn read_buttons<H: Host>(
    s: &ProcessState<'_, H>,
    ptr: u64,
    count: u64,
    wide: bool,
    image_count: usize,
) -> Option<Vec<Button>> {
    if count > LIMIT as u64 {
        return None;
    }
    if count == 0 {
        return Some(Vec::new());
    }
    let raw = window::read_bytes(s, ptr, count as usize * 32)?;
    raw.chunks_exact(32)
        .map(|b| {
            let bytes: [u8; 32] = b.try_into().unwrap();
            let image = i32::from_le_bytes(bytes[..4].try_into().unwrap());
            if bytes[9] & !0x41 != 0 {
                return None;
            }
            if bytes[9] & 1 == 0 && image != -2 && !(0..image_count as i32).contains(&image) {
                return None;
            }
            if bytes[9] & 1 != 0 && !(0..=65535).contains(&image) {
                return None;
            }
            let string = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
            let text = if string == 0 || string == u64::MAX {
                String::new()
            } else if string <= 0xffff {
                return None;
            } else {
                window::read_text(s, wide, string)?
            };
            Some(Button { bytes, text })
        })
        .collect()
}
fn layout<H: Host>(s: &ProcessState<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    let Some(info) = controls::info(s, hwnd) else {
        return Ok(());
    };
    if info.style & 4 != 0 {
        return Ok(());
    }
    let parent = s
        .windows
        .lock()
        .expect("windows mutex")
        .client_rect(info.parent);
    if let Some(parent) = parent {
        let height = controls::with(s, hwnd, |c| c.toolbar.size.1);
        let y = if info.style & 3 == 3 {
            parent.height().saturating_sub(height)
        } else {
            0
        };
        place::place(s, hwnd, Rect::new(0, y, parent.width(), y + height), false)
            .map_err(GuestExit)?;
    }
    Ok(())
}
pub(super) fn proc<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    message: u32,
    w: u64,
    l: u64,
) -> Result<u64, GuestExit> {
    match message {
        1 | 5 | 0x421 => {
            layout(s, hwnd)?;
            Ok(0)
        }
        0x41e => {
            controls::with(s, hwnd, |c| c.toolbar.struct_size = w);
            Ok(0)
        }
        0x414 | 0x444 | 0x415 | 0x443 => {
            let old = controls::with(s, hwnd, |c| c.toolbar.clone());
            let insert = message == 0x415 || message == 0x443;
            let count = if insert { 1 } else { w };
            if old.struct_size != 32
                || count > LIMIT as u64
                || old.buttons.len() + count as usize > LIMIT
                || (insert && w > old.buttons.len() as u64)
            {
                return Ok(0);
            }
            let Some(buttons) = read_buttons(
                s,
                l,
                count,
                message == 0x444 || message == 0x443,
                controls::with(s, hwnd, |c| c.toolbar.images.len()),
            ) else {
                return Ok(0);
            };
            controls::with(s, hwnd, |c| {
                if insert {
                    c.toolbar.buttons.splice(w as usize..w as usize, buttons);
                } else {
                    c.toolbar.buttons.extend(buttons);
                }
            });
            paint::invalidate(s, hwnd);
            Ok(1)
        }
        0x416 => {
            let ok = controls::with(s, hwnd, |c| {
                if w >= c.toolbar.buttons.len() as u64 {
                    false
                } else {
                    c.toolbar.buttons.remove(w as usize);
                    true
                }
            });
            if ok {
                paint::invalidate(s, hwnd);
            }
            Ok(u64::from(ok))
        }
        0x417 => {
            let b = controls::with(s, hwnd, |c| c.toolbar.buttons.get(w as usize).cloned());
            Ok(u64::from(b.is_some_and(|b| {
                s.host.write(l as usize, &b.bytes).is_ok()
            })))
        }
        0x418 => Ok(controls::with(s, hwnd, |c| c.toolbar.buttons.len() as u64)),
        0x419 => Ok(controls::with(s, hwnd, |c| {
            c.toolbar.index(w as u32).map_or(u64::MAX, |i| i as u64)
        })),
        0x41d | 0x433 => {
            let r = controls::with(s, hwnd, |c| {
                let i = if message == 0x433 {
                    c.toolbar.index(w as u32)?
                } else {
                    usize::try_from(w).ok()?
                };
                c.toolbar.rect(i)
            });
            let Some(r) = r else {
                return Ok(0);
            };
            let bytes: Vec<_> = [r.left, r.top, r.right, r.bottom]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect();
            Ok(u64::from(s.host.write(l as usize, &bytes).is_ok()))
        }
        0x41f => {
            let size = ((l & 0xffff) as i32, ((l >> 16) & 0xffff) as i32);
            if size.0 == 0 || size.1 == 0 {
                return Ok(0);
            }
            controls::with(s, hwnd, |c| c.toolbar.size = size);
            layout(s, hwnd)?;
            paint::invalidate(s, hwnd);
            Ok(1)
        }
        0x43a => Ok(controls::with(s, hwnd, |c| {
            c.toolbar.size.0 as u64 | ((c.toolbar.size.1 as u64) << 16)
        })),
        0x413 => Ok(u64::MAX), // TB_ADDBITMAP: unsupported, rather than image index zero.
        0x409..=0x40d => Ok(controls::with(s, hwnd, |c| {
            let Some(i) = c.toolbar.index(w as u32) else {
                return 0;
            };
            let bit = match message {
                0x409 => 4,
                0x40a => 1,
                0x40b => 2,
                0x40c => 8,
                _ => 16,
            };
            u64::from(c.toolbar.buttons[i].state() & bit != 0)
        })),
        0x412 => Ok(controls::with(s, hwnd, |c| {
            c.toolbar
                .index(w as u32)
                .map_or(u64::MAX, |i| c.toolbar.buttons[i].state() as u64)
        })),
        0x401..=0x404 | 0x411 => {
            let ok = controls::with(s, hwnd, |c| {
                let Some(i) = c.toolbar.index(w as u32) else {
                    return false;
                };
                let state = &mut c.toolbar.buttons[i].bytes[8];
                if message == 0x411 {
                    *state = l as u8;
                } else {
                    let bit = match message {
                        0x401 => 4,
                        0x402 => 1,
                        0x403 => 2,
                        _ => 8,
                    };
                    if l & 0xffff != 0 {
                        *state |= bit;
                    } else {
                        *state &= !bit;
                    }
                }
                true
            });
            if ok {
                paint::invalidate(s, hwnd);
            }
            Ok(u64::from(ok))
        }
        input::WM_LBUTTONDOWN => {
            let hit = controls::with(s, hwnd, |c| c.toolbar.hit(l));
            if controls::enabled(s, hwnd) && hit.is_some() {
                controls::with(s, hwnd, |c| c.toolbar.held = hit);
                input::set_capture(s, hwnd).map_err(GuestExit)?;
            }
            Ok(0)
        }
        input::WM_LBUTTONUP => {
            let (held, hit) =
                controls::with(s, hwnd, |c| (c.toolbar.held.take(), c.toolbar.hit(l)));
            if held.is_some() {
                input::set_capture(s, 0).map_err(GuestExit)?;
                if held == hit && controls::enabled(s, hwnd) {
                    if let Some(info) = controls::info(s, hwnd) {
                        window::send_notice(
                            s,
                            info.parent,
                            0x111,
                            held.unwrap() as u64 & 0xffff,
                            hwnd,
                        )
                        .map_err(GuestExit)?;
                    }
                }
            }
            Ok(0)
        }
        0x215 => {
            controls::with(s, hwnd, |c| c.toolbar.held = None);
            Ok(0)
        }
        controls::WM_PAINT => {
            let bar = controls::with(s, hwnd, |c| c.toolbar.clone());
            paint::paint_native(s, hwnd, |canvas| {
                canvas.fill(
                    &Rect::new(0, 0, canvas.width, canvas.height),
                    controls::color(controls::COLOR_BTNFACE),
                );
                for (i, b) in bar.buttons.iter().enumerate() {
                    if b.state() & 8 != 0 || b.separator() {
                        continue;
                    }
                    let r = bar.rect(i).unwrap();
                    if b.image() >= 0 {
                        if let Some(bitmap) = bar.images.get(b.image() as usize) {
                            let left = r.left + (r.width() - bitmap.width() as i32) / 2;
                            let top = r.top + (r.height() - bitmap.height() as i32) / 2;
                            canvas.bitmap(
                                &Rect::new(
                                    left,
                                    top,
                                    left + bitmap.width() as i32,
                                    top + bitmap.height() as i32,
                                ),
                                bitmap,
                            );
                        }
                    }
                    canvas.line(
                        r.left,
                        r.bottom - 1,
                        r.right - 1,
                        r.bottom - 1,
                        controls::color(controls::COLOR_BTNSHADOW),
                    );
                    let text: String = b
                        .text
                        .chars()
                        .take(((r.width() - 4).max(0) / tequila_gdi::GLYPH_WIDTH) as usize)
                        .collect();
                    canvas.text(
                        r.left + 2,
                        r.top + 3,
                        &text,
                        controls::color(if b.state() & 4 != 0 {
                            controls::COLOR_BTNTEXT
                        } else {
                            controls::COLOR_GRAYTEXT
                        }),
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
    let s = state.clone();
    registry.register(
        "CONTROL.TOOLBAR.CREATE",
        Evidence::Documented,
        &["comctl32.dll"],
        "CreateToolbarEx",
        13,
        move |call| {
            if call.u64(12) as u32 != 32 || (call.u64(7) as i32) < 0 {
                return window::fail(&s, call, 0, 87);
            }
            let n_bitmaps = call.u64(3) as u32 as usize;
            let dx_bitmap = call.u64(10) as i32;
            let dy_bitmap = call.u64(11) as i32;
            let images = if n_bitmaps == 0 {
                Vec::new()
            } else {
                let instance = call.u64(4);
                let resource = match super::resource::id(&s, false, call.u64(5)) {
                    Some(id) => id,
                    None => return window::fail(&s, call, 0, 1814),
                };
                let module = s
                    .modules
                    .lock()
                    .expect("modules mutex")
                    .iter()
                    .find(|m| m.base == instance)
                    .cloned();
                let Some(module) = module else {
                    return window::fail(&s, call, 0, 126);
                };
                let entry = match super::resource::find(
                    &module,
                    &tequila_pe::ResourceId::Id(2),
                    &resource,
                    0,
                ) {
                    Ok(entry) if entry.size <= 128 << 20 => {
                        (module.base + u64::from(entry.data_rva), entry.size as usize)
                    }
                    Ok(_) => return window::fail(&s, call, 0, 8),
                    Err(code) => return window::fail(&s, call, 0, code),
                };
                let Some(bytes) = window::read_bytes(&s, entry.0, entry.1) else {
                    return window::fail(&s, call, 0, 998);
                };
                let Some(strip) = Bitmap::from_dib(&bytes) else {
                    return window::fail(&s, call, 0, 87);
                };
                if dx_bitmap <= 0
                    || dy_bitmap <= 0
                    || dx_bitmap > strip.width() as i32
                    || dy_bitmap > strip.height() as i32
                    || (strip.width() as i32 / dx_bitmap) < n_bitmaps as i32
                {
                    return window::fail(&s, call, 0, 87);
                }
                let mut cells = Vec::with_capacity(n_bitmaps);
                for i in 0..n_bitmaps {
                    let rect = Rect::new(
                        i as i32 * dx_bitmap,
                        0,
                        (i as i32 + 1) * dx_bitmap,
                        dy_bitmap,
                    );
                    let Some(cell) = strip.crop(&rect) else {
                        return window::fail(&s, call, 0, 87);
                    };
                    cells.push(cell);
                }
                cells
            };
            let Some(buttons) = read_buttons(
                &s,
                call.u64(6),
                call.u64(7) as u32 as u64,
                false,
                images.len(),
            ) else {
                return window::fail(&s, call, 0, 87);
            };
            let size = (call.u64(8) as i32, call.u64(9) as i32);
            if size.0 < 0 || size.1 < 0 || size.0 > 65535 || size.1 > 65535 {
                return window::fail(&s, call, 0, 87);
            }
            let class = match Scratch::text(&s, CLASS, false) {
                Ok(c) => c,
                Err(e) => return window::fail(&s, call, 0, e),
            };
            match window::create_window_with(
                &s,
                NewWindow {
                    ex_style: 0,
                    class: ClassName::Name(CLASS.into()),
                    class_ptr: class.addr(),
                    name: None,
                    name_ptr: 0,
                    style: call.u64(1) as u32 | 0x4000_0000,
                    rect: Placement {
                        x: 0,
                        y: 0,
                        width: 0,
                        height: 0,
                    },
                    parent: call.u64(0),
                    menu: call.u64(2) as u32 as u64,
                    instance: 0,
                    param: 0,
                    wide: false,
                    unicode: None,
                },
            ) {
                Ok(hwnd) => {
                    controls::with(&s, hwnd, |c| {
                        c.toolbar.buttons = buttons;
                        c.toolbar.images = images;
                        c.toolbar.struct_size = 32;
                        if size.0 != 0 {
                            c.toolbar.size.0 = size.0;
                        }
                        if size.1 != 0 {
                            c.toolbar.size.1 = size.1;
                        }
                    });
                    match layout(&s, hwnd) {
                        Ok(()) => call.set_return_u64(hwnd),
                        Err(e) => call.request_exit(e.0),
                    }
                }
                Err(CreateError::Code(e)) => window::fail(&s, call, 0, e),
                Err(CreateError::Refused) => call.set_return_u64(0),
                Err(CreateError::Exit(e)) => call.request_exit(e),
            }
        },
    );
}
