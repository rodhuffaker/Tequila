//! The GDI+ drawing calls RootsMagic resolves dynamically for its forms.
//!
//! This software path covers window device contexts and HWND-backed graphics
//! objects. It intentionally implements the common solid brush, pen, shape,
//! and text calls used to paint UI; images and advanced path effects remain
//! outside this small surface.

use std::sync::Arc;

use tequila_gdi::{Bitmap, Font, Rect};
use tequila_host::Host;

use super::guest::read_wide;
use super::state::ProcessState;
use crate::evidence::Evidence;
use crate::registry::Registry;

const DLLS: &[&str] = &["gdiplus.dll"];
const OK: u64 = 0;
const INVALID_PARAMETER: u64 = 2;
const OUT_OF_MEMORY: u64 = 3;
const GRAPHICS_HDC: u64 = 0x5445_5155_494c_4844;
const GRAPHICS_HWND: u64 = 0x5445_5155_494c_4857;
const SOLID_BRUSH: u64 = 0x5445_5155_494c_4252;
const PEN: u64 = 0x5445_5155_494c_504e;
const FONT_FAMILY: u64 = 0x5445_5155_494c_4641;
const FONT: u64 = 0x5445_5155_494c_464f;
const PATH: u64 = 0x5445_5155_494c_5054;
const PATH_CAPACITY: usize = 64 * 1024;

