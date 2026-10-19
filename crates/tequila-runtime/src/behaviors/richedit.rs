//! RichEdit text streaming and character/paragraph format models.
//! Loaded RTF is retained verbatim until edited; formatting messages update
//! the model used when serializing edited text.
use tequila_host::Host;

use super::{
    controls::{self, CharFmt, ParaFmt},
    state::ProcessState,
    window::{call_guest, GuestExit},
};

const EM_STREAMIN: u32 = 0x0449;
const EM_STREAMOUT: u32 = 0x044A;
const EM_SETPARAFORMAT: u32 = 0x0447;
const EM_GETPARAFORMAT: u32 = 0x043D;
const EM_GETCHARFORMAT: u32 = 0x043A;
const EM_SETCHARFORMAT: u32 = 0x0444;
const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_EXGETSEL: u32 = 0x0434;
const EM_EXSETSEL: u32 = 0x0437;
const SCF_SELECTION: u64 = 0x0001;
const CFM_BOLD: u32 = 0x0000_0001;
const CFM_ITALIC: u32 = 0x0000_0002;
const CFM_UNDERLINE: u32 = 0x0000_0004;
const CFM_STRIKEOUT: u32 = 0x0000_0008;
const CFM_COLOR: u32 = 0x4000_0000;
const CFM_FACE: u32 = 0x2000_0000;
const CFM_SIZE: u32 = 0x8000_0000;
const CFE_BOLD: u32 = 0x0000_0001;
const CFE_ITALIC: u32 = 0x0000_0002;
const CFE_UNDERLINE: u32 = 0x0000_0004;
const CFE_STRIKEOUT: u32 = 0x0000_0008;
const CFE_AUTOCOLOR: u32 = 0x4000_0000;
const SF_RTF: u64 = 2;
const SF_RTFNOOBJS: u64 = 3;
const SF_UNICODE: u64 = 0x10;
const MAX_STREAM: usize = 16 * 1024 * 1024;

pub(super) fn proc<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    msg: u32,
    wp: u64,
    lp: u64,
) -> Result<u64, GuestExit> {
    match msg {
        EM_GETSEL => Ok(get_selection(s, hwnd, wp, lp)),
        EM_SETSEL => set_selection(s, hwnd, wp as u32 as i32, lp as u32 as i32),
        EM_EXGETSEL => {
            ex_get_selection(s, hwnd, lp);
            Ok(0)
        }
        EM_EXSETSEL => ex_set_selection(s, hwnd, lp),
        EM_SETPARAFORMAT => Ok(para_format(s, hwnd, lp, true)),
        EM_GETPARAFORMAT => Ok(para_format(s, hwnd, lp, false)),
        EM_STREAMIN => stream_in(s, hwnd, wp, lp),
        EM_STREAMOUT => stream_out(s, hwnd, wp, lp),
        EM_SETCHARFORMAT => Ok(set_char_format(s, hwnd, wp, lp)),
        EM_GETCHARFORMAT => Ok(get_char_format(s, hwnd, wp, lp)),
        _ => controls::edit_proc(s, hwnd, msg, wp, lp),
    }
}

/// RichEdit positions are UTF-16 code-unit offsets. The control's shared edit
/// model stores Unicode scalar positions, so offsets inside a surrogate pair
/// are clamped to the preceding scalar boundary.
fn utf16_to_scalar(text: &str, offset: i32) -> i32 {
    if offset < 0 {
        return offset;
    }
    let target = offset as usize;
    let mut units = 0;
    let mut scalars = 0;
    for ch in text.chars() {
        let next = units + ch.len_utf16();
        if target < next {
            return scalars;
        }
        units = next;
        scalars += 1;
    }
    scalars
}

fn scalar_to_utf16(text: &str, offset: usize) -> usize {
    text.chars().take(offset).map(char::len_utf16).sum()
}

