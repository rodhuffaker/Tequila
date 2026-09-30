//! Horizontal rebar containers. Band state belongs to the native window;
//! placement and notifications use the ordinary window machinery.
use super::window::{self, GuestExit, Scratch};
use super::{controls, paint, place, state::ProcessState};
use tequila_gdi::{Rect, GLYPH_HEIGHT, GLYPH_WIDTH};
use tequila_host::Host;

const INSERT_A: u32 = 0x401;
const DELETE: u32 = 0x402;
const GET_BAR: u32 = 0x403;
const SET_BAR: u32 = 0x404;
const SET_A: u32 = 0x406;
const GET_RECT: u32 = 0x409;
const INSERT_W: u32 = 0x40a;
const SET_W: u32 = 0x40b;
const COUNT: u32 = 0x40c;
const ROW_COUNT: u32 = 0x40d;
const ROW_HEIGHT: u32 = 0x40e;
const ID_INDEX: u32 = 0x410;
const SET_BACK: u32 = 0x413;
const GET_BACK: u32 = 0x414;
const SET_FORE: u32 = 0x415;
const GET_FORE: u32 = 0x416;
const HEIGHT: u32 = 0x41b;
const GET_W: u32 = 0x41c;
const GET_A: u32 = 0x41d;
const SHOW: u32 = 0x423;
const MOVE: u32 = 0x427;
const HIDDEN: u32 = 8;
const DEFAULT_COLOR: u32 = 0xff00_0000;
const MAX_BANDS: usize = 256;
const MAX_DIMENSION: u32 = 65535;