fn trace_enabled<H: Host>(state: &ProcessState<'_, H>) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let enabled = |value: &str| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "" | "0" | "false" | "off"
            )
        };
        std::env::var_os("TEQUILA_GDIPLUS_TRACE")
            .is_some_and(|value| enabled(&value.to_string_lossy()))
            || state
                .env_get("TEQUILA_GDIPLUS_TRACE")
                .is_some_and(|value| enabled(&value))
    })
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for (name, output_index, magic, input_index) in [
        ("GdipCreateFromHDC", 1usize, GRAPHICS_HDC, 0usize),
        ("GdipCreateFromHWND", 1, GRAPHICS_HWND, 0),
        ("GdipCreateFromHDC2", 2, GRAPHICS_HDC, 0),
        ("GdipCreateFromHWNDICM", 2, GRAPHICS_HWND, 0),
    ] {
        let s = state.clone();
        registry.register(
            "GDI.PLUS.GRAPHICS.CREATE_WINDOW",
            Evidence::Inferred,
            DLLS,
            name,
            output_index + 1,
            move |call| {
                let target = call.u64(input_index);
                let output = call.u64(output_index) as usize;
                if target == 0 || output == 0 {
                    return call.set_return_u64(INVALID_PARAMETER);
                }
                if magic == GRAPHICS_HDC && super::paint::dc_of(&s, target).is_none() {
                    return call.set_return_u64(INVALID_PARAMETER);
                }
                if magic == GRAPHICS_HWND
                    && !s.windows.lock().expect("windows mutex").is_window(target)
                {
                    return call.set_return_u64(INVALID_PARAMETER);
                }
                let Ok(heap) = s.heaps.process_heap() else {
                    return call.set_return_u64(OUT_OF_MEMORY);
                };
                let Ok(object) = s.heaps.alloc(heap, 16, true) else {
                    return call.set_return_u64(OUT_OF_MEMORY);
                };
                let mut bytes = [0u8; 16];
                bytes[0..8].copy_from_slice(&magic.to_le_bytes());
                bytes[8..16].copy_from_slice(&target.to_le_bytes());
                if s.host.write(object, &bytes).is_err()
                    || s.host
                        .write(output, &(object as u64).to_le_bytes())
                        .is_err()
                {
                    let _ = s.heaps.free(heap, object);
                    return call.set_return_u64(INVALID_PARAMETER);
                }
                call.set_return_u64(OK);
            },
        );
    }

    // GpStatus GdipCreateSolidFill(ARGB color, GpSolidFill **brush).
    let s = state.clone();
    registry.register(
        "GDI.PLUS.BRUSH.CREATE",
        Evidence::Inferred,
        DLLS,
        "GdipCreateSolidFill",
        2,
        move |call| {
            call.set_return_u64(create_color_object(
                &s,
                call.u64(0) as u32,
                0.0,
                SOLID_BRUSH,
                call.u64(1),
            ));
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.PEN.CREATE",
        Evidence::Inferred,
        DLLS,
        "GdipCreatePen1",
        4,
        move |call| {
            call.set_return_u64(create_color_object(
                &s,
                call.u64(0) as u32,
                call.f32(1),
                PEN,
                call.u64(3),
            ));
        },
    );
    for (name, magic) in [("GdipDeleteBrush", SOLID_BRUSH), ("GdipDeletePen", PEN)] {
        let s = state.clone();
        registry.register(
            "GDI.PLUS.OBJECT.DELETE",
            Evidence::Inferred,
            DLLS,
            name,
            1,
            move |call| {
                delete_object(&s, call.u64(0) as usize, magic);
                call.set_return_u64(OK);
            },
        );
    }

    // RootsMagic creates a GDI+ font family and font before it draws text.
    // Returning a real guest object here lets its existing GdipDrawString
    // path proceed; the software renderer uses Tequila's bitmap face at the
    // requested size.
    for name in [
        "GdipCreateFontFamilyFromName",
        "GdipGetGenericFontFamilySansSerif",
        "GdipGetGenericFontFamilySerif",
        "GdipGetGenericFontFamilyMonospace",
    ] {
        let s = state.clone();
        let from_name = name == "GdipCreateFontFamilyFromName";
        registry.register(
            "GDI.PLUS.FONT.FAMILY.CREATE",
            Evidence::Inferred,
            DLLS,
            name,
            if from_name { 3 } else { 1 },
            move |call| {
                let output = call.u64(if from_name { 2 } else { 0 });
                if from_name {
                    let name_ptr = call.u64(0) as usize;
                    if name_ptr == 0 || read_wide(s.host, name_ptr, 256).is_err() {
                        return call.set_return_u64(INVALID_PARAMETER);
                    }
                }
                call.set_return_u64(create_tagged_object(&s, FONT_FAMILY, output, 16));
            },
        );
    }
    let s = state.clone();
    registry.register(
        "GDI.PLUS.FONT.CREATE",
        Evidence::Inferred,
        DLLS,
        "GdipCreateFont",
        5,
        move |call| {
            let family = call.u64(0) as usize;
            let mut tag = [0u8; 8];
            if family == 0
                || s.host.read(family, &mut tag).is_err()
                || u64::from_le_bytes(tag) != FONT_FAMILY
            {
                return call.set_return_u64(INVALID_PARAMETER);
            }
            let size = call.f32(1);
            if !size.is_finite() || size <= 0.0 {
                return call.set_return_u64(INVALID_PARAMETER);
            }
            let style = call.u64(2) as u32;
            let output = call.u64(4) as usize;
            call.set_return_u64(create_font_object(&s, size, style, output));
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.FONT.CREATE_FROM_LOGFONT",
        Evidence::Inferred,
        DLLS,
        "GdipCreateFontFromLogfontW",
        3,
        move |call| {
            let logfont = call.u64(1) as usize;
            let mut raw = [0u8; 92];
            if logfont == 0 || s.host.read(logfont, &mut raw).is_err() {
                return call.set_return_u64(INVALID_PARAMETER);
            }
            let size =
                (i32::from_le_bytes(raw[0..4].try_into().unwrap()).unsigned_abs() as f32).max(12.0);
            let style = u32::from(raw[20] != 0) | (u32::from(raw[21] != 0) << 1);
            call.set_return_u64(create_font_object(&s, size, style, call.u64(2) as usize));
        },
    );
    for (name, magic) in [
        ("GdipDeleteFont", FONT),
        ("GdipDeleteFontFamily", FONT_FAMILY),
    ] {
        let s = state.clone();
        registry.register(
            "GDI.PLUS.FONT.DELETE",
            Evidence::Inferred,
            DLLS,
            name,
            1,
            move |call| {
                delete_object(&s, call.u64(0) as usize, magic);
                call.set_return_u64(OK);
            },
        );
    }

    // FireMonkey turns text into GDI+ path geometry and fills that path.
    // Keep the UTF-16 runs in the guest path object, then rasterize them with
    // the same host font face used by the GDI text APIs when the path is filled.
    for (name, integer) in [("GdipAddPathString", false), ("GdipAddPathStringI", true)] {
        let s = state.clone();
        registry.register(
            "GDI.PLUS.PATH.ADD_STRING",
            Evidence::Inferred,
            DLLS,
            name,
            8,
            move |call| {
                let path = call.u64(0) as usize;
                let pointer = call.u64(1) as usize;
                let length = call.u64(2) as i32;
                let size = call.f32(5);
                let rect_pointer = call.u64(6) as usize;
                let mut tag = [0u8; 8];
                if path == 0
                    || s.host.read(path, &mut tag).is_err()
                    || u64::from_le_bytes(tag) != PATH
                    || pointer == 0
                    || !size.is_finite()
                    || size <= 0.0
                {
                    return call.set_return_u64(INVALID_PARAMETER);
                }
                let text = match read_text(&s, pointer, length) {
                    Some(text) => text,
                    None => return call.set_return_u64(INVALID_PARAMETER),
                };
                let mut rect = [0u8; 16];
                let rect = if rect_pointer == 0 || s.host.read(rect_pointer, &mut rect).is_err() {
                    return call.set_return_u64(INVALID_PARAMETER);
                } else if integer {
                    let mut raw = [0u8; 16];
                    if s.host.read(rect_pointer, &mut raw).is_err() {
                        return call.set_return_u64(INVALID_PARAMETER);
                    }
                    [
                        i32::from_le_bytes(raw[0..4].try_into().unwrap()) as f32,
                        i32::from_le_bytes(raw[4..8].try_into().unwrap()) as f32,
                        i32::from_le_bytes(raw[8..12].try_into().unwrap()) as f32,
                        i32::from_le_bytes(raw[12..16].try_into().unwrap()) as f32,
                    ]
                } else {
                    std::array::from_fn(|i| {
                        f32::from_le_bytes(rect[i * 4..i * 4 + 4].try_into().unwrap())
                    })
                };
                let mut header = [0u8; 8];
                if s.host.read(path + 8, &mut header).is_err() {
                    return call.set_return_u64(INVALID_PARAMETER);
                }
                let cursor = u32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
                let text: Vec<u16> = text.encode_utf16().collect();
                let Some(end) = cursor.checked_add(28 + text.len() * 2) else {
                    return call.set_return_u64(OUT_OF_MEMORY);
                };
                if cursor < 16 || end > PATH_CAPACITY || text.len() > 4096 {
                    return call.set_return_u64(OUT_OF_MEMORY);
                }
                let mut record = Vec::with_capacity(28 + text.len() * 2);
                for value in rect.into_iter().chain([size, call.u64(4) as u32 as f32]) {
                    record.extend_from_slice(&value.to_le_bytes());
                }
                record.extend_from_slice(&(text.len() as u32).to_le_bytes());
                for unit in text {
                    record.extend_from_slice(&unit.to_le_bytes());
                }
                if s.host.write(path + cursor, &record).is_err()
                    || s.host.write(path + 8, &(end as u32).to_le_bytes()).is_err()
                {
                    return call.set_return_u64(INVALID_PARAMETER);
                }
                call.set_return_u64(OK);
            },
        );
    }

    let s = state.clone();
    registry.register(
        "GDI.PLUS.PATH.CREATE",
        Evidence::Inferred,
        DLLS,
        "GdipCreatePath",
        2,
        move |call| {
            let output = call.u64(1) as usize;
            if output == 0 {
                return call.set_return_u64(INVALID_PARAMETER);
            }
            let Ok(heap) = s.heaps.process_heap() else {
                return call.set_return_u64(OUT_OF_MEMORY);
            };
            let Ok(path) = s.heaps.alloc(heap, PATH_CAPACITY, true) else {
                return call.set_return_u64(OUT_OF_MEMORY);
            };
            let mut header = [0u8; 16];
            header[..8].copy_from_slice(&PATH.to_le_bytes());
            header[8..12].copy_from_slice(&16u32.to_le_bytes());
            if s.host.write(path, &header).is_err()
                || s.host.write(output, &(path as u64).to_le_bytes()).is_err()
            {
                let _ = s.heaps.free(heap, path);
                return call.set_return_u64(INVALID_PARAMETER);
            }
            call.set_return_u64(OK);
        },
    );

    for name in ["GdipFillPath", "GdipDrawPath"] {
        let s = state.clone();
        let fill = name == "GdipFillPath";
        registry.register(
            "GDI.PLUS.PATH.DRAW",
            Evidence::Inferred,
            DLLS,
            name,
            3,
            move |call| {
                let graphics = call.u64(0) as usize;
                let style = call.u64(1) as usize;
                let path = call.u64(2) as usize;
                let Some(color) = object_color(&s, style, if fill { SOLID_BRUSH } else { PEN })
                else {
                    return call.set_return_u64(INVALID_PARAMETER);
                };
                let mut header = [0u8; 16];
                if path == 0
                    || s.host.read(path, &mut header).is_err()
                    || u64::from_le_bytes(header[..8].try_into().unwrap()) != PATH
                {
                    return call.set_return_u64(INVALID_PARAMETER);
                }
                let end = (u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize)
                    .min(PATH_CAPACITY);
                let mut records = Vec::new();
                let mut cursor = 16usize;
                while cursor + 28 <= end {
                    let mut meta = [0u8; 28];
                    if s.host.read(path + cursor, &mut meta).is_err() {
                        break;
                    }
                    let len = u32::from_le_bytes(meta[24..28].try_into().unwrap()) as usize;
                    if len > 4096 || cursor + 28 + len * 2 > end {
                        break;
                    }
                    let mut raw = vec![0u8; len * 2];
                    if !raw.is_empty() && s.host.read(path + cursor + 28, &mut raw).is_err() {
                        break;
                    }
                    let units: Vec<u16> = raw
                        .chunks_exact(2)
                        .map(|b| u16::from_le_bytes([b[0], b[1]]))
                        .collect();
                    let text = String::from_utf16_lossy(&units);
                    records.push((
                        f32::from_le_bytes(meta[0..4].try_into().unwrap()).floor() as i32,
                        f32::from_le_bytes(meta[4..8].try_into().unwrap()).floor() as i32,
                        f32::from_le_bytes(meta[8..12].try_into().unwrap()).ceil() as i32,
                        f32::from_le_bytes(meta[12..16].try_into().unwrap()).ceil() as i32,
                        f32::from_le_bytes(meta[16..20].try_into().unwrap()),
                        f32::from_le_bytes(meta[20..24].try_into().unwrap()) as u32,
                        text,
                    ));
                    cursor += 28 + len * 2;
                }
                let _ = draw_on_window(&s, graphics, |bitmap, clip, origin| {
                    for (x, y, _width, _height, size, style, text) in &records {
                        let font = Font::create(
                            -(size.round() as i32).clamp(6, 96),
                            0,
                            if style & 1 != 0 { 700 } else { 400 },
                            style & 2 != 0,
                            false,
                            false,
                            0,
                            "Segoe UI",
                        );
                        let data = super::text::font_data(&font);
                        draw_font_text(
                            bitmap,
                            &font,
                            data.as_ref(),
                            x + origin.0,
                            y + origin.1,
                            text,
                            clip,
                            color,
                        );
                    }
                });
                call.set_return_u64(OK);
            },
        );
    }

    for (name, fill, integer) in [
        ("GdipFillRectangle", true, false),
        ("GdipFillRectangleI", true, true),
        ("GdipDrawRectangle", false, false),
        ("GdipDrawRectangleI", false, true),
        ("GdipFillEllipse", true, false),
        ("GdipFillEllipseI", true, true),
        ("GdipDrawEllipse", false, false),
        ("GdipDrawEllipseI", false, true),
    ] {
        let s = state.clone();
        registry.register(
            "GDI.PLUS.SHAPE.DRAW",
            Evidence::Inferred,
            DLLS,
            name,
            6,
            move |call| {
                let (graphics, style) = (call.u64(0) as usize, call.u64(1) as usize);
                let Some(color) = object_color(&s, style, if fill { SOLID_BRUSH } else { PEN })
                else {
                    return call.set_return_u64(INVALID_PARAMETER);
                };
                let (x, y, width, height) = if integer {
                    (
                        call.u64(2) as i32 as f32,
                        call.u64(3) as i32 as f32,
                        call.u64(4) as i32 as f32,
                        call.u64(5) as i32 as f32,
                    )
                } else {
                    (call.f32(2), call.f32(3), call.f32(4), call.f32(5))
                };
                let rect = Rect::new(
                    x.floor() as i32,
                    y.floor() as i32,
                    (x + width).ceil() as i32,
                    (y + height).ceil() as i32,
                );
                let width = object_width(&s, style).unwrap_or(1.0).round().max(1.0) as i32;
                let shape = if name.contains("Ellipse") { 1 } else { 0 };
                let _ = draw_on_window(&s, graphics, |bitmap, clip, origin| {
                    let rect = rect.offset(origin.0, origin.1);
                    if shape == 1 {
                        bitmap.ellipse(
                            &rect,
                            clip,
                            fill.then_some(color),
                            (!fill).then_some((color, width)),
                        );
                    } else if fill {
                        bitmap.fill(&rect, clip, color);
                    } else {
                        bitmap.fill(
                            &Rect::new(rect.left, rect.top, rect.right, rect.top + width),
                            clip,
                            color,
                        );
                        bitmap.fill(
                            &Rect::new(rect.left, rect.bottom - width, rect.right, rect.bottom),
                            clip,
                            color,
                        );
                        bitmap.fill(
                            &Rect::new(
                                rect.left,
                                rect.top + width,
                                rect.left + width,
                                rect.bottom - width,
                            ),
                            clip,
                            color,
                        );
                        bitmap.fill(
                            &Rect::new(
                                rect.right - width,
                                rect.top + width,
                                rect.right,
                                rect.bottom - width,
                            ),
                            clip,
                            color,
                        );
                    }
                });
                call.set_return_u64(OK);
            },
        );
    }

    for (name, integer) in [("GdipDrawLine", false), ("GdipDrawLineI", true)] {
        let s = state.clone();
        registry.register(
            "GDI.PLUS.LINE.DRAW",
            Evidence::Inferred,
            DLLS,
            name,
            6,
            move |call| {
                let (graphics, pen) = (call.u64(0) as usize, call.u64(1) as usize);
                let Some(color) = object_color(&s, pen, PEN) else {
                    return call.set_return_u64(INVALID_PARAMETER);
                };
                let point = |i: usize| {
                    if integer {
                        call.u64(i) as i32
                    } else {
                        call.f32(i).round() as i32
                    }
                };
                let (x0, y0, x1, y1) = (point(2), point(3), point(4), point(5));
                let width = object_width(&s, pen).unwrap_or(1.0).round().max(1.0) as i32;
                let _ = draw_on_window(&s, graphics, |bitmap, clip, origin| {
                    bitmap.line(
                        x0 + origin.0,
                        y0 + origin.1,
                        x1 + origin.0,
                        y1 + origin.1,
                        clip,
                        color,
                        width,
                    );
                });
                call.set_return_u64(OK);
            },
        );
    }

    let s = state.clone();
    registry.register(
        "GDI.PLUS.TEXT.DRAW",
        Evidence::Inferred,
        DLLS,
        "GdipDrawString",
        7,
        move |call| {
            let graphics = call.u64(0) as usize;
            let (text_ptr, length) = (call.u64(1) as usize, call.u64(2) as i32);
            let color = object_color(&s, call.u64(6) as usize, SOLID_BRUSH);
            let Some(color) = color else {
                return call.set_return_u64(INVALID_PARAMETER);
            };
            let Some(text) = read_text(&s, text_ptr, length) else {
                return call.set_return_u64(INVALID_PARAMETER);
            };
            let mut rect = [0u8; 16];
            let rect_ptr = call.u64(4) as usize;
            if rect_ptr == 0 || s.host.read(rect_ptr, &mut rect).is_err() {
                return call.set_return_u64(INVALID_PARAMETER);
            }
            let x = f32::from_le_bytes(rect[0..4].try_into().expect("RectF x")).floor() as i32;
            let y = f32::from_le_bytes(rect[4..8].try_into().expect("RectF y")).floor() as i32;
            let font = font_from_object(&s, call.u64(3) as usize);
            let font_data = super::text::font_data(&font);
            if trace_enabled(&s) {
                eprintln!(
                    "GDIPLUS-DRAW-STRING text={text:?} font_height={} font_advance={} font_native={} rect=({x},{y})",
                    font.height, font.advance, font.native
                );
            }
            let _ = draw_on_window(&s, graphics, |bitmap, clip, origin| {
                if trace_enabled(&s) {
                    eprintln!(
                        "GDIPLUS-DRAW-STRING graphics={graphics:#x} rect=({x},{y}) clip={clip:?} origin={origin:?} text={text:?}"
                    );
                }
                draw_font_text(
                    bitmap,
                    &font,
                    font_data.as_ref(),
                    x + origin.0,
                    y + origin.1,
                    &text,
                    clip,
                    color,
                );
            });
            call.set_return_u64(OK);
        },
    );

    // GpStatus GdipDrawDriverString(GpGraphics *, const UINT16 *, INT,
    // GpFont *, GpBrush *, const PointF *, INT options, GpMatrix *).
    // RootsMagic's GDI+ text path resolves this call dynamically. Preserve
    // the per-glyph positions while drawing through Tequila's software font.
    let s = state.clone();
    registry.register(
        "GDI.PLUS.TEXT.DRAW_DRIVER_STRING",
        Evidence::Inferred,
        DLLS,
        "GdipDrawDriverString",
        8,
        move |call| {
            let graphics = call.u64(0) as usize;
            let text_ptr = call.u64(1) as usize;
            let length = (call.u64(2) as i32).clamp(0, 8192) as usize;
            let font = font_from_object(&s, call.u64(3) as usize);
            let font_data = super::text::font_data(&font);
            let Some(color) = object_color(&s, call.u64(4) as usize, SOLID_BRUSH) else {
                return call.set_return_u64(INVALID_PARAMETER);
            };
            if length > 0 && text_ptr == 0 {
                return call.set_return_u64(INVALID_PARAMETER);
            }
            let mut raw_text = vec![0u8; length.saturating_mul(2)];
            if !raw_text.is_empty() && s.host.read(text_ptr, &mut raw_text).is_err() {
                return call.set_return_u64(INVALID_PARAMETER);
            }
            let chars: Vec<char> = raw_text
                .chunks_exact(2)
                .map(|word| {
                    let value = u16::from_le_bytes([word[0], word[1]]);
                    char::from_u32(value as u32)
                        .filter(|ch| !ch.is_control())
                        .unwrap_or('?')
                })
                .collect();
            let positions_ptr = call.u64(5) as usize;
            let mut position_bytes = vec![0u8; length.saturating_mul(8)];
            if positions_ptr != 0
                && !position_bytes.is_empty()
                && s.host.read(positions_ptr, &mut position_bytes).is_err()
            {
                return call.set_return_u64(INVALID_PARAMETER);
            }
            let _flags = call.u64(6) as u32;
            if trace_enabled(&s) {
                let text: String = chars.iter().collect();
                eprintln!(
                    "GDIPLUS-DRAW-DRIVER-STRING text={text:?} font_height={} font_advance={} font_native={} positioned={}",
                    font.height, font.advance, font.native, positions_ptr != 0
                );
            }
            let _ = draw_on_window(&s, graphics, |bitmap, clip, origin| {
                if trace_enabled(&s) {
                    let text: String = chars.iter().collect();
                    eprintln!(
                        "GDIPLUS-DRAW-DRIVER-STRING graphics={graphics:#x} clip={clip:?} origin={origin:?} positioned={} text={text:?}",
                        positions_ptr != 0
                    );
                }
                let mut pen_x = 0i32;
                for (index, ch) in chars.iter().enumerate() {
                    let (x, y) = if positions_ptr != 0 {
                        let start = index * 8;
                        let x = f32::from_le_bytes(
                            position_bytes[start..start + 4].try_into().unwrap(),
                        );
                        let y = f32::from_le_bytes(
                            position_bytes[start + 4..start + 8].try_into().unwrap(),
                        );
                        (x.round() as i32, y.round() as i32)
                    } else {
                        (pen_x, 0)
                    };
                    let text = ch.to_string();
                    draw_font_text(
                        bitmap,
                        &font,
                        font_data.as_ref(),
                        x + origin.0,
                        y + origin.1,
                        &text,
                        clip,
                        color,
                    );
                    let advance = font_data
                        .as_ref()
                        .and_then(|data| font.text_width_with_ttf(data, &text))
                        .unwrap_or_else(|| font.text_width(&text));
                    pen_x = x.saturating_add(advance);
                }
            });
            call.set_return_u64(OK);
        },
    );

    // GpStatus getters used by GDI+ clients before issuing the text draw.
    for (name, value) in [
        ("GdipGetTextRenderingHint", 0u32),
        ("GdipGetTextContrast", 4),
    ] {
        let s = state.clone();
        registry.register(
            "GDI.PLUS.TEXT.STATE.GET",
            Evidence::Inferred,
            DLLS,
            name,
            2,
            move |call| {
                let output = call.u64(1) as usize;
                if output == 0 || s.host.write(output, &value.to_le_bytes()).is_err() {
                    return call.set_return_u64(INVALID_PARAMETER);
                }
                call.set_return_u64(OK);
            },
        );
    }
}

fn create_color_object<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    color: u32,
    width: f32,
    magic: u64,
    output: u64,
) -> u64 {
    let output = output as usize;
    if output == 0 {
        return INVALID_PARAMETER;
    }
    let Ok(heap) = state.heaps.process_heap() else {
        return OUT_OF_MEMORY;
    };
    let Ok(object) = state.heaps.alloc(heap, 16, true) else {
        return OUT_OF_MEMORY;
    };
    let mut bytes = [0u8; 16];
    bytes[0..8].copy_from_slice(&magic.to_le_bytes());
    bytes[8..12].copy_from_slice(&color.to_le_bytes());
    bytes[12..16].copy_from_slice(&width.to_le_bytes());
    if state.host.write(object, &bytes).is_err()
        || state
            .host
            .write(output, &(object as u64).to_le_bytes())
            .is_err()
    {
        let _ = state.heaps.free(heap, object);
        return INVALID_PARAMETER;
    }
    OK
}