fn set_selection<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    start: i32,
    end: i32,
) -> Result<u64, GuestExit> {
    let text = super::window::window_text(s, hwnd).unwrap_or_default();
    let start = utf16_to_scalar(&text, start);
    let end = utf16_to_scalar(&text, end);
    controls::edit_proc(s, hwnd, EM_SETSEL, start as u32 as u64, end as u32 as u64).map(|_| 0)
}

fn get_selection<H: Host>(s: &ProcessState<'_, H>, hwnd: u64, start_ptr: u64, end_ptr: u64) -> u64 {
    let text = super::window::window_text(s, hwnd).unwrap_or_default();
    let (start, end) = controls::with(s, hwnd, |control| controls::selection(control));
    let (start, end) = (scalar_to_utf16(&text, start), scalar_to_utf16(&text, end));
    for (ptr, value) in [(start_ptr, start), (end_ptr, end)] {
        if ptr != 0 {
            let _ = s.host.write(ptr as usize, &(value as u32).to_le_bytes());
        }
    }
    if start > 0xFFFF || end > 0xFFFF {
        u32::MAX.into()
    } else {
        (start as u64) | ((end as u64) << 16)
    }
}

fn ex_get_selection<H: Host>(s: &ProcessState<'_, H>, hwnd: u64, range_ptr: u64) {
    if range_ptr == 0 {
        return;
    }
    let text = super::window::window_text(s, hwnd).unwrap_or_default();
    let (start, end) = controls::with(s, hwnd, |control| controls::selection(control));
    let start = scalar_to_utf16(&text, start) as i32;
    let end = scalar_to_utf16(&text, end) as i32;
    let mut bytes = [0; 8];
    bytes[..4].copy_from_slice(&start.to_le_bytes());
    bytes[4..].copy_from_slice(&end.to_le_bytes());
    let _ = s.host.write(range_ptr as usize, &bytes);
}

fn ex_set_selection<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    range_ptr: u64,
) -> Result<u64, GuestExit> {
    let mut bytes = [0; 8];
    if range_ptr == 0 || s.host.read(range_ptr as usize, &mut bytes).is_err() {
        return Ok(0);
    }
    let start = i32::from_le_bytes(bytes[..4].try_into().unwrap());
    let end = i32::from_le_bytes(bytes[4..].try_into().unwrap());
    set_selection(s, hwnd, start, end)
}

