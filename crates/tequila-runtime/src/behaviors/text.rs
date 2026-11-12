//! Fonts and text (TQ65): `CreateFont`, `GetTextMetrics`, `TextOut`,
//! `ExtTextOut`, `DrawText`, text alignment, extents, `GetObject`,
//! `GetDeviceCaps` and `MulDiv`.
//!
//! Font selection prefers installed outline faces and falls back to the
//! built-in bitmap face only when no usable outline font is available.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use tequila_gdi::{layout, pixel_of, Font, LayoutFlags, Rect};
use tequila_host::Host;

use super::paint::{
    dc_of, draw, insert_object, read_counted, read_rect, update_dc, write_rect, Dc, Object, OPAQUE,
};
use super::state::ProcessState;
use super::win32::*;
use super::window::{encode, read_bytes};
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const FONT_CREATE: &str = "FONT.CREATE";
pub const TEXT_DRAW: &str = "TEXT.DRAW";
pub const TEXT_MEASURE: &str = "TEXT.MEASURE";
pub const DEVICE_CAPS_GET: &str = "DEVICE.CAPS.GET";
pub const OBJECT_GET: &str = "OBJECT.GET";
pub const MATH_MULDIV: &str = "MATH.MULDIV";

const GDI32: &[&str] = &["gdi32.dll"];
static GDI_TEXT_LOGS: AtomicU64 = AtomicU64::new(0);
static GDI_MEMORY_TEXT_LOGS: AtomicU64 = AtomicU64::new(0);

type FontKey = (String, bool, bool);
const LOCAL_FONT_CACHE_LIMIT: usize = 64;

thread_local! {
    /// Most text work repeatedly resolves the same few fonts on one guest
    /// thread. Keep a small front cache so those hits do not contend on the
    /// process-wide cache mutex while other UI threads measure or paint.
    static LOCAL_FONT_DATA: RefCell<HashMap<FontKey, Option<Arc<[u8]>>>> =
        RefCell::new(HashMap::new());
}

fn gdi_text_trace_enabled<H: Host>(state: &State<'_, H>) -> bool {
    std::env::var_os("TEQUILA_GDI_TEXT_TRACE").is_some_and(|value| {
        !matches!(
            value.to_string_lossy().trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "off"
        )
    }) || state
        .env_get("TEQUILA_GDI_TEXT_TRACE")
        .is_some_and(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "" | "0" | "false" | "off"
            )
        })
}

fn text_profile_enabled<H: Host>(state: &State<'_, H>) -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("TEQUILA_TEXT_PROFILE").is_some()
            || state.env_get("TEQUILA_TEXT_PROFILE").is_some_and(|value| {
                !matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "" | "0" | "false" | "off"
                )
            })
    })
}

fn trace_gdi_text<H: Host>(
    state: &State<'_, H>,
    renderer: &str,
    hdc: u64,
    dc: &Dc,
    font: &Font,
    x: i32,
    y: i32,
    clip: Rect,
    details: &str,
    text: &str,
) {
    // App startup generates thousands of text calls before the user opens
    // Edit Person. Scope this diagnostic to the affected secondary windows
    // and standard error dialogs so the bounded counter remains useful.
    let title = state
        .windows
        .lock()
        .ok()
        .and_then(|windows| windows.window(dc.top).map(|window| window.text.clone()))
        .unwrap_or_default();
    let title_lower = title.to_ascii_lowercase();
    let relevant_window = title_lower.contains("edit person")
        || title_lower.contains("place")
        || title_lower.trim() == "rootsmagic";
    let enabled = gdi_text_trace_enabled(state);
    if text_profile_enabled(state) {
        let control_title = state
            .windows
            .lock()
            .ok()
            .and_then(|windows| {
                windows
                    .window(dc.hwnd)
                    .map(|window| window.text.to_ascii_lowercase())
            })
            .unwrap_or_default();
        let target = title_lower.contains("edit person")
            || title_lower.contains("familysearch")
            || title_lower.contains("family search")
            || title_lower.contains("search")
            || control_title.contains("edit person")
            || control_title.contains("familysearch")
            || control_title.contains("family search")
            || control_title.contains("search");
        if target {
            static PROFILE_COUNTS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
            let sample = PROFILE_COUNTS
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .ok()
                .map(|mut counts| {
                    let count = counts.entry(dc.top).or_default();
                    let sample = *count;
                    *count += 1;
                    sample
                });
            if sample.is_some_and(|sample| sample < 32) {
                eprintln!(
                    "GDI-TEXT-PROFILE hwnd={:#x} top={:#x} renderer={renderer} chars={} pos=({x},{y}) clip={clip:?}",
                    dc.hwnd,
                    dc.top,
                    text.chars().count(),
                );
            }
        }
    }
    if enabled {
        let line = || {
            format!(
                "GDI-TEXT renderer={renderer} hdc={hdc:#x} hwnd={:#x} top={:#x} bitmap={:#x} memory={} title={title:?} pos=({x},{y}) origin={:?} clip={clip:?} font={:?}/{}px requested={} weight={} color={:#08x} bk={:#08x}/{} details={details} text={text:?}",
                dc.hwnd,
                dc.top,
                dc.bitmap,
                dc.memory,
                dc.origin,
                font.face,
                font.height,
                font.requested_height,
                font.weight,
                dc.text_color,
                dc.bk_color,
                dc.bk_mode,
            )
        };
        if relevant_window && GDI_TEXT_LOGS.fetch_add(1, Ordering::Relaxed) < 4096 {
            eprintln!("{}", line());
        } else if dc.memory {
            let sample = GDI_MEMORY_TEXT_LOGS.fetch_add(1, Ordering::Relaxed);
            if sample < 64 || (sample < 8192 && sample % 32 == 0) {
                eprintln!("GDI-MEMORY-TEXT sample={sample} {}", line());
            }
        }
    }
}
const USER32: &[&str] = &["user32.dll"];
const KERNEL32: &[&str] = &["kernel32.dll", "kernelbase.dll"];

// SetTextAlign
const TA_UPDATECP: u32 = 1;
const TA_RIGHT: u32 = 2;
const TA_CENTER: u32 = 6;
const TA_BOTTOM: u32 = 8;
const TA_BASELINE: u32 = 24;
// ExtTextOut
const ETO_OPAQUE: u32 = 2;
const ETO_CLIPPED: u32 = 4;
// DrawText
const DT_CENTER: u32 = 0x1;
const DT_RIGHT: u32 = 0x2;
const DT_VCENTER: u32 = 0x4;
const DT_BOTTOM: u32 = 0x8;
const DT_WORDBREAK: u32 = 0x10;
const DT_SINGLELINE: u32 = 0x20;
const DT_EXPANDTABS: u32 = 0x40;
const DT_NOCLIP: u32 = 0x100;
const DT_CALCRECT: u32 = 0x400;
const DT_NOPREFIX: u32 = 0x800;
const DT_END_ELLIPSIS: u32 = 0x8000;
const DT_PATH_ELLIPSIS: u32 = 0x4000;
const DT_WORD_ELLIPSIS: u32 = 0x40000;

type State<'h, H> = ProcessState<'h, H>;

fn fail<H: Host>(s: &State<'_, H>, call: &mut tequila_abi::ImportCall, result: u64, code: u32) {
    s.set_last_error(code);
    call.set_return_u64(result);
}

/// The font a DC has selected: what `CreateFont` made, or the stock face.
fn font_of<H: Host>(s: &State<'_, H>, dc: &Dc) -> Font {
    s.gdi
        .lock()
        .expect("gdi mutex")
        .fonts
        .get(&dc.font)
        .cloned()
        .unwrap_or_else(Font::stock)
}

fn new_font<H: Host>(s: &State<'_, H>, font: Font) -> u64 {
    let handle = insert_object(s, Object::Font);
    s.gdi.lock().expect("gdi mutex").fonts.insert(handle, font);
    handle
}