fn create_tagged_object<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    magic: u64,
    output: u64,
    size: usize,
) -> u64 {
    let output = output as usize;
    if output == 0 {
        return INVALID_PARAMETER;
    }
    let Ok(heap) = state.heaps.process_heap() else {
        return OUT_OF_MEMORY;
    };
    let Ok(object) = state.heaps.alloc(heap, size, true) else {
        return OUT_OF_MEMORY;
    };
    if state.host.write(object, &magic.to_le_bytes()).is_err()
        || state
            .host
            .write(output, &(object as u64).to_le_bytes())
            .is_err()
    {
        let _ = state.heaps.free(heap, object);
        return INVALID_PARAMETER;
    }
    OK
}

fn create_font_object<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    size: f32,
    style: u32,
    output: usize,
) -> u64 {
    if output == 0 {
        return INVALID_PARAMETER;
    }
    let Ok(heap) = state.heaps.process_heap() else {
        return OUT_OF_MEMORY;
    };
    let Ok(object) = state.heaps.alloc(heap, 16, true) else {
        return OUT_OF_MEMORY;
    };
    let mut bytes = [0u8; 16];
    bytes[0..8].copy_from_slice(&FONT.to_le_bytes());
    bytes[8..12].copy_from_slice(&size.to_le_bytes());
    bytes[12..16].copy_from_slice(&style.to_le_bytes());
    if state.host.write(object, &bytes).is_err()
        || state
            .host
            .write(output, &(object as u64).to_le_bytes())
            .is_err()
    {
        let _ = state.heaps.free(heap, object);
        return INVALID_PARAMETER;
    }
    OK
}