// Supported PFM_* fields in the common 156-byte PARAFORMAT prefix.
const PARA_MASK: u32 = 0x1f;
fn para_format<H: Host>(s: &ProcessState<'_, H>, hwnd: u64, ptr: u64, set: bool) -> u64 {
    let mut size = [0; 4];
    if ptr == 0 || s.host.read(ptr as usize, &mut size).is_err() {
        return 0;
    }
    let cb = u32::from_le_bytes(size);
    if cb != 156 && cb != 188 {
        return 0;
    }
    let mut bytes = [0u8; 156];
    if s.host.read(ptr as usize, &mut bytes).is_err() {
        return 0;
    }
    let word = |at| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
    let long = |at| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let mask = long(4) as u32;
    let tabs = word(26) as usize;
    // Reject unsupported fields rather than claiming to have applied them.
    if set
        && (mask & !(PARA_MASK | 0x8000_0000) != 0
            || mask & 8 != 0 && !(1..=3).contains(&word(24))
            || mask & 16 != 0
                && (tabs > 32
                    || (0..tabs).any(|i| {
                        long(28 + i * 4) < 0 || long(28 + i * 4) as u32 & 0xff00_0000 != 0
                    })))
    {
        return 0;
    }
    let text: Vec<char> = super::window::window_text(s, hwnd)
        .unwrap_or_default()
        .chars()
        .collect();
    let (result, base) = controls::with(s, hwnd, |c| {
        c.para_fmt.resize(
            text.iter().filter(|ch| **ch == '\n').count() + 1,
            ParaFmt::default(),
        );
        let (start, end) = controls::selection(c);
        let first = text[..start.min(text.len())]
            .iter()
            .filter(|ch| **ch == '\n')
            .count();
        let last_at = if end > start { end - 1 } else { end };
        let last = text[..last_at.min(text.len())]
            .iter()
            .filter(|ch| **ch == '\n')
            .count();
        if set {
            let before = c.para_fmt[first..=last].to_vec();
            for f in &mut c.para_fmt[first..=last] {
                if mask & 0x8000_0000 != 0 {
                    f.start = f.start.saturating_add(long(12));
                } else if mask & 1 != 0 {
                    f.start = long(12);
                }
                if mask & 2 != 0 {
                    f.right = long(16);
                }
                if mask & 4 != 0 {
                    f.offset = long(20);
                }
                if mask & 8 != 0 {
                    f.alignment = word(24);
                }
                if mask & 16 != 0 {
                    f.tabs = (0..tabs).map(|i| long(28 + i * 4)).collect();
                }
            }
            if c.para_fmt[first..=last] != before {
                c.modified = true;
                c.retained_rtf = None;
            }
            (1, c.para_fmt[first].clone())
        } else {
            let base = c.para_fmt[first].clone();
            let mut common = PARA_MASK;
            for f in &c.para_fmt[first..=last] {
                if f.start != base.start {
                    common &= !1;
                }
                if f.right != base.right {
                    common &= !2;
                }
                if f.offset != base.offset {
                    common &= !4;
                }
                if f.alignment != base.alignment {
                    common &= !8;
                }
                if f.tabs != base.tabs {
                    common &= !16;
                }
            }
            (common as u64, base)
        }
    });
    if set {
        return result;
    }
    bytes[4..8].copy_from_slice(&(result as u32).to_le_bytes());
    bytes[12..16].copy_from_slice(&base.start.to_le_bytes());
    bytes[16..20].copy_from_slice(&base.right.to_le_bytes());
    bytes[20..24].copy_from_slice(&base.offset.to_le_bytes());
    bytes[24..26].copy_from_slice(&base.alignment.to_le_bytes());
    bytes[26..28].copy_from_slice(&(base.tabs.len() as u16).to_le_bytes());
    for (i, tab) in base.tabs.iter().enumerate() {
        bytes[28 + i * 4..32 + i * 4].copy_from_slice(&tab.to_le_bytes());
    }
    if s.host.write(ptr as usize, &bytes).is_err() {
        return 0;
    }
    result
}

/// The character count of the control's current text.
fn text_len<H: Host>(s: &ProcessState<'_, H>, hwnd: u64) -> usize {
    super::window::window_text(s, hwnd)
        .unwrap_or_default()
        .chars()
        .count()
}

/// Reads the leading `CHARFORMAT`/`CHARFORMAT2` fields common to every
/// variant: dwMask, dwEffects, yHeight (twips) and crTextColor.
fn read_charformat<H: Host>(s: &ProcessState<'_, H>, ptr: u64) -> Option<(u32, u32, i32, u32)> {
    if ptr == 0 {
        return None;
    }
    let mut buf = [0u8; 24];
    s.host.read(ptr as usize, &mut buf).ok()?;
    Some((
        u32::from_le_bytes(buf[4..8].try_into().unwrap()),
        u32::from_le_bytes(buf[8..12].try_into().unwrap()),
        i32::from_le_bytes(buf[12..16].try_into().unwrap()),
        u32::from_le_bytes(buf[20..24].try_into().unwrap()),
    ))
}

/// Reads the `CHARFORMATW::szFaceName` (UTF-16, at offset 26, up to 32 units)
/// when the mask asks for it. Empty or unreadable yields the default face.
fn read_face<H: Host>(s: &ProcessState<'_, H>, ptr: u64) -> Option<String> {
    let mut buf = [0u8; 64];
    s.host.read(ptr as usize + 26, &mut buf).ok()?;
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .take_while(|u| *u != 0)
        .collect();
    (!units.is_empty()).then(|| String::from_utf16_lossy(&units))
}