fn i32_at(b: &[u8], o: usize) -> i32 {
    i32::from_le_bytes(b[o..o + 4].try_into().expect("4 bytes"))
}

/// A face name from a `LOGFONT`'s fixed field, ANSI or wide.
fn face_at(b: &[u8], wide: bool) -> String {
    if wide {
        let units: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        b.iter()
            .take_while(|&&c| c != 0)
            .map(|&c| char::from(c))
            .collect()
    }
}

/// `TEXTMETRICA` (56 bytes) or `TEXTMETRICW` (60 bytes).
fn text_metrics_bytes(font: &Font, wide: bool) -> Vec<u8> {
    let m = font.metrics();
    let mut b = vec![0u8; if wide { 60 } else { 56 }];
    let longs = [
        m.height,
        m.ascent,
        m.descent,
        m.internal_leading,
        m.external_leading,
        m.ave_char_width,
        m.max_char_width,
        m.weight,
        0,
        96,
        96,
    ];
    for (i, v) in longs.iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    let flags = [
        m.italic as u8,
        m.underlined as u8,
        m.struck_out as u8,
        0x30, /* fixed pitch, FF_MODERN */
        font.charset,
    ];
    if wide {
        for (i, v) in [0x20u16, 0xFFFF, 0x3F, 0x20].iter().enumerate() {
            b[44 + i * 2..46 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        b[52..57].copy_from_slice(&flags);
    } else {
        b[44..48].copy_from_slice(&[0x20, 0xFF, 0x3F, 0x20]);
        b[48..53].copy_from_slice(&flags);
    }
    b
}

pub(super) fn font_data(font: &Font) -> Option<Arc<[u8]>> {
    static CACHE: OnceLock<Mutex<HashMap<FontKey, Option<Arc<[u8]>>>>> = OnceLock::new();
    let key = (
        font.face.to_ascii_lowercase(),
        font.weight >= 600,
        font.italic,
    );
    if let Some(cached) = LOCAL_FONT_DATA.with(|local| local.borrow().get(&key).cloned()) {
        return cached;
    }
    let local_key = key.clone();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(cached) = cache.lock().ok()?.get(&key).cloned() {
        LOCAL_FONT_DATA.with(|local| {
            let mut local = local.borrow_mut();
            if local.len() >= LOCAL_FONT_CACHE_LIMIT {
                local.clear();
            }
            local.insert(local_key, cached.clone());
        });
        return cached;
    }
    let loaded = load_font_data(font).map(Arc::<[u8]>::from);
    let cached = {
        let mut cache = cache.lock().ok()?;
        cache.entry(key).or_insert(loaded).clone()
    };
    LOCAL_FONT_DATA.with(|local| {
        let mut local = local.borrow_mut();
        if local.len() >= LOCAL_FONT_CACHE_LIMIT {
            local.clear();
        }
        local.insert(local_key, cached.clone());
    });
    cached
}

fn load_font_data(font: &Font) -> Option<Vec<u8>> {
    // Preserve the Windows face bundled in the active Wine prefix when the
    // application explicitly asks for a common Windows UI font.
    let face = font.face.to_ascii_lowercase();
    let is_bold = font.weight >= 600;
    let windows_name = if face.contains("arial") {
        Some(match (is_bold, font.italic) {
            (true, true) => "arialbi.ttf",
            (true, false) => "arialbd.ttf",
            (false, true) => "ariali.ttf",
            (false, false) => "arial.ttf",
        })
    } else if face.contains("times") {
        Some(match (is_bold, font.italic) {
            (true, true) => "timesbi.ttf",
            (true, false) => "timesbd.ttf",
            (false, true) => "timesi.ttf",
            (false, false) => "times.ttf",
        })
    } else if face.contains("tahoma") {
        Some(if is_bold {
            "tahomabd.ttf"
        } else {
            "tahoma.ttf"
        })
    } else if face.contains("trebuchet") || face.contains("segoe") {
        Some(match (is_bold, font.italic) {
            (true, true) => "trebucbi.ttf",
            (true, false) => "trebucbd.ttf",
            (false, true) => "trebucit.ttf",
            (false, false) => "trebuc.ttf",
        })
    } else if face.contains("courier") {
        Some(match (is_bold, font.italic) {
            (true, true) => "courbi.ttf",
            (true, false) => "courbd.ttf",
            (false, true) => "couri.ttf",
            (false, false) => "cour.ttf",
        })
    } else {
        None
    };
    if let Some(filename) = windows_name {
        let mut prefix_dirs = Vec::new();
        if let Some(prefix) = std::env::var_os("WINEPREFIX") {
            prefix_dirs.push(std::path::PathBuf::from(prefix));
        }
        if let Some(home) = std::env::var_os("HOME") {
            prefix_dirs.push(std::path::PathBuf::from(home).join(".wine"));
        }
        for prefix in prefix_dirs {
            let path = prefix.join("drive_c/windows/Fonts").join(filename);
            if let Ok(bytes) = std::fs::read(path) {
                if ab_glyph::FontArc::try_from_vec(bytes.clone()).is_ok() {
                    return Some(bytes);
                }
            }
        }
    }

    // Ask Fontconfig for the closest installed family/style. `-s` returns
    // alternatives too, so a CFF/OpenType face that ab_glyph cannot parse
    // does not force the renderer back to its bitmap font.
    let family = match font.face.trim().to_ascii_lowercase().as_str() {
        "" | "system" | "ms shell dlg" | "ms shell dlg 2" => "sans-serif",
        _ => font.face.trim(),
    };
    let style = match (font.weight >= 600, font.italic) {
        (true, true) => "Bold Italic",
        (true, false) => "Bold",
        (false, true) => "Italic",
        (false, false) => "Regular",
    };
    let pattern = format!("{family}:style={style}:fontformat=TrueType");
    if let Ok(output) = std::process::Command::new("fc-match")
        .args(["-s", "--format=%{file}\\n", "--", &pattern])
        .output()
    {
        if output.status.success() {
            for path in String::from_utf8_lossy(&output.stdout).lines().take(32) {
                if let Ok(bytes) = std::fs::read(path) {
                    if ab_glyph::FontArc::try_from_vec(bytes.clone()).is_ok() {
                        return Some(bytes);
                    }
                }
            }
        }
    }

    let stems: &[&str] = if face.contains("mono") || face.contains("courier") {
        &["DejaVuSansMono"]
    } else if face.contains("serif") || face.contains("times") {
        &["times", "LiberationSerif", "DejaVuSerif"]
    } else if face.contains("segoe") || face.contains("goe ui") {
        // Segoe UI is not installed in this prefix. Trebuchet MS is the closest
        // available humanist Windows UI face; its glyph tables also drive the
        // DirectWrite analysis path below.
        &["trebuc", "arial", "LiberationSans", "DejaVuSans"]
    } else if face.contains("arial") {
        &["arial", "LiberationSans", "DejaVuSans"]
    } else if face.contains("sans") {
        &["arial", "LiberationSans", "DejaVuSans"]
    } else {
        &["arial", "LiberationSans", "DejaVuSans"]
    };
    let styles: &[&str] = match (font.weight >= 600, font.italic) {
        (true, true) => &["bi", "-BoldItalic", "-BoldOblique"],
        (true, false) => &["bd", "-Bold", "-Bold"],
        (false, true) => &["i", "-Italic", "-Oblique"],
        (false, false) => &["", "-Regular", ""],
    };
    let mut dirs = Vec::new();
    if let Some(prefix) = std::env::var_os("WINEPREFIX") {
        dirs.push(std::path::PathBuf::from(prefix).join("drive_c/windows/Fonts"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(std::path::PathBuf::from(home).join(".wine/drive_c/windows/Fonts"));
    }
    dirs.extend([
        "/usr/share/fonts/truetype/dejavu".into(),
        "/usr/local/share/fonts".into(),
        "/usr/share/fonts/truetype/liberation".into(),
    ]);
    for stem in stems {
        for suffix in styles {
            let file = match (*stem, *suffix) {
                ("arial", "bd") => "arialbd.ttf".to_owned(),
                ("arial", "i") => "ariali.ttf".to_owned(),
                ("arial", "bi") => "arialbi.ttf".to_owned(),
                ("trebuc", "i") => "trebucit.ttf".to_owned(),
                ("trebuc", "bi") => "trebucbi.ttf".to_owned(),
                ("times", "bd") => "timesbd.ttf".to_owned(),
                ("times", "i") => "timesi.ttf".to_owned(),
                ("times", "bi") => "timesbi.ttf".to_owned(),
                ("LiberationSans", "") => "LiberationSans-Regular.ttf".to_owned(),
                ("LiberationSerif", "") => "LiberationSerif-Regular.ttf".to_owned(),
                ("LiberationSans", "-BoldItalic") => "LiberationSans-BoldItalic.ttf".to_owned(),
                ("LiberationSerif", "-BoldItalic") => "LiberationSerif-BoldItalic.ttf".to_owned(),
                ("LiberationSans", "-Italic") => "LiberationSans-Italic.ttf".to_owned(),
                ("LiberationSerif", "-Italic") => "LiberationSerif-Italic.ttf".to_owned(),
                _ => format!("{stem}{suffix}.ttf"),
            };
            for dir in &dirs {
                if let Ok(bytes) = std::fs::read(dir.join(&file)) {
                    return Some(bytes);
                }
            }
        }
    }
    None
}

fn measured_text_width(font: &Font, text: &str) -> i32 {
    font_data(font)
        .and_then(|data| font.text_width_with_ttf(&data, text))
        .unwrap_or_else(|| font.text_width(text))
}

fn sfnt_table_range(data: &[u8], table: u32) -> Option<(usize, usize)> {
    if data.len() < 12 {
        return None;
    }
    let count = u16::from_be_bytes([data[4], data[5]]) as usize;
    for index in 0..count {
        let entry = 12usize.checked_add(index.checked_mul(16)?)?;
        let record = data.get(entry..entry.checked_add(16)?)?;
        if u32::from_be_bytes(record[0..4].try_into().ok()?) == table {
            let offset = u32::from_be_bytes(record[8..12].try_into().ok()?) as usize;
            let size = u32::from_be_bytes(record[12..16].try_into().ok()?) as usize;
            offset.checked_add(size).filter(|end| *end <= data.len())?;
            return Some((offset, size));
        }
    }
    None
}

/// The text of `count` characters (`-1`: to the terminator) at `ptr`.
fn text_arg<H: Host>(s: &State<'_, H>, ptr: u64, count: i32, wide: bool) -> Option<String> {
    read_counted(s, ptr, count, wide)
}

/// Draws one line of text at the DC's text alignment, returning its width.
/// `origin` is where `TextOut` was told, in the DC's logical coordinates.
fn draw_line<H: Host>(
    s: &State<'_, H>,
    dc: &Dc,
    font: &Font,
    x: i32,
    y: i32,
    text: &str,
    clip: Rect,
    opaque_rect: Option<Rect>,
) -> i32 {
    let width = measured_text_width(font, text);
    let align = dc.text_align;
    let left = match align & TA_CENTER {
        TA_CENTER => x - width / 2,
        TA_RIGHT => x - width,
        _ => x,
    };
    let top = match align & TA_BASELINE {
        TA_BASELINE => y - font.ascent(),
        TA_BOTTOM => y - font.height,
        _ => y,
    };
    let (fg, bg) = (
        pixel_of(dc.text_color),
        (dc.bk_mode == OPAQUE).then(|| pixel_of(dc.bk_color)),
    );
    let (sx, sy) = (left + dc.origin.0, top + dc.origin.1);
    let opaque = opaque_rect.map(|r| r.offset(dc.origin.0, dc.origin.1));
    // Even stock Windows faces should resolve to a real installed font when
    // possible. `native` only controls the fallback bitmap behavior.
    let ttf = font_data(font);
    draw(s, dc, |bitmap| {
        if let Some(r) = opaque {
            bitmap.fill(&r, &clip, pixel_of(dc.bk_color));
        }
        if !ttf
            .as_ref()
            .is_some_and(|data| bitmap.text_with_ttf(font, data, sx, sy, text, &clip, fg, bg))
        {
            bitmap.text_in(font, sx, sy, text, &clip, fg, bg);
        }
    });
    width
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    registry.register(
        "TEXT.INPUT_CONTEXT",
        Evidence::Inferred,
        &["imm32.dll"],
        "ImmCreateContext",
        0,
        |call| call.set_return_u64(1),
    );

    registry.register(
        "TEXT.INPUT_CONTEXT.IS_IME",
        Evidence::Documented,
        &["imm32.dll"],
        "ImmIsIME",
        1,
        |call| call.set_return_u64(0),
    );

    let s = state.clone();
    registry.register(
        "TEXT.INPUT_CONTEXT.DESTROY",
        Evidence::Documented,
        &["imm32.dll"],
        "ImmDestroyContext",
        1,
        move |call| {
            let context = call.u64(0);
            s.imm_contexts
                .lock()
                .expect("IME context mutex")
                .retain(|_, associated| *associated != context);
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    registry.register(
        "TEXT.INPUT_CONTEXT.ASSOCIATE",
        Evidence::Documented,
        &["imm32.dll"],
        "ImmAssociateContext",
        2,
        move |call| {
            let (hwnd, context) = (call.u64(0), call.u64(1));
            let mut contexts = s.imm_contexts.lock().expect("IME context mutex");
            let previous = contexts.get(&hwnd).copied().unwrap_or(1);
            contexts.insert(hwnd, context);
            call.set_return_u64(previous);
        },
    );

    let s = state.clone();
    registry.register(
        "TEXT.INPUT_CONTEXT.GET",
        Evidence::Documented,
        &["imm32.dll"],
        "ImmGetContext",
        1,
        move |call| {
            let hwnd = call.u64(0);
            let context = s
                .imm_contexts
                .lock()
                .expect("IME context mutex")
                .get(&hwnd)
                .copied()
                .unwrap_or(1);
            call.set_return_u64(context);
        },
    );

    registry.register(
        "TEXT.INPUT_CONTEXT.RELEASE",
        Evidence::Documented,
        &["imm32.dll"],
        "ImmReleaseContext",
        2,
        |call| call.set_return_u64(1),
    );

    // BOOL ImmSetCompositionStringA/W(HIMC, DWORD, LPCVOID, DWORD,
    // LPCVOID, DWORD): this host has no active IME, so no composition can
    // be set.
    for function in ["ImmSetCompositionStringA", "ImmSetCompositionStringW"] {
        registry.register(
            "TEXT.INPUT_CONTEXT.COMPOSITION.SET",
            Evidence::Documented,
            &["imm32.dll"],
            function,
            6,
            |call| call.set_return_u64(0),
        );
    }

    // HFONT CreateFontA/W(height, width, escapement, orientation, weight,
    // italic, underline, strikeout, charset, out precision, clip precision,
    // quality, pitch and family, face)
    for (function, wide) in [("CreateFontA", false), ("CreateFontW", true)] {
        let s = state.clone();
        registry.register(
            FONT_CREATE,
            Evidence::Documented,
            GDI32,
            function,
            14,
            move |call| {
                let face = if call.u64(13) == 0 {
                    String::new()
                } else {
                    match text_arg(&s, call.u64(13), -1, wide) {
                        Some(f) => f,
                        None => return fail(&s, call, 0, ERROR_NOACCESS),
                    }
                };
                let font = Font::create(
                    call.u64(0) as i32,
                    call.u64(1) as i32,
                    call.u64(4) as i32,
                    call.u64(5) as u8 != 0,
                    call.u64(6) as u8 != 0,
                    call.u64(7) as u8 != 0,
                    call.u64(8) as u8,
                    &face,
                );
                call.set_return_u64(new_font(&s, font));
            },
        );
    }

    // HFONT CreateFontIndirectA/W(const LOGFONT *)
    for (function, wide) in [
        ("CreateFontIndirectA", false),
        ("CreateFontIndirectW", true),
    ] {
        let s = state.clone();
        registry.register(
            FONT_CREATE,
            Evidence::Documented,
            GDI32,
            function,
            1,
            move |call| {
                let Some(b) = read_bytes(&s, call.u64(0), if wide { 92 } else { 60 }) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let font = Font::create(
                    i32_at(&b, 0),
                    i32_at(&b, 4),
                    i32_at(&b, 16),
                    b[20] != 0,
                    b[21] != 0,
                    b[22] != 0,
                    b[23],
                    &face_at(&b[28..], wide),
                );
                call.set_return_u64(new_font(&s, font));
            },
        );
    }

    // BOOL GetTextMetricsA/W(HDC, TEXTMETRIC *)
    for (function, wide) in [("GetTextMetricsA", false), ("GetTextMetricsW", true)] {
        let s = state.clone();
        registry.register(
            TEXT_MEASURE,
            Evidence::Documented,
            GDI32,
            function,
            2,
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let font = font_of(&s, &dc);
                let bytes = text_metrics_bytes(&font, wide);
                if gdi_text_trace_enabled(&s) {
                    static LOGS: std::sync::atomic::AtomicUsize =
                        std::sync::atomic::AtomicUsize::new(0);
                    if LOGS.fetch_add(1, Ordering::Relaxed) < 2000 {
                        let m = font.metrics();
                        eprintln!(
                            "GDI-TEXT-METRICS face={:?} requested_height={} height={} ascent={} descent={} internal_leading={}",
                            font.face, font.requested_height, m.height, m.ascent, m.descent, m.internal_leading
                        );
                    }
                }
                if s.host.write(call.u64(1) as usize, &bytes).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(1);
            },
        );
    }

    // DWORD GetFontData(HDC, table, offset, buffer, length). RootsMagic's
    // Skia text bridge uses this to obtain font tables for shaping. Map its
    // Windows family names to the host's standard DejaVu faces and expose
    // the requested SFNT table (or the complete file when table is zero).
    let s = state.clone();
    registry.register(
        TEXT_MEASURE,
        Evidence::Inferred,
        GDI32,
        "GetFontData",
        5,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, u64::from(u32::MAX), ERROR_INVALID_HANDLE);
            };
            let font = font_of(&s, &dc);
            if gdi_text_trace_enabled(&s) {
                static LOGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                if LOGS.fetch_add(1, Ordering::Relaxed) < 2000 {
                    eprintln!(
                        "GDI-GET-FONT-DATA face={:?} requested_height={} table={:#x} offset={} length={}",
                        font.face, font.requested_height, call.u64(1), call.u64(2), call.u64(4)
                    );
                }
            }
            let Some(data) = font_data(&font) else {
                return call.set_return_u64(u64::from(u32::MAX));
            };
            let table = call.u64(1) as u32;
            let font_data = if table == 0 {
                data.as_ref()
            } else if let Some((start, size)) = sfnt_table_range(&data, table) {
                &data[start..start + size]
            } else {
                return call.set_return_u64(u64::from(u32::MAX));
            };
            let offset = call.u64(2) as usize;
            if offset > font_data.len() {
                return call.set_return_u64(u64::from(u32::MAX));
            }
            let buffer = call.u64(3) as usize;
            let requested = call.u64(4) as usize;
            if buffer == 0 {
                return call.set_return_u64((font_data.len() - offset) as u64);
            }
            let bytes = &font_data[offset..][..requested.min(font_data.len() - offset)];
            if !bytes.is_empty() && s.host.write(buffer, bytes).is_err() {
                return fail(&s, call, u64::from(u32::MAX), ERROR_NOACCESS);
            }
            call.set_return_u64(bytes.len() as u64);
        },
    );

    // GDI clients ask for character-cell metrics before drawing. RootsMagic
    // uses these to build its font runs, so report widths from the same
    // software face used by TextOut/DrawText.
    for (function, floating) in [
        ("GetCharABCWidthsA", false),
        ("GetCharABCWidthsFloatW", true),
    ] {
        let s = state.clone();
        registry.register(
            TEXT_MEASURE,
            Evidence::Inferred,
            GDI32,
            function,
            4,
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let (first, last, output) =
                    (call.u64(1) as u32, call.u64(2) as u32, call.u64(3) as usize);
                if last < first || last - first > 65_535 || output == 0 {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let advance = font_of(&s, &dc).advance;
                let mut bytes = Vec::with_capacity((last - first + 1) as usize * 12);
                for _ in first..=last {
                    if floating {
                        bytes.extend_from_slice(&0.0f32.to_le_bytes());
                        bytes.extend_from_slice(&(advance as f32).to_le_bytes());
                        bytes.extend_from_slice(&0.0f32.to_le_bytes());
                    } else {
                        bytes.extend_from_slice(&0i32.to_le_bytes());
                        bytes.extend_from_slice(&(advance as u32).to_le_bytes());
                        bytes.extend_from_slice(&0i32.to_le_bytes());
                    }
                }
                if s.host.write(output, &bytes).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(1);
            },
        );
    }

    // EnumFontsW(HDC, face, FONTENUMPROCW, lParam), one fallback face per
    // requested family. The guest callback receives normal LOGFONTW and
    // TEXTMETRICW records on temporary process-heap storage.
    let s = state.clone();
    registry.register(
        TEXT_MEASURE,
        Evidence::Inferred,
        GDI32,
        "EnumFontsW",
        4,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let callback = call.u64(2);
            if callback == 0 {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            let requested = if call.u64(1) == 0 {
                String::new()
            } else {
                match read_bytes(&s, call.u64(1), 64) {
                    Some(bytes) => face_at(&bytes, true),
                    None => return fail(&s, call, 0, ERROR_NOACCESS),
                }
            };
            let name = if requested.is_empty() {
                "Segoe UI"
            } else {
                requested.as_str()
            };
            let mut logfont = [0u8; 92];
            let font = font_of(&s, &dc);
            logfont[0..4].copy_from_slice(&font.requested_height.to_le_bytes());
            logfont[16..20].copy_from_slice(&font.weight.to_le_bytes());
            logfont[20] = u8::from(font.italic);
            logfont[21] = u8::from(font.underline);
            logfont[22] = u8::from(font.strike_out);
            logfont[23] = font.charset;
            let mut face = encode(name, true);
            face.resize(64, 0);
            logfont[28..92].copy_from_slice(&face);
            let metrics = text_metrics_bytes(&font, true);
            let heap = match s.heaps.process_heap() {
                Ok(heap) => heap,
                Err(_) => return fail(&s, call, 0, ERROR_NOT_ENOUGH_MEMORY),
            };
            let lf_ptr = match s.heaps.alloc(heap, 92, true) {
                Ok(ptr) => ptr,
                Err(_) => return fail(&s, call, 0, ERROR_NOT_ENOUGH_MEMORY),
            };
            let tm_ptr = match s.heaps.alloc(heap, metrics.len(), true) {
                Ok(ptr) => ptr,
                Err(_) => {
                    let _ = s.heaps.free(heap, lf_ptr);
                    return fail(&s, call, 0, ERROR_NOT_ENOUGH_MEMORY);
                }
            };
            if s.host.write(lf_ptr, &logfont).is_err() || s.host.write(tm_ptr, &metrics).is_err() {
                let _ = s.heaps.free(heap, tm_ptr);
                let _ = s.heaps.free(heap, lf_ptr);
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            let result = super::window::call_guest(
                callback,
                &[lf_ptr as u64, tm_ptr as u64, 4, call.u64(3)],
            );
            let _ = s.heaps.free(heap, tm_ptr);
            let _ = s.heaps.free(heap, lf_ptr);
            match result {
                Ok(value) => call.set_return_u64(value),
                Err(code) => call.request_exit(code),
            }
        },
    );

    // int GetTextFaceA/W(HDC, int count, LPSTR): the characters copied, with
    // the terminator, or (count 0, no buffer) the length needed.
    for (function, wide) in [("GetTextFaceA", false), ("GetTextFaceW", true)] {
        let s = state.clone();
        registry.register(
            TEXT_MEASURE,
            Evidence::Documented,
            GDI32,
            function,
            3,
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let face = font_of(&s, &dc).face;
                let unit = if wide { 2 } else { 1 };
                let mut bytes = encode(&face, wide);
                bytes.extend(vec![0u8; unit]);
                let units = bytes.len() / unit;
                let room = call.u64(1) as i32;
                if call.u64(2) == 0 {
                    return call.set_return_u64(units as u64);
                }
                let take = units.min(room.max(0) as usize);
                if take == 0 {
                    return call.set_return_u64(0);
                }
                let mut out = bytes[..take * unit].to_vec();
                if take < units {
                    let end = out.len();
                    out[end - unit..].fill(0);
                }
                if s.host.write(call.u64(2) as usize, &out).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(take as u64);
            },
        );
    }

    // BOOL GetTextExtentPoint32A/W(HDC, LPCSTR, int c, LPSIZE), and the
    // older GetTextExtentPointA/W
    for (function, wide) in [
        ("GetTextExtentPoint32A", false),
        ("GetTextExtentPoint32W", true),
        ("GetTextExtentPointA", false),
        ("GetTextExtentPointW", true),
    ] {
        let s = state.clone();
        registry.register(
            TEXT_MEASURE,
            Evidence::Documented,
            GDI32,
            function,
            4,
            move |call| {
                let (hdc, ptr, count, out) =
                    (call.u64(0), call.u64(1), call.u64(2) as i32, call.u64(3));
                let Some(dc) = dc_of(&s, hdc) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let Some(text) = text_arg(&s, ptr, count.max(0), wide) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let font = font_of(&s, &dc);
                let width = measured_text_width(&font, &text);
                let mut b = [0u8; 8];
                b[..4].copy_from_slice(&width.to_le_bytes());
                b[4..].copy_from_slice(&font.height.to_le_bytes());
                if gdi_text_trace_enabled(&s) {
                    static LOGS: std::sync::atomic::AtomicUsize =
                        std::sync::atomic::AtomicUsize::new(0);
                    if LOGS.fetch_add(1, Ordering::Relaxed) < 2000 {
                        eprintln!(
                            "GDI-TEXT-EXTENT face={:?} requested_height={} font_height={} width={} text={text:?}",
                            font.face, font.requested_height, font.height, width
                        );
                    }
                }
                if out == 0 || s.host.write(out as usize, &b).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(1);
            },
        );
    }

    // BOOL GetTextExtentExPointA/W(HDC, LPCSTR, int cch, int nMaxExtent,
    // LPINT lpnFit, LPINT lpnDx, LPSIZE): like GetTextExtentPoint32, but
    // also reports how many characters fit in nMaxExtent and each
    // character's cumulative extent. RootsMagic's layout engine probes a
    // font's metrics by measuring the whole alphabet through this call, so
    // without it text layout has no widths to work from (INFERRED from a
    // Windows-oracle Wine trace: real RootsMagic calls this repeatedly at
    // startup and nothing else for the same purpose).
    for (function, wide) in [
        ("GetTextExtentExPointA", false),
        ("GetTextExtentExPointW", true),
    ] {
        let s = state.clone();
        registry.register(
            TEXT_MEASURE,
            Evidence::Inferred,
            GDI32,
            function,
            7,
            move |call| {
                let (hdc, ptr, count, max_extent) = (
                    call.u64(0),
                    call.u64(1),
                    call.u64(2) as i32,
                    call.u64(3) as i32,
                );
                let (fit_ptr, dx_ptr, size_ptr) = (call.u64(4), call.u64(5), call.u64(6));
                let Some(dc) = dc_of(&s, hdc) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let Some(text) = text_arg(&s, ptr, count.max(0), wide) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let font = font_of(&s, &dc);
                let chars: Vec<char> = text.chars().collect();
                if dx_ptr != 0 {
                    let dx: Vec<u8> = (1..=chars.len() as i32)
                        .flat_map(|i| (font.advance * i).to_le_bytes())
                        .collect();
                    if !dx.is_empty() && s.host.write(dx_ptr as usize, &dx).is_err() {
                        return fail(&s, call, 0, ERROR_NOACCESS);
                    }
                }
                if fit_ptr != 0 {
                    let fit = if max_extent < 0 {
                        chars.len() as i32
                    } else {
                        (max_extent / font.advance.max(1)).min(chars.len() as i32)
                    };
                    if s.host.write(fit_ptr as usize, &fit.to_le_bytes()).is_err() {
                        return fail(&s, call, 0, ERROR_NOACCESS);
                    }
                }
                if size_ptr != 0 {
                    let width = measured_text_width(&font, &text);
                    let mut b = [0u8; 8];
                    b[..4].copy_from_slice(&width.to_le_bytes());
                    b[4..].copy_from_slice(&font.height.to_le_bytes());
                    if gdi_text_trace_enabled(&s) {
                        static LOGS: std::sync::atomic::AtomicUsize =
                            std::sync::atomic::AtomicUsize::new(0);
                        if LOGS.fetch_add(1, Ordering::Relaxed) < 2000 {
                            eprintln!(
                                "GDI-TEXT-EXTENT-EX face={:?} requested_height={} font_height={} width={} text={text:?}",
                                font.face, font.requested_height, font.height, width
                            );
                        }
                    }
                    if s.host.write(size_ptr as usize, &b).is_err() {
                        return fail(&s, call, 0, ERROR_NOACCESS);
                    }
                }
                call.set_return_u64(1);
            },
        );
    }

    // DWORD GetGlyphOutlineA/W(HDC, UINT uChar, UINT uFormat, LPGLYPHMETRICS,
    // DWORD cbBuffer, LPVOID lpvBuffer, const MAT2 *): a character's metrics
    // and, for GGO_BITMAP (the only raster format produced; GGO_NATIVE/
    // GGO_BEZIER outlines are not), its bitmap from Tequila's own 8x8 font,
    // bit-reversed per row into Windows' MSB-leftmost row format and padded
    // to a 4-byte stride. RootsMagic's text layout fetches every glyph this
    // way (INFERRED from a Windows-oracle Wine trace: tens of thousands of
    // real `GetGlyphOutline`-equivalent calls at startup, one per character
    // measured or drawn); without it, no glyph bitmap is ever available to
    // render, so no text appears even though layout still proceeds.
    const GGO_METRICS: u32 = 0;
    const GGO_GLYPH_INDEX: u32 = 0x80;
    const GDI_ERROR: u64 = 0xFFFF_FFFF;
    for (function, wide) in [("GetGlyphOutlineA", false), ("GetGlyphOutlineW", true)] {
        let _ = wide;
        let s = state.clone();
        registry.register(
            TEXT_MEASURE,
            Evidence::Inferred,
            GDI32,
            function,
            7,
            move |call| {
                let (hdc, uchar, uformat) = (call.u64(0), call.u64(1) as u32, call.u64(2) as u32);
                let (metrics_ptr, buffer_size, buffer_ptr) =
                    (call.u64(3), call.u64(4) as usize, call.u64(5));
                let Some(dc) = dc_of(&s, hdc) else {
                    return fail(&s, call, GDI_ERROR, ERROR_INVALID_HANDLE);
                };
                let font = font_of(&s, &dc);
                if metrics_ptr != 0 {
                    let mut m = [0u8; 20];
                    m[0..4].copy_from_slice(&(tequila_gdi::GLYPH_WIDTH as u32).to_le_bytes());
                    m[4..8].copy_from_slice(&(tequila_gdi::GLYPH_HEIGHT as u32).to_le_bytes());
                    m[16..18].copy_from_slice(&(font.advance as i16).to_le_bytes());
                    if s.host.write(metrics_ptr as usize, &m).is_err() {
                        return fail(&s, call, GDI_ERROR, ERROR_NOACCESS);
                    }
                }
                if uformat & !GGO_GLYPH_INDEX == GGO_METRICS {
                    return call.set_return_u64(0);
                }
                let stride = 4usize; // (GLYPH_WIDTH=8 bits).div_ceil(32) * 4
                let required = stride * tequila_gdi::GLYPH_HEIGHT as usize;
                if buffer_ptr == 0 || buffer_size == 0 {
                    return call.set_return_u64(required as u64);
                }
                if buffer_size < required {
                    return fail(&s, call, GDI_ERROR, 122); // ERROR_INSUFFICIENT_BUFFER
                }
                let Some(ch) = char::from_u32(uchar & !GGO_GLYPH_INDEX) else {
                    return fail(&s, call, GDI_ERROR, ERROR_INVALID_PARAMETER);
                };
                let rows = tequila_gdi::glyph(ch);
                let mut bytes = vec![0u8; required];
                for (row, bits) in rows.iter().enumerate() {
                    let mut reversed = 0u8;
                    for col in 0..8 {
                        if bits & (1 << col) != 0 {
                            reversed |= 1 << (7 - col);
                        }
                    }
                    bytes[row * stride] = reversed;
                }
                if s.host.write(buffer_ptr as usize, &bytes).is_err() {
                    return fail(&s, call, GDI_ERROR, ERROR_NOACCESS);
                }
                call.set_return_u64(required as u64);
            },
        );
    }

    // BOOL GetCharWidth32A/W(HDC, UINT first, UINT last, LPINT widths), and
    // GetCharWidthA/W: the advance of each character (they are all alike).
    for (function, wide) in [
        ("GetCharWidth32A", false),
        ("GetCharWidth32W", true),
        ("GetCharWidthA", false),
        ("GetCharWidthW", true),
    ] {
        let s = state.clone();
        registry.register(
            TEXT_MEASURE,
            Evidence::Documented,
            GDI32,
            function,
            4,
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let (first, last) = (call.u64(1) as u32, call.u64(2) as u32);
                if last < first || last - first > 0xFFFF {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let advance = font_of(&s, &dc).advance;
                let bytes: Vec<u8> = (first..=last).flat_map(|_| advance.to_le_bytes()).collect();
                let _ = wide;
                if s.host.write(call.u64(3) as usize, &bytes).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(1);
            },
        );
    }

    // UINT SetTextAlign(HDC, UINT): the previous flags; UINT GetTextAlign(HDC)
    let s = state.clone();
    registry.register(
        TEXT_DRAW,
        Evidence::Documented,
        GDI32,
        "SetTextAlign",
        2,
        move |call| match update_dc(&s, call.u64(0), |dc| {
            std::mem::replace(&mut dc.text_align, call.u64(1) as u32)
        }) {
            Some(previous) => call.set_return_u64(u64::from(previous)),
            None => fail(&s, call, u64::from(u32::MAX), ERROR_INVALID_HANDLE),
        },
    );
    let s = state.clone();
    registry.register(
        TEXT_DRAW,
        Evidence::Documented,
        GDI32,
        "GetTextAlign",
        1,
        move |call| match dc_of(&s, call.u64(0)) {
            Some(dc) => call.set_return_u64(u64::from(dc.text_align)),
            None => fail(&s, call, u64::from(u32::MAX), ERROR_INVALID_HANDLE),
        },
    );

    // BOOL TextOutA/W(HDC, x, y, LPCSTR, int c): the text at (x, y), placed
    // by the text alignment (TA_UPDATECP: at, and moves, the current position).
    for (function, wide) in [("TextOutA", false), ("TextOutW", true)] {
        let s = state.clone();
        registry.register(
            TEXT_DRAW,
            Evidence::Documented,
            GDI32,
            function,
            5,
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let Some(text) = text_arg(&s, call.u64(3), (call.u64(4) as i32).max(0), wide)
                else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let font = font_of(&s, &dc);
                let (x, y) = if dc.text_align & TA_UPDATECP != 0 {
                    dc.position
                } else {
                    (call.u64(1) as i32, call.u64(2) as i32)
                };
                trace_gdi_text(
                    &s,
                    function,
                    call.u64(0),
                    &dc,
                    &font,
                    x,
                    y,
                    dc.clip,
                    "",
                    &text,
                );
                let width = draw_line(&s, &dc, &font, x, y, &text, dc.clip, None);
                if dc.text_align & TA_UPDATECP != 0 {
                    update_dc(&s, call.u64(0), |d| d.position = (x + width, y));
                }
                call.set_return_u64(1);
            },
        );
    }

    // BOOL ExtTextOutA/W(HDC, x, y, UINT options, const RECT *, LPCSTR, UINT c,
    // const INT *dx): ETO_OPAQUE fills the rectangle with the background
    // color first, ETO_CLIPPED clips to it. Character spacing (dx) is not used.
    for (function, wide) in [("ExtTextOutA", false), ("ExtTextOutW", true)] {
        let s = state.clone();
        registry.register(
            TEXT_DRAW,
            Evidence::Documented,
            GDI32,
            function,
            8,
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let options = call.u64(3) as u32;
                let rect = if call.u64(4) != 0 {
                    read_rect(&s, call.u64(4))
                } else {
                    None
                };
                let text = if call.u64(5) == 0 || call.u64(6) as u32 == 0 {
                    String::new()
                } else {
                    match text_arg(&s, call.u64(5), call.u64(6) as i32, wide) {
                        Some(t) => t,
                        None => return fail(&s, call, 0, ERROR_NOACCESS),
                    }
                };
                let font = font_of(&s, &dc);
                let opaque = (options & ETO_OPAQUE != 0).then_some(rect).flatten();
                let clip = match (options & ETO_CLIPPED != 0, rect) {
                    (true, Some(r)) => dc.clip.intersect(&r.offset(dc.origin.0, dc.origin.1)),
                    _ => dc.clip,
                };
                let (x, y) = if dc.text_align & TA_UPDATECP != 0 {
                    dc.position
                } else {
                    (call.u64(1) as i32, call.u64(2) as i32)
                };
                trace_gdi_text(
                    &s,
                    function,
                    call.u64(0),
                    &dc,
                    &font,
                    x,
                    y,
                    clip,
                    &format!("options={options:#x} rect={rect:?}"),
                    &text,
                );
                let width = draw_line(&s, &dc, &font, x, y, &text, clip, opaque);
                if dc.text_align & TA_UPDATECP != 0 {
                    update_dc(&s, call.u64(0), |d| d.position = (x + width, y));
                }
                call.set_return_u64(1);
            },
        );
    }

    // int DrawTextA/W(HDC, LPCSTR, int c, RECT *, UINT format);
    // int DrawTextExA/W(..., DRAWTEXTPARAMS *): the height of the text. With
    // DT_CALCRECT nothing is drawn and the rectangle becomes the text's.
    for (function, wide, ex) in [
        ("DrawTextA", false, false),
        ("DrawTextW", true, false),
        ("DrawTextExA", false, true),
        ("DrawTextExW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            TEXT_DRAW,
            Evidence::Documented,
            USER32,
            function,
            if ex { 6 } else { 5 },
            move |call| {
                let (hdc, ptr, count, rect_ptr, format) = (
                    call.u64(0),
                    call.u64(1),
                    call.u64(2) as i32,
                    call.u64(3),
                    call.u64(4) as u32,
                );
                let (Some(dc), Some(rect)) = (dc_of(&s, hdc), read_rect(&s, rect_ptr)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let Some(text) = text_arg(&s, ptr, count, wide) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let font = font_of(&s, &dc);
                let width = rect.right - rect.left;
                trace_gdi_text(
                    &s,
                    function,
                    hdc,
                    &dc,
                    &font,
                    rect.left,
                    rect.top,
                    dc.clip,
                    &format!("rect={rect:?} flags={format:#x}"),
                    &text,
                );
                let flags = LayoutFlags {
                    single_line: format & DT_SINGLELINE != 0,
                    word_break: format & DT_WORDBREAK != 0 && format & DT_SINGLELINE == 0,
                    expand_tabs: format & DT_EXPANDTABS != 0,
                    no_prefix: format & DT_NOPREFIX != 0,
                    end_ellipsis: format & (DT_END_ELLIPSIS | DT_PATH_ELLIPSIS | DT_WORD_ELLIPSIS)
                        != 0,
                };
                let lines = layout(&font, &text, width, flags);
                let total = lines.len() as i32 * font.height;
                if format & DT_CALCRECT != 0 {
                    let widest = lines.iter().map(|l| l.width).max().unwrap_or(0);
                    let calc = Rect::new(
                        rect.left,
                        rect.top,
                        if flags.word_break {
                            rect.right
                        } else {
                            rect.left + widest
                        },
                        rect.top + total,
                    );
                    if !write_rect(&s, rect_ptr, &calc) {
                        return fail(&s, call, 0, ERROR_NOACCESS);
                    }
                    return call.set_return_u64(total as u64);
                }
                let clip = if format & DT_NOCLIP != 0 {
                    dc.clip
                } else {
                    dc.clip.intersect(&rect.offset(dc.origin.0, dc.origin.1))
                };
                let mut y = if flags.single_line || lines.len() == 1 {
                    match format & (DT_VCENTER | DT_BOTTOM) {
                        DT_VCENTER => rect.top + (rect.bottom - rect.top - total) / 2,
                        DT_BOTTOM => rect.bottom - total,
                        _ => rect.top,
                    }
                } else {
                    rect.top
                };
                let (fg, bg) = (
                    pixel_of(dc.text_color),
                    (dc.bk_mode == OPAQUE).then(|| pixel_of(dc.bk_color)),
                );
                for line in &lines {
                    let x = match format & (DT_CENTER | DT_RIGHT) {
                        DT_CENTER => rect.left + (width - line.width) / 2,
                        DT_RIGHT => rect.right - line.width,
                        _ => rect.left,
                    };
                    let (sx, sy) = (x + dc.origin.0, y + dc.origin.1);
                    draw(&s, &dc, |bitmap| {
                        bitmap.text_in(&font, sx, sy, &line.text, &clip, fg, bg);
                        // The mnemonic is underlined.
                        if let Some(m) = line.mnemonic {
                            let at = sy + font.ascent() + 1;
                            let left = sx + font.advance * m as i32;
                            bitmap.fill(
                                &Rect::new(left, at, left + font.advance, at + 1),
                                &clip,
                                fg,
                            );
                        }
                    });
                    y += font.height;
                }
                call.set_return_u64(total as u64);
            },
        );
    }

    // int GetDeviceCaps(HDC, int index): the host's real DPI and the
    // screen's size.
    let s = state.clone();
    registry.register(
        DEVICE_CAPS_GET,
        Evidence::Inferred,
        GDI32,
        "GetDeviceCaps",
        2,
        move |call| {
            if dc_of(&s, call.u64(0)).is_none() {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
            let (w, h) = s.display.screen_size();
            let dpi = s.display.dpi();
            // Millimeters for a pixel count at the host's real DPI.
            let mm = |px: u32| (i64::from(px) * 254 / (i64::from(dpi) * 10)) as i64;
            let v: i64 = match call.u64(1) as i32 {
                0 => 0x400,                // DRIVERVERSION
                2 => 1,                    // TECHNOLOGY: DT_RASDISPLAY
                4 => mm(w),                // HORZSIZE
                6 => mm(h),                // VERTSIZE
                8 => i64::from(w),         // HORZRES
                10 => i64::from(h),        // VERTRES
                12 => 32,                  // BITSPIXEL
                14 => 1,                   // PLANES
                16 | 18 | 24 => -1,        // NUMBRUSHES, NUMPENS, NUMCOLORS
                22 => 0,                   // NUMFONTS
                26 => 0,                   // PDEVICESIZE
                28..=34 => 0xFF,           // CURVECAPS, LINECAPS, POLYGONALCAPS
                36 => 1,                   // CLIPCAPS
                38 => 0xA89, // RASTERCAPS: BITBLT | BITMAP64 | DI_BITMAP | DIBTODEV | STRETCHBLT
                40 | 42 => 36, // ASPECTX, ASPECTY
                44 => 51,    // ASPECTXY
                88 | 90 => i64::from(dpi), // LOGPIXELSX, LOGPIXELSY
                104 | 106 => 0, // SIZEPALETTE, NUMRESERVED
                108 => 24,   // COLORRES
                _ => 0,
            };
            call.set_return_u64(v as u64);
        },
    );

    // int MulDiv(int, int, int): a * b / c, rounded to nearest, or -1 for a
    // zero divisor or a result that does not fit.
    registry.register(
        MATH_MULDIV,
        Evidence::Documented,
        KERNEL32,
        "MulDiv",
        3,
        move |call| {
            let (a, b, c) = (
                i64::from(call.u64(0) as i32),
                i64::from(call.u64(1) as i32),
                i64::from(call.u64(2) as i32),
            );
            let minus_one = -1i32 as i64 as u64;
            if c == 0 {
                return call.set_return_u64(minus_one);
            }
            // Rounded to nearest, halves away from zero.
            let product = a * b;
            let sign = if (product < 0) != (c < 0) { -1 } else { 1 };
            let result = sign * ((product.abs() + c.abs() / 2) / c.abs());
            call.set_return_u64(if i32::try_from(result).is_ok() {
                result as i32 as i64 as u64
            } else {
                minus_one
            });
        },
    );

    // int GetObjectA/W(HGDIOBJ, int cb, LPVOID): the LOGFONT, BITMAP, LOGBRUSH or
    // LOGPEN of the object, or, with no buffer, the size it needs.
    for (function, wide) in [("GetObjectA", false), ("GetObjectW", true)] {
        let s = state.clone();
        registry.register(
            OBJECT_GET,
            Evidence::Documented,
            GDI32,
            function,
            3,
            move |call| {
                let (handle, cb, buffer) = (call.u64(0), call.u64(1) as i32, call.u64(2));
                let (fonts, bitmap, dib, object, pattern) = {
                    let gdi = s.gdi.lock().expect("gdi mutex");
                    (
                        gdi.fonts.get(&handle).cloned(),
                        gdi.bitmaps.get(&handle).map(|b| (b.width(), b.height())),
                        gdi.dibs.get(&handle).cloned(),
                        gdi.objects.get(&handle).copied(),
                        gdi.patterns.get(&handle).cloned(),
                    )
                };
                let bytes: Vec<u8> = if let Some(f) = fonts {
                    let mut b = vec![0u8; if wide { 92 } else { 60 }];
                    b[0..4].copy_from_slice(&f.requested_height.to_le_bytes());
                    b[4..8].copy_from_slice(&if f.native { 0 } else { f.advance }.to_le_bytes());
                    b[16..20].copy_from_slice(&f.weight.to_le_bytes());
                    b[20..24].copy_from_slice(&[
                        f.italic as u8,
                        f.underline as u8,
                        f.strike_out as u8,
                        f.charset,
                    ]);
                    let face = encode(&f.face, wide);
                    let room = if wide { 62 } else { 31 };
                    let n = face.len().min(room);
                    b[28..28 + n].copy_from_slice(&face[..n]);
                    b
                } else if let Some(dib) = dib {
                    // A DIB section returns DIBSECTION (104 bytes), which
                    // starts with the ordinary 32-byte BITMAP followed by
                    // its BITMAPINFOHEADER and section fields.
                    let (w, h) = bitmap.unwrap_or((dib.info.width, dib.info.height));
                    let mut b = vec![0u8; 104];
                    b[4..8].copy_from_slice(&(w as i32).to_le_bytes());
                    // BITMAP.bmHeight is always a positive pixel count. The
                    // top-down sign belongs to DIBSECTION.dsBmih.biHeight,
                    // which is copied below from the original DIB header.
                    b[8..12].copy_from_slice(&(h as i32).to_le_bytes());
                    b[12..16].copy_from_slice(&(dib.info.stride() as i32).to_le_bytes());
                    b[16..18].copy_from_slice(&1u16.to_le_bytes());
                    b[18..20].copy_from_slice(&(dib.info.bits as u16).to_le_bytes());
                    b[24..32].copy_from_slice(&dib.pointer.to_le_bytes());
                    b[32..72].copy_from_slice(&dib.header);
                    b
                } else if let Some((w, h)) = bitmap {
                    let mut b = vec![0u8; 32];
                    b[4..8].copy_from_slice(&(w as i32).to_le_bytes());
                    b[8..12].copy_from_slice(&(h as i32).to_le_bytes());
                    b[12..16].copy_from_slice(&((w * 4) as i32).to_le_bytes()); // bmWidthBytes
                    b[16..18].copy_from_slice(&1u16.to_le_bytes()); // bmPlanes
                    b[18..20].copy_from_slice(&32u16.to_le_bytes()); // bmBitsPixel
                    b
                } else if let Some(p) = pattern {
                    // LOGBRUSH: BS_HATCHED (2) with the style, or BS_PATTERN (3) with the bitmap's
                    // handle, which a brush made from a picture does not keep (0).
                    let mut b = vec![0u8; 16];
                    b[0..4].copy_from_slice(
                        &(if p.hatch.is_some() { 2u32 } else { 3u32 }).to_le_bytes(),
                    );
                    b[4..8].copy_from_slice(&super::brushes::representative(&p).to_le_bytes());
                    b[8..16].copy_from_slice(&u64::from(p.hatch.unwrap_or(0)).to_le_bytes());
                    b
                } else {
                    match object {
                        Some(Object::Brush(color)) => {
                            let mut b = vec![0u8; 16];
                            b[0..4].copy_from_slice(
                                &(if color.is_some() { 0u32 } else { 1u32 }).to_le_bytes(),
                            ); // BS_SOLID / BS_NULL
                            b[4..8].copy_from_slice(&color.unwrap_or(0).to_le_bytes());
                            b
                        }
                        Some(Object::Pen(p)) => {
                            let mut b = vec![0u8; 16];
                            b[0..4].copy_from_slice(&p.style.to_le_bytes());
                            b[4..8].copy_from_slice(&p.width.to_le_bytes());
                            b[12..16].copy_from_slice(&p.color.to_le_bytes());
                            b
                        }
                        _ => return fail(&s, call, 0, ERROR_INVALID_HANDLE),
                    }
                };
                if buffer == 0 {
                    return call.set_return_u64(bytes.len() as u64);
                }
                let n = bytes.len().min(cb.max(0) as usize);
                if s.host.write(buffer as usize, &bytes[..n]).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(n as u64);
            },
        );
    }

    // GDI font enumeration calls the guest callback with native A/W records.
    for (function, wide) in [
        ("EnumFontFamiliesExA", false),
        ("EnumFontFamiliesExW", true),
    ] {
        let s = state.clone();
        registry.register(
            TEXT_MEASURE,
            Evidence::Inferred,
            GDI32,
            function,
            5,
            move |call| {
                let hdc = call.u64(0);
                let Some(dc) = dc_of(&s, hdc) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let lf_size = if wide { 92 } else { 60 };
                let Some(input) = read_bytes(&s, call.u64(1), lf_size) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let face = face_at(&input[28..], wide);
                let callback = call.u64(2);
                if callback == 0 {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let enum_size = if wide { 348 } else { 188 };
                let names = [
                    "Arial",
                    "Times New Roman",
                    "Courier New",
                    "Tahoma",
                    "Verdana",
                ];
                let mut result = 0;
                for name in names {
                    if !face.is_empty() && !name.eq_ignore_ascii_case(&face) {
                        continue;
                    }
                    let mut bytes = vec![0u8; enum_size + 160];
                    bytes[..lf_size].copy_from_slice(&input);
                    let mut face_bytes = encode(name, wide);
                    face_bytes.resize(if wide { 64 } else { 32 }, 0);
                    bytes[28..28 + face_bytes.len()].copy_from_slice(&face_bytes);
                    let mut full_name = encode(name, wide);
                    full_name.resize(if wide { 128 } else { 64 }, 0);
                    bytes[lf_size..lf_size + full_name.len()].copy_from_slice(&full_name);
                    let metrics = text_metrics_bytes(&font_of(&s, &dc), wide);
                    bytes[enum_size..enum_size + metrics.len()].copy_from_slice(&metrics);
                    let heap = match s.heaps.process_heap() {
                        Ok(h) => h,
                        Err(_) => return fail(&s, call, 0, ERROR_NOT_ENOUGH_MEMORY),
                    };
                    let ptr = match s.heaps.alloc(heap, bytes.len(), true) {
                        Ok(p) => p,
                        Err(_) => return fail(&s, call, 0, ERROR_NOT_ENOUGH_MEMORY),
                    };
                    if s.host.write(ptr, &bytes).is_err() {
                        return fail(&s, call, 0, ERROR_NOACCESS);
                    }
                    match super::window::call_guest(
                        callback,
                        &[ptr as u64, (ptr + enum_size) as u64, 4, call.u64(3)],
                    ) {
                        Ok(value) => {
                            result = value;
                            if value == 0 {
                                break;
                            }
                        }
                        Err(code) => return call.request_exit(code),
                    }
                }
                call.set_return_u64(result);
            },
        );
    }

    // int SetMapMode(HDC, int): only MM_TEXT (1), pixels with y down, exists;
    // the previous mode is always MM_TEXT. int GetMapMode(HDC).
    let s = state.clone();
    registry.register(
        DEVICE_CAPS_GET,
        Evidence::Inferred,
        GDI32,
        "SetMapMode",
        2,
        move |call| {
            if dc_of(&s, call.u64(0)).is_none() {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
            call.set_return_u64(1);
        },
    );
    let s = state.clone();
    registry.register(
        DEVICE_CAPS_GET,
        Evidence::Inferred,
        GDI32,
        "GetMapMode",
        1,
        move |call| {
            if dc_of(&s, call.u64(0)).is_none() {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
            call.set_return_u64(1);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_are_laid_out_as_the_a_and_w_structures_are() {
        let f = Font::create(-13, 0, 700, true, false, false, 1, "Tahoma");
        let a = text_metrics_bytes(&f, false);
        assert_eq!(a.len(), 56);
        assert_eq!(i32_at(&a, 0), 16, "tmHeight");
        assert_eq!(i32_at(&a, 28), 700, "tmWeight");
        assert_eq!(&a[44..48], &[0x20, 0xFF, 0x3F, 0x20]);
        assert_eq!(
            &a[48..53],
            &[1, 0, 0, 0x30, 1],
            "italic, underline, strike-out, pitch, charset"
        );
        let w = text_metrics_bytes(&f, true);
        assert_eq!(w.len(), 60);
        assert_eq!(&w[44..46], &0x20u16.to_le_bytes());
        assert_eq!(&w[46..48], &0xFFFFu16.to_le_bytes());
        assert_eq!(&w[52..57], &[1, 0, 0, 0x30, 1]);
    }

    #[test]
    fn face_names_are_read_from_their_fixed_fields() {
        let mut field = vec![0u8; 32];
        field[..6].copy_from_slice(b"Arial\0");
        assert_eq!(face_at(&field, false), "Arial");
        let wide: Vec<u8> = "Segoe UI"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(face_at(&wide, true), "Segoe UI");
    }
}