fn font_from_object<H: Host>(state: &ProcessState<'_, H>, object: usize) -> Font {
    let mut bytes = [0u8; 16];
    if object == 0
        || state.host.read(object, &mut bytes).is_err()
        || u64::from_le_bytes(bytes[0..8].try_into().unwrap()) != FONT
    {
        return Font::stock();
    }
    let size = f32::from_le_bytes(bytes[8..12].try_into().unwrap()).round() as i32;
    let style = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    Font::create(
        -size.clamp(6, 96),
        0,
        if style & 1 != 0 { 700 } else { 400 },
        style & 2 != 0,
        style & 4 != 0,
        style & 8 != 0,
        0,
        "Segoe UI",
    )
}

fn delete_object<H: Host + Sync>(state: &ProcessState<'_, H>, object: usize, magic: u64) {
    if object == 0 {
        return;
    }
    let mut bytes = [0u8; 8];
    if state.host.read(object, &mut bytes).is_ok() && u64::from_le_bytes(bytes) == magic {
        if let Ok(heap) = state.heaps.process_heap() {
            let _ = state.heaps.free(heap, object);
        }
    }
}

fn object_color<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    object: usize,
    magic: u64,
) -> Option<u32> {
    let mut bytes = [0u8; 12];
    state.host.read(object, &mut bytes).ok()?;
    (u64::from_le_bytes(bytes[0..8].try_into().ok()?) == magic)
        .then(|| u32::from_le_bytes(bytes[8..12].try_into().expect("color")))
}