fn set_char_format<H: Host>(s: &ProcessState<'_, H>, hwnd: u64, wparam: u64, lparam: u64) -> u64 {
    let Some((mask, effects, yheight, color)) = read_charformat(s, lparam) else {
        return 0;
    };
    let face = (mask & CFM_FACE != 0)
        .then(|| read_face(s, lparam))
        .flatten();
    let len = text_len(s, hwnd);
    let selection = wparam & SCF_SELECTION != 0;
    controls::with(s, hwnd, |c| {
        // Intern the requested face into the control's font table.
        let face_idx = face.as_ref().map(|name| {
            c.fonts.iter().position(|f| f == name).unwrap_or_else(|| {
                c.fonts.push(name.clone());
                c.fonts.len() - 1
            }) as u16
        });
        let apply = |f: &mut CharFmt| {
            if mask & CFM_BOLD != 0 {
                f.bold = effects & CFE_BOLD != 0;
            }
            if mask & CFM_ITALIC != 0 {
                f.italic = effects & CFE_ITALIC != 0;
            }
            if mask & CFM_UNDERLINE != 0 {
                f.underline = effects & CFE_UNDERLINE != 0;
            }
            if mask & CFM_STRIKEOUT != 0 {
                f.strikeout = effects & CFE_STRIKEOUT != 0;
            }
            if mask & CFM_SIZE != 0 {
                // CHARFORMAT yHeight is twips; RTF \fs is half-points (twips / 10).
                f.half_points = Some((yheight.max(0) as u32) / 10);
            }
            if mask & CFM_COLOR != 0 {
                f.color = (effects & CFE_AUTOCOLOR == 0).then_some(color & 0x00FF_FFFF);
            }
            if mask & CFM_FACE != 0 {
                f.face = face_idx;
            }
        };
        if wparam & (SCF_SELECTION | 4) == 0 {
            apply(&mut c.default_fmt);
            return;
        }
        c.char_fmt.resize(len, c.default_fmt);
        let (start, end) = if selection {
            controls::selection(c)
        } else {
            (0, len)
        };
        let (start, end) = (start.min(len), end.min(len));
        if selection && start == end {
            // An empty selection sets the format for the next typed run.
            let mut base = c
                .pending_fmt
                .or_else(|| {
                    start
                        .checked_sub(1)
                        .and_then(|i| c.char_fmt.get(i).copied())
                })
                .unwrap_or(c.default_fmt);
            apply(&mut base);
            c.pending_fmt = Some(base);
        } else {
            let mut changed = false;
            for f in &mut c.char_fmt[start..end] {
                let before = *f;
                apply(f);
                changed |= *f != before;
            }
            if changed {
                c.modified = true;
                c.retained_rtf = None;
            }
        }
    });
    1
}

/// The attributes uniform across a run and a representative format: a mask
/// bit is set only when every character agrees (and a size only when set).
fn common_format(fmts: &[CharFmt]) -> (u32, CharFmt) {
    let base = fmts.first().copied().unwrap_or_default();
    let mut mask =
        CFM_BOLD | CFM_ITALIC | CFM_UNDERLINE | CFM_STRIKEOUT | CFM_SIZE | CFM_COLOR | CFM_FACE;
    for f in fmts {
        if f.bold != base.bold {
            mask &= !CFM_BOLD;
        }
        if f.italic != base.italic {
            mask &= !CFM_ITALIC;
        }
        if f.underline != base.underline {
            mask &= !CFM_UNDERLINE;
        }
        if f.strikeout != base.strikeout {
            mask &= !CFM_STRIKEOUT;
        }
        if f.half_points != base.half_points {
            mask &= !CFM_SIZE;
        }
        if f.color != base.color {
            mask &= !CFM_COLOR;
        }
        if f.face != base.face {
            mask &= !CFM_FACE;
        }
    }
    if base.half_points.is_none() {
        mask &= !CFM_SIZE;
    }
    if base.face.is_none() {
        mask &= !CFM_FACE;
    }
    (mask, base)
}

