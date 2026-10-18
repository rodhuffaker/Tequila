//! Scoped RTF import. Unknown properties are ignored; known non-body and
//! ignorable destinations are skipped with their entire nested contents.
//! ANSI bytes default to CP1252; explicit CP1252 and Latin-1 are supported.
//! Other code pages retain the legacy byte mapping; objects,
//! styles, lists, tables and extended paragraph/character properties are not modeled.
use super::{CharFmt, ParaFmt};
use std::collections::HashMap;

pub(super) struct Document {
    pub text: String,
    pub formats: Vec<CharFmt>,
    pub paragraphs: Vec<ParaFmt>,
    pub fonts: Vec<String>,
}
#[derive(Clone, Default)]
struct State {
    fmt: CharFmt,
    para: ParaFmt,
    uc: usize,
    code_page: i32,
    skip: bool,
    table: u8,
    font: i32,
    name: String,
}

pub(super) fn parse(bytes: &[u8]) -> Document {
    let mut doc = Document {
        text: String::new(),
        formats: vec![],
        paragraphs: vec![ParaFmt::default()],
        fonts: vec![],
    };
    let mut state = State {
        uc: 1,
        code_page: 1252,
        ..State::default()
    };
    let mut stack = Vec::new();
    let mut fonts = HashMap::new();
    let mut default_font = None;
    let mut colors = Vec::new();
    let mut rgb = [0u32; 3];
    let mut has_color = false;
    let mut fallback = 0;
    let mut units: Vec<(u16, CharFmt)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        i += 1;
        match b {
            b'{' => {
                stack.push(state.clone());
                continue;
            }
            b'}' => {
                if let Some(saved) = stack.pop() {
                    state = saved;
                }
                continue;
            }
            b'\r' | b'\n' => continue,
            _ => {}
        }
        let mut literal = None;
        let mut unicode_literal = false;
        if b != b'\\' {
            literal = Some(decode_byte(b, state.code_page));
        } else if i < bytes.len() {
            let c = bytes[i];
            i += 1;
            match c {
                b'\\' | b'{' | b'}' => literal = Some(c as u16),
                b'\'' => {
                    if i + 2 <= bytes.len() {
                        literal = std::str::from_utf8(&bytes[i..i + 2])
                            .ok()
                            .and_then(|s| u8::from_str_radix(s, 16).ok())
                            .map(|b| decode_byte(b, state.code_page));
                        i += 2;
                    }
                }
                b'*' => state.skip = true,
                b'~' => literal = Some(160),
                b'_' => literal = Some(0x2011),
                c if c.is_ascii_alphabetic() => {
                    let start = i - 1;
                    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let word = &bytes[start..i];
                    let negative = bytes.get(i) == Some(&b'-');
                    if negative {
                        i += 1;
                    }
                    let start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    let number = std::str::from_utf8(&bytes[start..i])
                        .ok()
                        .and_then(|s| s.parse::<i32>().ok());
                    let n = number
                        .unwrap_or(1)
                        .saturating_mul(if negative { -1 } else { 1 });
                    if bytes.get(i) == Some(&b' ') {
                        i += 1;
                    }
                    if word == b"bin" {
                        i = i.saturating_add(n.max(0) as usize).min(bytes.len());
                        continue;
                    }
                    if state.skip {
                        continue;
                    }
                    match word {
                        b"ansi" => state.code_page = 1252,
                        b"ansicpg" => state.code_page = n,
                        b"deff" => default_font = Some(n),
                        b"fonttbl" => state.table = 1,
                        b"colortbl" => state.table = 2,
                        b"stylesheet" | b"info" | b"pict" | b"object" | b"header" | b"footer"
                        | b"headerl" | b"headerr" | b"footerl" | b"footerr" | b"fldinst"
                        | b"listtable" | b"listoverridetable" => state.skip = true,
                        b"f" if state.table == 1 => {
                            state.font = n;
                            state.name.clear();
                        }
                        b"red" | b"green" | b"blue" if state.table == 2 => {
                            let at = if word == b"red" {
                                0
                            } else if word == b"green" {
                                1
                            } else {
                                2
                            };
                            rgb[at] = n.clamp(0, 255) as u32;
                            has_color = true;
                        }
                        b"uc" => state.uc = n.clamp(0, 32767) as usize,
                        b"u" => {
                            literal = Some(n as u16);
                            unicode_literal = true;
                            fallback = 0;
                        }
                        _ if state.table != 0 => {}
                        b"b" => state.fmt.bold = n != 0,
                        b"i" => state.fmt.italic = n != 0,
                        b"ul" => state.fmt.underline = n != 0,
                        b"ulnone" => state.fmt.underline = false,
                        b"strike" => state.fmt.strikeout = n != 0,
                        b"fs" => state.fmt.half_points = Some(n.max(0) as u32),
                        b"f" => state.fmt.face = fonts.get(&n).copied(),
                        b"cf" => state.fmt.color = colors.get(n.max(0) as usize).copied().flatten(),
                        b"plain" => {
                            state.fmt = CharFmt {
                                face: default_font.and_then(|n| fonts.get(&n).copied()),
                                ..CharFmt::default()
                            }
                        }
                        b"pard" => state.para = ParaFmt::default(),
                        b"ql" => state.para.alignment = 1,
                        b"qr" => state.para.alignment = 2,
                        b"qc" => state.para.alignment = 3,
                        b"li" => state.para.start = n.saturating_sub(state.para.offset),
                        b"ri" => state.para.right = n,
                        b"fi" => {
                            let left = state.para.start.saturating_add(state.para.offset);
                            state.para.offset = n.saturating_neg();
                            state.para.start = left.saturating_add(n);
                        }
                        b"tx" if n >= 0 && state.para.tabs.len() < 32 => state.para.tabs.push(n),
                        b"par" | b"line" => literal = Some(10),
                        b"tab" => literal = Some(9),
                        _ => {}
                    }
                    if state.table == 0 && !state.skip {
                        *doc.paragraphs.last_mut().unwrap() = state.para.clone();
                    }
                    if word == b"u" && !state.skip && state.table == 0 {
                        let mut fmt = state.fmt;
                        if fmt.face.is_none() {
                            fmt.face = default_font.and_then(|n| fonts.get(&n).copied());
                        }
                        units.push((n as u16, fmt));
                        fallback = state.uc;
                        continue;
                    }
                }
                _ => {}
            }
        }
        if state.skip {
            continue;
        }
        if let Some(unit) = literal {
            if fallback > 0 {
                fallback -= 1;
                continue;
            }
            if state.table == 1 {
                if unit == 59 {
                    let name = state.name.trim().to_string();
                    if !name.is_empty() && doc.fonts.len() < u16::MAX as usize {
                        let index = doc.fonts.len() as u16;
                        doc.fonts.push(name);
                        fonts.insert(state.font, index);
                    }
                    state.name.clear();
                } else {
                    state
                        .name
                        .push(char::from_u32(unit as u32).unwrap_or('\u{fffd}'));
                }
                if unicode_literal {
                    fallback = state.uc;
                }
            } else if state.table == 2 {
                if unit == 59 {
                    colors.push(has_color.then_some(rgb[0] | rgb[1] << 8 | rgb[2] << 16));
                    rgb = [0; 3];
                    has_color = false;
                }
            } else {
                *doc.paragraphs.last_mut().unwrap() = state.para.clone();
                let mut fmt = state.fmt;
                if fmt.face.is_none() {
                    fmt.face = default_font.and_then(|n| fonts.get(&n).copied());
                }
                units.push((unit, fmt));
                if unit == 10 {
                    doc.paragraphs.push(state.para.clone());
                }
            }
        }
    }
    let mut at = 0;
    while at < units.len() {
        let (u, fmt) = units[at];
        at += 1;
        let scalar = if (0xd800..=0xdbff).contains(&u)
            && at < units.len()
            && (0xdc00..=0xdfff).contains(&units[at].0)
        {
            let low = units[at].0;
            at += 1;
            0x10000 + ((u as u32 - 0xd800) << 10) + low as u32 - 0xdc00
        } else {
            u as u32
        };
        doc.text.push(char::from_u32(scalar).unwrap_or('\u{fffd}'));
        doc.formats.push(fmt);
    }
    doc
}