fn object_width<H: Host + Sync>(state: &ProcessState<'_, H>, object: usize) -> Option<f32> {
    let mut bytes = [0u8; 16];
    state.host.read(object, &mut bytes).ok()?;
    (u64::from_le_bytes(bytes[0..8].try_into().ok()?) == PEN)
        .then(|| f32::from_le_bytes(bytes[12..16].try_into().expect("width")))
}

fn read_text<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    pointer: usize,
    length: i32,
) -> Option<String> {
    if pointer == 0 {
        return None;
    }
    if length < 0 {
        return read_wide(state.host, pointer, 4096).ok();
    }
    let byte_len = (length as usize).checked_mul(2)?;
    let mut bytes = vec![0u8; byte_len];
    state.host.read(pointer, &mut bytes).ok()?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|part| u16::from_le_bytes([part[0], part[1]]))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn draw_font_text(
    bitmap: &mut Bitmap,
    font: &Font,
    font_data: Option<&std::sync::Arc<[u8]>>,
    x: i32,
    y: i32,
    text: &str,
    clip: &Rect,
    color: u32,
) {
    if !font_data
        .is_some_and(|data| bitmap.text_with_ttf(font, data, x, y, text, clip, color, None))
    {
        bitmap.text_in(font, x, y, text, clip, color, None);
    }
}