fn get_char_format<H: Host>(s: &ProcessState<'_, H>, hwnd: u64, wparam: u64, lparam: u64) -> u64 {
    if lparam == 0 {
        return 0;
    }
    let len = text_len(s, hwnd);
    let selection = wparam & SCF_SELECTION != 0;
    let (mask, base, face_name) = controls::with(s, hwnd, |c| {
        c.char_fmt.resize(len, c.default_fmt);
        let (start, end) = if selection {
            controls::selection(c)
        } else {
            (0, len)
        };
        let (start, end) = (start.min(len), end.min(len));
        let (mask, base) = if !selection {
            common_format(std::slice::from_ref(&c.default_fmt))
        } else if start == end {
            let f = c
                .pending_fmt
                .or_else(|| {
                    start
                        .checked_sub(1)
                        .and_then(|i| c.char_fmt.get(i).copied())
                })
                .unwrap_or(c.default_fmt);
            common_format(std::slice::from_ref(&f))
        } else {
            common_format(&c.char_fmt[start..end])
        };
        let face_name = base.face.and_then(|i| c.fonts.get(i as usize).cloned());
        (mask, base, face_name)
    });
    let mut effects = 0u32;
    if base.bold {
        effects |= CFE_BOLD;
    }
    if base.italic {
        effects |= CFE_ITALIC;
    }
    if base.underline {
        effects |= CFE_UNDERLINE;
    }
    if base.strikeout {
        effects |= CFE_STRIKEOUT;
    }
    if base.color.is_none() {
        effects |= CFE_AUTOCOLOR;
    }
    // Read cbSize so a short structure is not overwritten past its end.
    let mut size = [0u8; 4];
    if s.host.read(lparam as usize, &mut size).is_err() {
        return 0;
    }
    let cb = u32::from_le_bytes(size) as usize;
    let yheight = base.half_points.unwrap_or(0) as i32 * 10;
    for (offset, value) in [
        (4usize, mask),
        (8, effects),
        (12, yheight as u32),
        (20, base.color.unwrap_or(0)),
    ] {
        if offset + 4 <= cb {
            let _ = s.host.write(lparam as usize + offset, &value.to_le_bytes());
        }
    }
    // szFaceName is at offset 26 (CHARFORMATW, 32 UTF-16 units); write it only
    // when the whole range shares a face and the field fits.
    if mask & CFM_FACE != 0 {
        if let Some(name) = face_name {
            let mut units: Vec<u16> = name.encode_utf16().take(31).collect();
            units.push(0);
            let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
            if 26 + bytes.len() <= cb {
                let _ = s.host.write(lparam as usize + 26, &bytes);
            }
        }
    }
    u64::from(mask)
}