// Undefined CP1252 positions preserve their C1 values, as the runtime's
// existing byte mapping did. Decode raw and hex-escaped bytes identically.
fn decode_byte(byte: u8, code_page: i32) -> u16 {
    const CP1252: [u16; 32] = [
        0x20ac, 0x0081, 0x201a, 0x0192, 0x201e, 0x2026, 0x2020, 0x2021, 0x02c6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x008d, 0x017d, 0x008f, 0x0090, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022,
        0x2013, 0x2014, 0x02dc, 0x2122, 0x0161, 0x203a, 0x0153, 0x009d, 0x017e, 0x0178,
    ];
    if code_page == 1252 && (0x80..=0x9f).contains(&byte) {
        CP1252[(byte - 0x80) as usize]
    } else {
        byte as u16
    }
}

#[cfg(test)]
mod tests {
    use super::super::{make_rtf, make_rtf_runs};
    use super::*;

    #[test]
    fn ansi_decoding_scopes_code_pages_and_skips_unicode_fallback_bytes() {
        let doc = parse(
            b"{\\rtf1\\ansi\\ansicpg1252 \x93raw\x94 \\'80{\\ansicpg28591 \\'80}\\u945\\'e1\\'97}",
        );
        assert_eq!(doc.text, "“raw” €\u{80}α—");
        assert_eq!(parse(br"{\rtf1\ansi \'91x\'92}").text, "‘x’");
        let font = parse(br"{\rtf1\ansi{\fonttbl{\f0 Caf\'e9 \'96 Serif;}}\f0 X}");
        assert_eq!(font.fonts, ["Café – Serif"]);
        let serialized = make_rtf_runs(&doc.text, &doc.formats, &doc.fonts, &doc.paragraphs);
        assert_eq!(parse(serialized.as_bytes()).text, doc.text);
    }