fn draw_on_window<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    graphics: usize,
    draw: impl FnOnce(&mut Bitmap, &Rect, (i32, i32)),
) -> Option<()> {
    let mut object = [0u8; 16];
    state.host.read(graphics, &mut object).ok()?;
    let magic = u64::from_le_bytes(object[0..8].try_into().ok()?);
    let target = u64::from_le_bytes(object[8..16].try_into().ok()?);
    match magic {
        GRAPHICS_HDC => {
            let dc = super::paint::dc_of(state, target)?;
            super::paint::draw(state, &dc, |bitmap| draw(bitmap, &dc.clip, dc.origin));
            super::paint::present(state, dc.top);
        }
        GRAPHICS_HWND => {
            let (top, origin, client) = {
                let windows = state.windows.lock().ok()?;
                (
                    windows.top_level(target)?,
                    windows.offset_in_top_level(target)?,
                    windows.client_rect(target)?,
                )
            };
            let clip = client.offset(origin.0, origin.1);
            {
                let mut surfaces = state.surfaces.lock().ok()?;
                let surface = surfaces.get_mut(&top)?;
                draw(&mut surface.bitmap, &clip, origin);
                surface.mark_dirty();
            }
            super::paint::present(state, top);
        }
        _ => return None,
    }
    Some(())
}