fn stream_in<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    format: u64,
    ptr: u64,
) -> Result<u64, GuestExit> {
    if ptr == 0 {
        return Ok(0);
    }
    let mut es = [0u8; 20];
    if s.host.read(ptr as usize, &mut es).is_err() {
        return Ok(0);
    }
    let cookie = u64::from_le_bytes(es[0..8].try_into().unwrap());
    // MinGW's RichEdit header is packed to four-byte alignment (callback at
    // 12); naturally aligned SDK builds place it at 16.
    let packed_callback = u64::from_le_bytes(es[12..20].try_into().unwrap());
    let callback = if packed_callback > 0x1_0000 {
        packed_callback
    } else {
        let mut aligned = [0u8; 8];
        if s.host.read(ptr as usize + 16, &mut aligned).is_err() {
            return Ok(0);
        }
        u64::from_le_bytes(aligned)
    };
    if callback == 0 {
        return Ok(0);
    }
    let Ok(heap) = s.heaps.process_heap() else {
        return Ok(0);
    };
    let Ok(buf) = s.heaps.alloc(heap, 4096, false) else {
        return Ok(0);
    };
    let Ok(countp) = s.heaps.alloc(heap, 4, true) else {
        return Ok(0);
    };
    let mut bytes = Vec::new();
    let mut stream_error = 0u32;
    while bytes.len() < MAX_STREAM {
        let _ = s.host.write(countp, &0i32.to_le_bytes());
        match call_guest(callback, &[cookie, buf as u64, 4096, countp as u64]) {
            Err(code) => return Err(GuestExit(code)),
            Ok(error) if error != 0 => {
                stream_error = error as u32;
                break;
            }
            _ => {}
        }
        let mut n = [0u8; 4];
        if s.host.read(countp, &mut n).is_err() {
            break;
        }
        let n = i32::from_le_bytes(n);
        if !(0..=4096).contains(&n) {
            stream_error = 13;
            break;
        }
        let n = n as usize;
        if n == 0 {
            break;
        }
        let mut chunk = vec![0; n];
        if s.host.read(buf, &mut chunk).is_err() {
            stream_error = 998;
            break;
        }
        bytes.extend(chunk);
    }
    if bytes.len() == MAX_STREAM {
        stream_error = 8;
    }
    let imported = matches!(format & 0xf, SF_RTF | SF_RTFNOOBJS).then(|| rtf_import::parse(&bytes));
    let mut out = if let Some(doc) = &imported {
        doc.text.clone()
    } else if format & SF_UNICODE != 0 {
        decode_utf16(&bytes)
    } else {
        decode_text(&bytes)
    };
    if controls::info(s, hwnd).is_some_and(|i| i.unicode) {
        out = out.replace("\r\n", "\n");
    }
    super::window::set_window_text(s, hwnd, out.clone());
    controls::set_edit_selection(s, hwnd, out.chars().count());
    // Retain the exact RTF of a freshly loaded document so an unmodified
    // save streams it back verbatim; the plain-text model above would
    // otherwise discard its formatting. Any other format replaces plain
    // text, so there is nothing to retain.
    controls::with(s, hwnd, |c| {
        c.retained_rtf = if matches!(format & 0xf, SF_RTF | SF_RTFNOOBJS) && stream_error == 0 {
            Some(bytes.clone())
        } else {
            None
        };
        let default_face = c
            .default_fmt
            .face
            .and_then(|i| c.fonts.get(i as usize).cloned());
        c.char_fmt.clear();
        c.para_fmt.clear();
        c.fonts.clear();
        if let Some(doc) = imported {
            c.char_fmt = doc.formats;
            c.para_fmt = doc.paragraphs;
            c.fonts = doc.fonts;
        }
        c.default_fmt.face = default_face.map(|name| {
            c.fonts.iter().position(|f| *f == name).unwrap_or_else(|| {
                c.fonts.push(name);
                c.fonts.len() - 1
            }) as u16
        });
        c.pending_fmt = None;
    });
    let count = out.chars().count() as u64;
    let _ = s.host.write(ptr as usize + 8, &stream_error.to_le_bytes());
    Ok(count)
}