    #[test]
    fn scoped_format_tables_paragraphs_and_edited_serialization() {
        let mut doc = parse(br"{\rtf1{\fonttbl{\f7\fnil Arial;}{\f22\fnil Courier New;}}{\colortbl;\red12\green34\blue56;}\qc\li720\fi-120\tx900\f7\fs28\cf1 A{\b B{\i C}D}E\par\pard\qr\f22 Z}");
        assert_eq!(doc.text, "ABCDE\nZ");
        assert_eq!(doc.fonts, ["Arial", "Courier New"]);
        assert!(!doc.formats[0].bold);
        assert!(doc.formats[1].bold);
        assert!(doc.formats[2].italic);
        assert!(!doc.formats[3].italic);
        assert!(!doc.formats[4].bold);
        assert_eq!(doc.formats[0].color, Some(0x38220c));
        assert_eq!(doc.formats[0].half_points, Some(28));
        assert_eq!(doc.formats[6].face, Some(1));
        assert_eq!(doc.paragraphs[0].start, 600);
        assert_eq!(doc.paragraphs[0].offset, 120);
        assert_eq!(doc.paragraphs[0].tabs, [900]);
        assert_eq!(doc.paragraphs[1].alignment, 2);
        doc.text.push('!');
        doc.formats.push(*doc.formats.last().unwrap());
        let serialized = make_rtf_runs(&doc.text, &doc.formats, &doc.fonts, &doc.paragraphs);
        let again = parse(serialized.as_bytes());
        assert_eq!(again.text, doc.text);
        assert_eq!(again.formats, doc.formats);
        assert_eq!(again.paragraphs, doc.paragraphs);
    }

    #[test]
    fn unicode_fallbacks_nested_destinations_and_binary_are_scoped() {
        let doc = parse(br"{\rtf1 A{\*\unknown hidden{nested}still hidden}B{\pict xx{yy}zz}C\uc1\u233\'e9\u-10179?\u-8704?{\uc0\u945}D\bin4 {}\\E}");
        assert_eq!(doc.text, "ABCé😀αDE");
        assert_eq!(doc.formats.len(), doc.text.chars().count());
        let original = "é😀 {\\}";
        assert_eq!(parse(make_rtf(original).as_bytes()).text, original);
    }
}
