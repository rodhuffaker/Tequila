//! Streaming for the RichEdit window class. The control models text as
//! plain characters; an RTF document loaded with `EM_STREAMIN` is retained
//! verbatim so an unmodified `EM_STREAMOUT` preserves its formatting, but any
//! edit drops it and output falls back to a minimal valid RTF document.
use tequila_host::Host;

use super::{
    controls,
    state::ProcessState,
    window::{call_guest, GuestExit},
};

const EM_STREAMIN: u32 = 0x0449;
const EM_STREAMOUT: u32 = 0x044A;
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
        EM_STREAMIN => stream_in(s, hwnd, wp, lp),
        EM_STREAMOUT => stream_out(s, hwnd, wp, lp),
        _ => controls::edit_proc(s, hwnd, msg, wp, lp),
    }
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
    let mut out = if matches!(format & 0xf, SF_RTF | SF_RTFNOOBJS) {
        rtf_plain(&bytes)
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
    let retained = controls::with(s, hwnd, |c| c.retained_rtf.clone());
    let bytes = if matches!(format & 0xf, SF_RTF | SF_RTFNOOBJS) {
        match retained {
            // An unedited loaded document streams back exactly as it came
            // in, keeping formatting the plain-text model cannot represent.
            Some(rtf) => rtf,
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

fn rtf_plain(bytes: &[u8]) -> String {
    let src = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut chars = src.chars().peekable();
    let mut depth = 0usize;
    let mut skip = false;
    while let Some(c) = chars.next() {
        match c {
            '{' => {
                depth += 1;
            }
            '}' => {
                depth = depth.saturating_sub(1);
            }
            '\\' => {
                let Some(n) = chars.next() else { break };
                if n == '\\' || n == '{' || n == '}' {
                    if !skip {
                        out.push(n);
                    }
                } else if n == '\'' {
                    let a = chars.next().and_then(|x| x.to_digit(16));
                    let b = chars.next().and_then(|x| x.to_digit(16));
                    if let (Some(a), Some(b)) = (a, b) {
                        if !skip {
                            out.push(char::from_u32(a * 16 + b).unwrap_or('?'));
                        }
                    }
                } else if n.is_ascii_alphabetic() {
                    let mut word = String::from(n);
                    while chars.peek().is_some_and(|x| x.is_ascii_alphabetic()) {
                        word.push(chars.next().unwrap());
                    }
                    let mut sign = 1i32;
                    if chars.peek() == Some(&'-') {
                        chars.next();
                        sign = -1;
                    }
                    let mut num = String::new();
                    while chars.peek().is_some_and(|x| x.is_ascii_digit()) {
                        num.push(chars.next().unwrap());
                    }
                    if chars.peek() == Some(&' ') {
                        chars.next();
                    }
                    let val = num.parse::<i32>().unwrap_or(0) * sign;
                    match word.as_str() {
                        "par" | "line" => {
                            if !skip {
                                out.push('\n');
                            }
                        }
                        "tab" => {
                            if !skip {
                                out.push('\t');
                            }
                        }
                        "u" => {
                            if !skip {
                                out.push(char::from_u32((val as u16) as u32).unwrap_or('?'));
                            }
                        }
                        "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "object"
                        | "header" | "footer" => skip = true,
                        _ => {}
                    }
                } else if n == '*' {
                    skip = true;
                }
            }
            _ if depth > 0 && !skip && !c.is_control() => out.push(c),
            _ => {}
        }
        if c == '}' {
            skip = false;
        }
    }
    out
}

fn make_rtf(text: &str) -> String {
    let mut out = String::from("{\\rtf1\\ansi ");
    for c in text.chars() {
        match c {
            '{' | '}' | '\\' => {
                out.push('\\');
                out.push(c)
            }
            '\n' => out.push_str("\\par "),
            '\t' => out.push_str("\\tab "),
            c if c.is_ascii() => out.push(c),
            c => out.push_str(&format!("\\u{}?", c as u32 as i16)),
        }
    }
    out.push('}');
    out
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