fn stream_out<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    format: u64,
    ptr: u64,
) -> Result<u64, GuestExit> {
    if ptr == 0 {
        return Ok(0);
    }
    let mut es = [0u8; 20];
    if s.host.read(ptr as usize, &mut es).is_err() {
        return Ok(0);
    }
    let cookie = u64::from_le_bytes(es[0..8].try_into().unwrap());
    let packed_callback = u64::from_le_bytes(es[12..20].try_into().unwrap());
    let callback = if packed_callback > 0x1_0000 {
        packed_callback
    } else {
        let mut aligned = [0u8; 8];
        if s.host.read(ptr as usize + 16, &mut aligned).is_err() {
            return Ok(0);
        }
        u64::from_le_bytes(aligned)
    };
    if callback == 0 {
        return Ok(0);
    }
    let text = super::window::window_text(s, hwnd).unwrap_or_default();
    let (retained, fmt, fonts, paras) = controls::with(s, hwnd, |c| {
        (
            c.retained_rtf.clone(),
            c.char_fmt.clone(),
            c.fonts.clone(),
            c.para_fmt.clone(),
        )
    });
    let bytes = if matches!(format & 0xf, SF_RTF | SF_RTFNOOBJS) {
        match retained {
            // An unedited loaded document streams back exactly as it came
            // in, keeping formatting the plain-text model cannot represent.
            Some(rtf) => rtf,
            None if !paras.is_empty() || fmt.iter().any(|f| *f != CharFmt::default()) => {
                make_rtf_runs(&text, &fmt, &fonts, &paras).into_bytes()
            }
            None => make_rtf(&text).into_bytes(),
        }
    } else if format & SF_UNICODE != 0 {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    } else {
        text.chars()
            .map(|c| if c as u32 <= 0xff { c as u8 } else { b'?' })
            .collect()
    };
    let Ok(heap) = s.heaps.process_heap() else {
        return Ok(0);
    };
    let Ok(buf) = s.heaps.alloc(heap, 4096, false) else {
        return Ok(0);
    };
    let Ok(countp) = s.heaps.alloc(heap, 4, true) else {
        return Ok(0);
    };
    let mut stream_error = 0u32;
    'stream: for chunk in bytes.chunks(4096) {
        let mut sent = 0;
        while sent < chunk.len() {
            let remain = &chunk[sent..];
            if s.host.write(buf, remain).is_err() {
                stream_error = 998;
                break 'stream;
            }
            let _ = s.host.write(countp, &0i32.to_le_bytes());
            let result = call_guest(
                callback,
                &[cookie, buf as u64, remain.len() as u64, countp as u64],
            )
            .map_err(GuestExit)?;
            if result != 0 {
                stream_error = result as u32;
                break 'stream;
            }
            let mut written = [0u8; 4];
            if s.host.read(countp, &mut written).is_err() {
                stream_error = 998;
                break 'stream;
            }
            let written = i32::from_le_bytes(written);
            if written <= 0 || written as usize > remain.len() {
                stream_error = 13;
                break 'stream;
            }
            sent += written as usize;
        }
    }
    let _ = s.host.write(ptr as usize + 8, &stream_error.to_le_bytes());
    Ok(if format & SF_UNICODE != 0 {
        (bytes.len() / 2) as u64
    } else {
        bytes.len() as u64
    })
}

fn decode_text(bytes: &[u8]) -> String {
    bytes
        .iter()
        .copied()
        .take_while(|b| *b != 0)
        .map(char::from)
        .collect::<String>()
        .trim_end_matches('\0')
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

fn decode_utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .take_while(|u| *u != 0)
        .collect();
    String::from_utf16_lossy(&units)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

#[path = "rtf_import.rs"]
mod rtf_import;

#[cfg(test)]
fn rtf_plain(bytes: &[u8]) -> String {
    rtf_import::parse(bytes).text
}

fn make_rtf(text: &str) -> String {
    let mut out = String::from("{\\rtf1\\ansi ");
    for c in text.chars() {
        push_escaped(&mut out, c);
    }
    out.push('}');
    out
}

/// Escapes one character into an RTF body.
fn push_escaped(out: &mut String, c: char) {
    match c {
        '{' | '}' | '\\' => {
            out.push('\\');
            out.push(c)
        }
        '\n' => out.push_str("\\par "),
        '\t' => out.push_str("\\tab "),
        c if c.is_ascii() => out.push(c),
        c => {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{}?", *unit as i16));
            }
        }
    }
}