#[derive(Clone, Debug)]
struct Band {
    style: u32,
    fore: u32,
    back: u32,
    text: String,
    child: u64,
    min_width: u32,
    min_height: u32,
    width: u32,
    id: u32,
    ideal: u32,
    data: u64,
    header: Option<u32>,
    rect: Rect,
    header_width: i32,
    row: usize,
}
impl Default for Band {
    fn default() -> Self {
        Self {
            style: 0,
            fore: DEFAULT_COLOR,
            back: DEFAULT_COLOR,
            text: String::new(),
            child: 0,
            min_width: 0,
            min_height: 0,
            width: 0,
            id: 0,
            ideal: 0,
            data: 0,
            header: None,
            rect: Rect::default(),
            header_width: 0,
            row: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Rebar {
    bands: Vec<Band>,
    rows: Vec<i32>,
    height: i32,
    back: u32,
    fore: u32,
    laying_out: bool,
    dirty: bool,
}
impl Default for Rebar {
    fn default() -> Self {
        Self {
            bands: Vec::new(),
            rows: Vec::new(),
            height: 0,
            back: DEFAULT_COLOR,
            fore: DEFAULT_COLOR,
            laying_out: false,
            dirty: false,
        }
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn put32(b: &mut [u8], at: usize, value: u32) {
    b[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
fn put64(b: &mut [u8], at: usize, value: u64) {
    b[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// Sizes include the V3/V6 prefixes and the corresponding padded structures.
fn read_info<H: Host>(s: &ProcessState<'_, H>, ptr: u64) -> Option<Vec<u8>> {
    let size = s.host_u32(ptr)? as usize;
    if ![76, 80, 108, 112, 128].contains(&size) {
        return None;
    }
    let bytes = window::read_bytes(s, ptr, size)?;
    let mask = u32_at(&bytes, 4);
    if mask & !0xfff != 0 {
        return None;
    }
    for (flag, end) in [(0x200, 92), (0x400, 104), (0x800, 108)] {
        if mask & flag != 0 && size < end {
            return None;
        }
    }
    Some(bytes)
}

fn update_band<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    mut band: Band,
    b: &[u8],
    wide: bool,
) -> Option<Band> {
    let mask = u32_at(b, 4);
    if mask & 1 != 0 {
        let style = u32_at(b, 8);
        // Dragging, vertical/variable-height bands and chevrons need more protocols.
        if style & !(1 | 2 | 4 | HIDDEN | 0x80 | 0x100 | 0x400) != 0 {
            return None;
        }
        band.style = style;
    }
    if mask & 2 != 0 {
        band.fore = u32_at(b, 12);
        band.back = u32_at(b, 16);
    }
    if mask & 4 != 0 {
        let text = u64_at(b, 24);
        band.text = if text == 0 {
            String::new()
        } else {
            window::read_text(s, wide, text)?
        };
    }
    if mask & 8 != 0 && u32_at(b, 36) != u32::MAX {
        return None;
    }
    if mask & 0x80 != 0 && u64_at(b, 64) != 0 {
        return None;
    }
    if mask & 0x10 != 0 {
        band.child = u64_at(b, 40);
        if band.child != 0 && !controls::info(s, band.child).is_some_and(|i| i.parent == hwnd) {
            return None;
        }
    }
    if mask & 0x20 != 0 {
        band.min_width = u32_at(b, 48);
        band.min_height = u32_at(b, 52);
    }
    if mask & 0x40 != 0 {
        band.width = u32_at(b, 56);
    }
    if mask & 0x100 != 0 {
        band.id = u32_at(b, 72);
    }
    if mask & 0x200 != 0 {
        band.ideal = u32_at(b, 88);
    }
    if mask & 0x400 != 0 {
        band.data = u64_at(b, 96);
    }
    if mask & 0x800 != 0 {
        band.header = Some(u32_at(b, 104));
    }
    if [
        band.min_width,
        band.min_height,
        band.width,
        band.ideal,
        band.header.unwrap_or(0),
    ]
    .iter()
    .any(|v| *v > MAX_DIMENSION)
    {
        return None;
    }
    Some(band)
}

/// A deterministic horizontal layout. Rows wrap at the available width;
/// RBBS_BREAK forces a new row. Every band in a row gets the row's height.
fn arrange(bands: &mut [Band], width: i32) -> (Vec<i32>, i32) {
    let width = width.max(1);
    let mut heights = Vec::new();
    let (mut x, mut row) = (0i32, 0usize);
    for band in bands.iter_mut() {
        band.rect = Rect::default();
        if band.style & HIDDEN != 0 {
            continue;
        }
        let title = if band.style & 0x400 == 0 {
            controls::text_width(&band.text)
        } else {
            0
        };
        let grip = if band.style & (2 | 0x100) == 0 { 8 } else { 0 };
        band.header_width = band.header.map_or(title + grip + 4, |h| h as i32);
        let requested = (band.width as i32).max(band.min_width as i32 + band.header_width + 4);
        let length = requested
            .min(width)
            .max(band.min_width as i32 + band.header_width + 4)
            .max(1);
        if x != 0 && (band.style & 1 != 0 || x + length > width) {
            row += 1;
            x = 0;
        }
        if heights.len() <= row {
            heights.push(0);
        }
        heights[row] = heights[row].max((band.min_height as i32).max(GLYPH_HEIGHT) + 4);
        band.row = row;
        band.rect = Rect::new(x, 0, x + length, 0);
        x += length + 2;
    }
    let mut tops = Vec::new();
    let mut total = 0;
    for height in &heights {
        tops.push(total);
        total += height + 2;
    }
    for band in bands {
        if band.style & HIDDEN == 0 {
            band.rect.top = tops[band.row];
            band.rect.bottom = band.rect.top + heights[band.row];
        }
    }
    (heights, (total - 2).max(0))
}

struct LayoutGuard<'s, 'h, H: Host> {
    state: &'s ProcessState<'h, H>,
    hwnd: u64,
}
impl<H: Host> Drop for LayoutGuard<'_, '_, H> {
    fn drop(&mut self) {
        // A callback may have destroyed the rebar. Do not recreate its state.
        if let Some(control) = self
            .state
            .controls
            .lock()
            .expect("controls mutex")
            .get_mut(&self.hwnd)
        {
            control.rebar.laying_out = false;
        }
    }
}

fn layout<H: Host>(s: &ProcessState<'_, H>, hwnd: u64) -> Result<(), GuestExit> {
    if !controls::with(s, hwnd, |c| {
        c.rebar.dirty = true;
        if c.rebar.laying_out {
            false
        } else {
            c.rebar.laying_out = true;
            true
        }
    }) {
        return Ok(());
    }
    let _guard = LayoutGuard { state: s, hwnd };
    loop {
        let Some(info) = controls::info(s, hwnd) else {
            return Ok(());
        };
        let (parent, own) = {
            let ws = s.windows.lock().expect("windows mutex");
            (ws.client_rect(info.parent), ws.window(hwnd).map(|w| w.rect))
        };
        let own = own.unwrap_or_default();
        let width = if info.style & 4 == 0 {
            parent.map_or(own.width(), |r| r.width())
        } else {
            own.width()
        };
        let (bands, height, changed) = controls::with(s, hwnd, |c| {
            c.rebar.dirty = false;
            let (rows, height) = arrange(&mut c.rebar.bands, width);
            let changed = c.rebar.height != height;
            c.rebar.rows = rows;
            c.rebar.height = height;
            (c.rebar.bands.clone(), height, changed)
        });
        if info.style & 4 == 0 {
            let y = if info.style & 3 == 3 {
                parent.map_or(0, |r| r.height().saturating_sub(height))
            } else {
                0
            };
            place::place(
                s,
                hwnd,
                Rect::new(0, y, width.max(0), y.saturating_add(height)),
                false,
            )
            .map_err(GuestExit)?;
        }
        for band in &bands {
            if !s.windows.lock().expect("windows mutex").is_window(hwnd) {
                return Ok(());
            }
            let still_attached = controls::with(s, hwnd, |c| {
                c.rebar.bands.iter().any(|b| b.child == band.child)
            });
            if band.child == 0 || !still_attached {
                continue;
            }
            window::show(s, band.child, band.style & HIDDEN == 0);
            if band.style & HIDDEN == 0 {
                let r = band.rect;
                let left = (r.left + band.header_width + 2).min(r.right);
                place::place(
                    s,
                    band.child,
                    Rect::new(left, r.top + 2, (r.right - 2).max(left), r.bottom - 2),
                    false,
                )
                .map_err(GuestExit)?;
            }
        }
        if !s.windows.lock().expect("windows mutex").is_window(hwnd) {
            return Ok(());
        }
        paint::invalidate(s, hwnd);
        if changed {
            let mut hdr = Vec::new();
            hdr.extend(hwnd.to_le_bytes());
            hdr.extend(info.id.to_le_bytes());
            hdr.extend((-831i32).to_le_bytes());
            hdr.extend([0; 4]);
            if let Ok(hdr) = Scratch::new(s, &hdr) {
                window::send_notice(s, info.parent, 0x4e, info.id, hdr.addr())
                    .map_err(GuestExit)?;
            }
        }
        if !s.windows.lock().expect("windows mutex").is_window(hwnd) {
            return Ok(());
        }
        if !controls::with(s, hwnd, |c| c.rebar.dirty) {
            return Ok(());
        }
    }
}

pub(super) fn proc<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    message: u32,
    w: u64,
    l: u64,
) -> Result<u64, GuestExit> {
    match message {
        1 | 5 => {
            layout(s, hwnd)?;
            Ok(0)
        }
        GET_BAR | SET_BAR => {
            let Some(mut b) = window::read_bytes(s, l, 16) else {
                return Ok(0);
            };
            if u32_at(&b, 0) != 16 || u32_at(&b, 4) & !1 != 0 {
                return Ok(0);
            }
            if message == SET_BAR {
                // There is no image-list backend. A zero list/no-list request is valid.
                Ok(u64::from(u32_at(&b, 4) == 0 || u64_at(&b, 8) == 0))
            } else {
                if u32_at(&b, 4) & 1 != 0 {
                    put64(&mut b, 8, 0);
                }
                Ok(u64::from(s.host.write(l as usize, &b).is_ok()))
            }
        }
        INSERT_A | INSERT_W | SET_A | SET_W => {
            let insert = matches!(message, INSERT_A | INSERT_W);
            let Some(b) = read_info(s, l) else {
                return Ok(0);
            };
            let old = controls::with(s, hwnd, |c| {
                let count = c.rebar.bands.len();
                let index = if insert && w as u32 == u32::MAX {
                    count
                } else {
                    w as usize
                };
                if (insert && (count >= MAX_BANDS || index > count)) || (!insert && index >= count)
                {
                    return None;
                }
                Some((
                    index,
                    if insert {
                        Band::default()
                    } else {
                        c.rebar.bands[index].clone()
                    },
                ))
            });
            let Some((index, old)) = old else {
                return Ok(0);
            };
            let Some(band) = update_band(s, hwnd, old, &b, matches!(message, INSERT_W | SET_W))
            else {
                return Ok(0);
            };
            let accepted = controls::with(s, hwnd, |c| {
                if band.child != 0
                    && c.rebar
                        .bands
                        .iter()
                        .enumerate()
                        .any(|(i, b)| (insert || i != index) && b.child == band.child)
                {
                    return false;
                }
                if insert {
                    c.rebar.bands.insert(index, band);
                } else {
                    c.rebar.bands[index] = band;
                }
                true
            });
            if accepted {
                layout(s, hwnd)?;
            }
            Ok(u64::from(accepted))
        }
        GET_A | GET_W => {
            let Some(mut b) = read_info(s, l) else {
                return Ok(0);
            };
            let Some(band) = controls::with(s, hwnd, |c| c.rebar.bands.get(w as usize).cloned())
            else {
                return Ok(0);
            };
            let mask = u32_at(&b, 4);
            if mask & 4 != 0 {
                if window::write_truncated(
                    s,
                    message == GET_W,
                    &band.text,
                    u64_at(&b, 24),
                    u64::from(u32_at(&b, 32)),
                )
                .is_none()
                {
                    return Ok(0);
                }
            }
            for (flag, at, value) in [
                (1, 8, band.style),
                (2, 12, band.fore),
                (2, 16, band.back),
                (8, 36, u32::MAX),
                (0x20, 48, band.min_width),
                (0x20, 52, band.min_height),
                (0x40, 56, band.rect.width().max(0) as u32),
                (0x100, 72, band.id),
                (0x200, 88, band.ideal),
                (0x800, 104, band.header.unwrap_or(band.header_width as u32)),
            ] {
                if mask & flag != 0 {
                    put32(&mut b, at, value);
                }
            }
            if mask & 0x10 != 0 {
                put64(&mut b, 40, band.child);
            }
            if mask & 0x80 != 0 {
                put64(&mut b, 64, 0);
            }
            if mask & 0x400 != 0 {
                put64(&mut b, 96, band.data);
            }
            if mask & 0x20 != 0 && b.len() >= 88 {
                put32(&mut b, 76, band.min_height);
                put32(&mut b, 80, band.min_height);
                put32(&mut b, 84, 1);
            }
            Ok(u64::from(s.host.write(l as usize, &b).is_ok()))
        }
        DELETE | SHOW | MOVE => {
            let changed = controls::with(s, hwnd, |c| {
                let bands = &mut c.rebar.bands;
                if w as usize >= bands.len() || (message == MOVE && l as usize >= bands.len()) {
                    return false;
                }
                match message {
                    DELETE => {
                        bands.remove(w as usize);
                    }
                    SHOW => {
                        if l != 0 {
                            bands[w as usize].style &= !HIDDEN;
                        } else {
                            bands[w as usize].style |= HIDDEN;
                        }
                    }
                    MOVE => {
                        let band = bands.remove(w as usize);
                        bands.insert(l as usize, band);
                    }
                    _ => unreachable!(),
                }
                true
            });
            if changed {
                layout(s, hwnd)?;
            }
            Ok(u64::from(changed))
        }
        COUNT => Ok(controls::with(s, hwnd, |c| c.rebar.bands.len() as u64)),
        ROW_COUNT => Ok(controls::with(s, hwnd, |c| c.rebar.rows.len() as u64)),
        ROW_HEIGHT => Ok(controls::with(s, hwnd, |c| {
            c.rebar.rows.get(w as usize).copied().unwrap_or(0) as u64
        })),
        HEIGHT => Ok(controls::with(s, hwnd, |c| c.rebar.height as u64)),
        ID_INDEX => Ok(controls::with(s, hwnd, |c| {
            c.rebar
                .bands
                .iter()
                .position(|b| b.id == w as u32)
                .map_or(u64::MAX, |i| i as u64)
        })),
        GET_RECT => {
            let Some(rect) =
                controls::with(s, hwnd, |c| c.rebar.bands.get(w as usize).map(|b| b.rect))
            else {
                return Ok(0);
            };
            let bytes: Vec<_> = [rect.left, rect.top, rect.right, rect.bottom]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect();
            Ok(u64::from(s.host.write(l as usize, &bytes).is_ok()))
        }
        SET_BACK | SET_FORE | GET_BACK | GET_FORE => {
            let old = controls::with(s, hwnd, |c| {
                let field = if matches!(message, SET_BACK | GET_BACK) {
                    &mut c.rebar.back
                } else {
                    &mut c.rebar.fore
                };
                let old = *field;
                if matches!(message, SET_BACK | SET_FORE) {
                    *field = l as u32;
                }
                old
            });
            if matches!(message, SET_BACK | SET_FORE) {
                paint::invalidate(s, hwnd);
            }
            Ok(u64::from(old))
        }
        0x111 | 0x4e | 0x2b | 0x2c | 0x2d | 0x2e | 0x2f | 0x39 => {
            let Some(info) = controls::info(s, hwnd) else {
                return Ok(0);
            };
            window::send_notice(s, info.parent, message, w, l).map_err(GuestExit)
        }
        controls::WM_PAINT => {
            let rebar = controls::with(s, hwnd, |c| c.rebar.clone());
            let color = |given, fallback| {
                if given == DEFAULT_COLOR {
                    controls::color(fallback)
                } else {
                    given
                }
            };
            paint::paint_native(s, hwnd, |canvas| {
                canvas.fill(
                    &Rect::new(0, 0, canvas.width, canvas.height),
                    color(rebar.back, controls::COLOR_BTNFACE),
                );
                for band in &rebar.bands {
                    if band.style & HIDDEN != 0 {
                        continue;
                    }
                    let r = band.rect;
                    canvas.fill(
                        &r,
                        color(
                            if band.back == DEFAULT_COLOR {
                                rebar.back
                            } else {
                                band.back
                            },
                            controls::COLOR_BTNFACE,
                        ),
                    );
                    let grip = if band.style & (2 | 0x100) == 0 { 8 } else { 0 };
                    if grip != 0 && band.header_width >= grip {
                        for x in [r.left + 2, r.left + 5] {
                            canvas.line(
                                x,
                                r.top + 3,
                                x,
                                r.bottom - 4,
                                controls::color(controls::COLOR_BTNSHADOW),
                            );
                        }
                    }
                    if band.style & 0x400 == 0 {
                        let capacity =
                            ((band.header_width - grip - 4).max(0) / GLYPH_WIDTH) as usize;
                        let text: String = band.text.chars().take(capacity).collect();
                        canvas.text(
                            r.left + grip + 2,
                            r.top + 2,
                            &text,
                            color(
                                if band.fore == DEFAULT_COLOR {
                                    rebar.fore
                                } else {
                                    band.fore
                                },
                                controls::COLOR_BTNTEXT,
                            ),
                            None,
                        );
                    }
                }
            });
            Ok(0)
        }
        _ => controls::other(s, hwnd, message, w, l),
    }
}