/// Serializes text with per-character formatting runs into RTF, emitting a
/// font and color table and toggling bold/italic/underline/strikeout, size
/// (`\fsN`), color (`\cfN`) and face (`\fN`) only where a run changes.
fn make_rtf_runs(text: &str, fmt: &[CharFmt], fonts: &[String], paras: &[ParaFmt]) -> String {
    let mut colors: Vec<u32> = Vec::new();
    for f in fmt {
        if let Some(c) = f.color {
            if !colors.contains(&c) {
                colors.push(c);
            }
        }
    }
    let mut out = String::from("{\\rtf1\\ansi");
    if !fonts.is_empty() {
        out.push_str("{\\fonttbl");
        for (i, name) in fonts.iter().enumerate() {
            out.push_str(&format!("{{\\f{i}\\fnil "));
            for c in name.chars().filter(|c| *c != ';') {
                push_escaped(&mut out, c);
            }
            out.push_str(";}");
        }
        out.push('}');
    }
    if !colors.is_empty() {
        out.push_str("{\\colortbl ;");
        for c in &colors {
            out.push_str(&format!(
                "\\red{}\\green{}\\blue{};",
                c & 0xFF,
                (c >> 8) & 0xFF,
                (c >> 16) & 0xFF
            ));
        }
        out.push('}');
    }
    out.push_str("\\uc1 ");
    let mut cur = CharFmt::default();
    let mut paragraph = 0;
    let mut paragraph_start = true;
    for (i, c) in text.chars().enumerate() {
        if paragraph_start {
            if let Some(p) = paras.get(paragraph) {
                push_paragraph(&mut out, p);
            }
            paragraph_start = false;
        }
        if c == '\n' {
            paragraph += 1;
            paragraph_start = true;
        }
        let f = fmt.get(i).copied().unwrap_or_default();
        if f != cur {
            let mut cw = String::new();
            if f.face != cur.face {
                cw.push_str(&format!("\\f{}", f.face.unwrap_or(0)));
            }
            if f.bold != cur.bold {
                cw.push_str(if f.bold { "\\b" } else { "\\b0" });
            }
            if f.italic != cur.italic {
                cw.push_str(if f.italic { "\\i" } else { "\\i0" });
            }
            if f.underline != cur.underline {
                cw.push_str(if f.underline { "\\ul" } else { "\\ulnone" });
            }
            if f.strikeout != cur.strikeout {
                cw.push_str(if f.strikeout { "\\strike" } else { "\\strike0" });
            }
            if f.half_points != cur.half_points {
                cw.push_str(&format!("\\fs{}", f.half_points.unwrap_or(24)));
            }
            if f.color != cur.color {
                let idx = match f.color {
                    Some(c) => colors.iter().position(|x| *x == c).map_or(0, |p| p + 1),
                    None => 0,
                };
                cw.push_str(&format!("\\cf{idx}"));
            }
            if !cw.is_empty() {
                out.push_str(&cw);
                out.push(' ');
            }
            cur = f;
        }
        push_escaped(&mut out, c);
    }
    if paragraph_start {
        if let Some(p) = paras.get(paragraph) {
            push_paragraph(&mut out, p);
        }
    }
    out.push('}');
    out
}

fn push_paragraph(out: &mut String, p: &ParaFmt) {
    let align = match p.alignment {
        2 => "qr",
        3 => "qc",
        _ => "ql",
    };
    out.push_str(&format!(
        "\\pard\\{align}\\li{}\\ri{}\\fi{}",
        i64::from(p.start) + i64::from(p.offset),
        p.right,
        -i64::from(p.offset)
    ));
    for tab in &p.tabs {
        out.push_str(&format!("\\tx{tab}"));
    }
    out.push(' ');
}

#[cfg(test)]
mod tests {
    use super::{make_rtf, rtf_plain};

    #[test]
    fn rtf_streaming_preserves_plain_text_and_escapes_control_characters() {
        let original = "hello {world}\\\nnext\tline";
        let rtf = make_rtf(original);
        assert_eq!(rtf_plain(rtf.as_bytes()), original);
    }
}
