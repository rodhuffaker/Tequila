//! The small string functions Win32 programs use in place of the C
//! runtime's (TQ56): `lstrlen`, `lstrcpy`, `lstrcpyn`, `lstrcat`, `lstrcmp`
//! and `lstrcmpi` from `kernel32`, and `wsprintf` from `user32`.
//!
//! `wsprintf` is the one that matters: the way a program with no C runtime
//! formats text. It is a C-style variadic function, so the handler is
//! declared with its two fixed arguments and reads additional arguments
//! through checked guest memory only as the format string asks for. The format itself (`format`) is pure and
//! unit-tested.

use std::sync::Arc;

use tequila_host::Host;

use super::guest::{read_ansi, read_wide};
use super::state::ProcessState;
use super::win32::*;
use super::window::{fail, read_bytes};
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const STRING_LENGTH: &str = "STRING.LENGTH";
pub const STRING_COPY: &str = "STRING.COPY";
pub const STRING_COMPARE: &str = "STRING.COMPARE";
pub const STRING_FORMAT: &str = "STRING.FORMAT";

const KERNEL32: &[&str] = &["kernel32.dll", "kernelbase.dll"];
const USER32: &[&str] = &["user32.dll"];

/// Longest string read from or written to the guest.
const MAX_CHARS: usize = 32_767;
/// `wsprintf` writes at most this many characters (documented: 1024).
const WSPRINTF_LIMIT: usize = 1024;
/// How many variadic arguments `wsprintf` reads at most.
const WSPRINTF_ARGS: usize = 14;

type State<'h, H> = ProcessState<'h, H>;

/// What a `%s`-like conversion reads: an ANSI or a wide string at an address.
type StringAt<'a> = dyn FnMut(u64, bool) -> String + 'a;

/// Formats `fmt` as `wsprintf` does, taking each argument from `next` and
/// each string from `string_at` (which is told whether it is wide).
/// `wide_default` is which `%s` and `%c` mean: `false` for `wsprintfA`
/// (`%S` and `%C` mean the other kind), `true` for `wsprintfW`.
///
/// With `c_style` the C runtime's rules apply instead: `%s` and `%c` are
/// narrow unless `l` (or `w`) says wide, `h` says narrow, and `z`, `t` and
/// `j` are 64-bit sizes.
///
/// Supported: `%c %C %d %i %u %x %X %s %S %p %%`, the flags `-`, `+`, ` `,
/// `0` and `#`, a width and (for strings) precision that may be `*`, and the
/// sizes `h`, `l`, `ll` and `I64`. Anything else, including the floating
/// point conversions `wsprintf` does not have, is written as it is.
pub(super) fn format(
    fmt: &[char],
    wide_default: bool,
    c_style: bool,
    next: &mut dyn FnMut() -> u64,
    string_at: &mut StringAt<'_>,
) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < fmt.len() {
        let c = fmt[i];
        i += 1;
        if c != '%' {
            out.push(c);
            continue;
        }
        let start = i - 1;
        let (mut left, mut plus, mut space, mut zero, mut alt) =
            (false, false, false, false, false);
        while i < fmt.len() {
            match fmt[i] {
                '-' => left = true,
                '+' => plus = true,
                ' ' => space = true,
                '0' => zero = true,
                '#' => alt = true,
                _ => break,
            }
            i += 1;
        }
        let number = |i: &mut usize, next: &mut dyn FnMut() -> u64| -> Option<usize> {
            if fmt.get(*i) == Some(&'*') {
                *i += 1;
                let v = next() as i32;
                return Some(v.max(0) as usize);
            }
            let from = *i;
            let mut n = 0usize;
            while let Some(d) = fmt.get(*i).and_then(|c| c.to_digit(10)) {
                n = n.saturating_mul(10).saturating_add(d as usize);
                *i += 1;
            }
            (*i > from).then_some(n.min(MAX_CHARS))
        };
        let width = number(&mut i, next);
        let precision = if fmt.get(i) == Some(&'.') {
            i += 1;
            Some(number(&mut i, next).unwrap_or(0))
        } else {
            None
        };
        // The size: `h`, `l`, `ll`, `I64`; a plain integer is 32 bits.
        let (mut short, mut long, mut el) = (false, false, false);
        loop {
            match fmt.get(i) {
                Some('h') => short = true,
                Some('z' | 't' | 'j') if c_style => long = true,
                Some('w') if c_style => el = true,
                Some('l') if fmt.get(i + 1) == Some(&'l') => {
                    long = true;
                    i += 1;
                }
                Some('l') => el = true,
                Some('I') if fmt[i..].starts_with(&['I', '6', '4']) => {
                    long = true;
                    i += 2;
                }
                _ => break,
            }
            i += 1;
        }
        let Some(&kind) = fmt.get(i) else {
            out.extend(&fmt[start..]);
            break;
        };
        i += 1;
        let mut text = match kind {
            '%' => "%".to_string(),
            'c' | 'C' => {
                let wide = if c_style {
                    (kind == 'C') != el && !short
                } else {
                    (kind == 'c') == wide_default
                };
                let v = next();
                let code = if wide {
                    v as u16 as u32
                } else {
                    v as u8 as u32
                };
                char::from_u32(code).map_or_else(String::new, String::from)
            }
            's' | 'S' => {
                let wide = if c_style {
                    (kind == 'S') != el && !short
                } else {
                    (kind == 's') == wide_default
                };
                let address = next();
                let mut text = if address == 0 {
                    "(null)".to_string()
                } else {
                    string_at(address, wide)
                };
                if let Some(p) = precision {
                    text = text.chars().take(p).collect();
                }
                text
            }
            'd' | 'i' | 'u' | 'x' | 'X' | 'p' => {
                let raw = next();
                let signed = matches!(kind, 'd' | 'i');
                let value: i128 = match (kind, long, short) {
                    ('p', _, _) => i128::from(raw),
                    (_, true, _) => {
                        if signed {
                            i128::from(raw as i64)
                        } else {
                            i128::from(raw)
                        }
                    }
                    (_, _, true) => {
                        if signed {
                            i128::from(raw as i16)
                        } else {
                            i128::from(raw as u16)
                        }
                    }
                    _ => {
                        if signed {
                            i128::from(raw as i32)
                        } else {
                            i128::from(raw as u32)
                        }
                    }
                };
                let magnitude = value.unsigned_abs();
                let mut digits = match kind {
                    'x' => format!("{magnitude:x}"),
                    'X' | 'p' => format!("{magnitude:X}"),
                    _ => magnitude.to_string(),
                };
                if let Some(p) = precision {
                    while digits.len() < p {
                        digits.insert(0, '0');
                    }
                }
                let prefix = match kind {
                    'x' if alt && value != 0 => "0x",
                    'X' if alt && value != 0 => "0X",
                    _ if value < 0 => "-",
                    'd' | 'i' if plus => "+",
                    'd' | 'i' if space => " ",
                    _ => "",
                };
                // Zero padding goes between the sign and the digits, and
                // only when there is no precision and no `-`.
                if let (true, false, false, Some(w)) = (zero, left, precision.is_some(), width) {
                    while prefix.len() + digits.len() < w {
                        digits.insert(0, '0');
                    }
                }
                format!("{prefix}{digits}")
            }
            _ => fmt[start..i].iter().collect(),
        };
        if let Some(w) = width {
            let len = text.chars().count();
            if len < w {
                let pad = " ".repeat(w - len);
                text = if left { text + &pad } else { pad + &text };
            }
        }
        out.push_str(&text);
    }
    out
}

/// The guest string at `ptr`, ANSI or wide.
fn text_at<H: Host>(state: &State<'_, H>, ptr: u64, wide: bool) -> Option<String> {
    if ptr == 0 {
        return None;
    }
    if wide {
        read_wide(state.host, ptr as usize, MAX_CHARS).ok()
    } else {
        read_ansi(state.host, ptr as usize, MAX_CHARS).ok()
    }
}

/// Writes `text`, terminated, at `ptr` in the encoding `wide` asks for.
fn store<H: Host>(state: &State<'_, H>, ptr: u64, text: &str, wide: bool) -> bool {
    let mut bytes = super::window::encode(text, wide);
    bytes.extend(if wide { &[0, 0][..] } else { &[0][..] });
    state.host.write(ptr as usize, &bytes).is_ok()
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let s = state.clone();
    registry.register(
        "STRING.NEXT.CHAR",
        Evidence::Documented,
        USER32,
        "CharNextW",
        1,
        move |call| {
            let ptr = call.u64(0) as usize;
            if ptr == 0 {
                return call.set_return_u64(0);
            }
            let mut first = [0u8; 2];
            if s.host.read(ptr, &mut first).is_err() {
                return call.set_return_u64(ptr as u64);
            }
            let unit = u16::from_le_bytes(first);
            let mut step = 2usize;
            if (0xd800..=0xdbff).contains(&unit) {
                let mut second = [0u8; 2];
                if s.host.read(ptr + 2, &mut second).is_ok()
                    && (0xdc00..=0xdfff).contains(&u16::from_le_bytes(second))
                {
                    step = 4;
                }
            }
            call.set_return_u64((ptr + if unit == 0 { 0 } else { step }) as u64);
        },
    );
    // int lstrlenA/W(LPCSTR): the length, 0 for NULL (or an unreadable
    // string, which Windows survives by catching the fault).
    for (function, wide) in [("lstrlenA", false), ("lstrlenW", true)] {
        let s = state.clone();
        registry.register(
            STRING_LENGTH,
            Evidence::Documented,
            KERNEL32,
            function,
            1,
            move |call| {
                let n = text_at(&s, call.u64(0), wide)
                    .map_or(0, |t| super::window::text_units(&t, wide));
                call.set_return_u64(n);
            },
        );
    }

    // LPSTR lstrcpyA/W(dst, src), lstrcpynA/W(dst, src, max): dst, or NULL
    // on failure. lstrcpyn copies at most max - 1 characters and always
    // terminates.
    for (function, wide, limited) in [
        ("lstrcpyA", false, false),
        ("lstrcpyW", true, false),
        ("lstrcpynA", false, true),
        ("lstrcpynW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            STRING_COPY,
            Evidence::Documented,
            KERNEL32,
            function,
            if limited { 3 } else { 2 },
            move |call| {
                let (dst, src) = (call.u64(0), call.u64(1));
                let Some(text) = text_at(&s, src, wide) else {
                    return call.set_return_u64(0);
                };
                let text: String = if limited {
                    let room = (call.u64(2) as i32).max(0) as usize;
                    if room == 0 {
                        return call.set_return_u64(dst);
                    }
                    text.chars().take(room - 1).collect()
                } else {
                    text
                };
                call.set_return_u64(if store(&s, dst, &text, wide) { dst } else { 0 });
            },
        );
    }

    // LPSTR lstrcatA/W(dst, src)
    for (function, wide) in [("lstrcatA", false), ("lstrcatW", true)] {
        let s = state.clone();
        registry.register(
            STRING_COPY,
            Evidence::Documented,
            KERNEL32,
            function,
            2,
            move |call| {
                let (dst, src) = (call.u64(0), call.u64(1));
                let (Some(head), Some(tail)) = (text_at(&s, dst, wide), text_at(&s, src, wide))
                else {
                    return call.set_return_u64(0);
                };
                let unit = if wide { 2 } else { 1 };
                let end = dst + (super::window::text_units(&head, wide) * unit as u64);
                call.set_return_u64(if store(&s, end, &tail, wide) { dst } else { 0 });
            },
        );
    }

    // int lstrcmpA/W(a, b), lstrcmpiA/W(a, b): negative, zero or positive.
    // Compared by character (Windows compares by the locale's word sort,
    // which for ordinary text gives the same order), the `i` forms ignoring
    // case.
    for (function, wide, fold) in [
        ("lstrcmpA", false, false),
        ("lstrcmpW", true, false),
        ("lstrcmpiA", false, true),
        ("lstrcmpiW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            STRING_COMPARE,
            Evidence::Inferred,
            KERNEL32,
            function,
            2,
            move |call| {
                let get = |ptr| text_at(&s, ptr, wide).unwrap_or_default();
                let (a, b) = (get(call.u64(0)), get(call.u64(1)));
                let ord = if fold {
                    a.to_lowercase().cmp(&b.to_lowercase())
                } else {
                    a.cmp(&b)
                };
                call.set_return_u64(ord as i32 as i64 as u64);
            },
        );
    }

    // int __cdecl wsprintfA/W(LPSTR buffer, LPCSTR format, ...): the
    // characters written, not counting the terminator; the output is cut at
    // 1024 characters.
    for (function, wide) in [("wsprintfA", false), ("wsprintfW", true)] {
        let s = state.clone();
        registry.register(
            STRING_FORMAT,
            Evidence::Documented,
            USER32,
            function,
            2,
            move |call| {
                let (buffer, fmt_ptr) = (call.u64(0), call.u64(1));
                let Some(fmt) = text_at(&s, fmt_ptr, wide) else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                let mut index = 2;
                let mut unreadable = false;
                let mut next = || {
                    let v = if index < 2 + WSPRINTF_ARGS {
                        call.variadic_u64(index, |address| {
                            let mut bytes = [0; 8];
                            s.host.read(address, &mut bytes).ok()?;
                            Some(u64::from_le_bytes(bytes))
                        })
                        .unwrap_or_else(|| {
                            unreadable = true;
                            0
                        })
                    } else {
                        0
                    };
                    index += 1;
                    v
                };
                let mut string_at =
                    |ptr: u64, wide_string: bool| text_at(&s, ptr, wide_string).unwrap_or_default();
                let chars: Vec<char> = fmt.chars().collect();
                let text: String = format(&chars, wide, false, &mut next, &mut string_at)
                    .chars()
                    .take(WSPRINTF_LIMIT)
                    .collect();
                if unreadable {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                if store(&s, buffer, &text, wide) {
                    call.set_return_u64(super::window::text_units(&text, wide));
                } else {
                    fail(&s, call, 0, ERROR_NOACCESS);
                }
            },
        );
    }
    let _ = read_bytes::<H>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Formats with the arguments given and the strings `(address, text)`.
    fn run(fmt: &str, wide: bool, args: &[u64], strings: &[(u64, &str)]) -> String {
        let chars: Vec<char> = fmt.chars().collect();
        let mut at = 0;
        let mut next = || {
            let v = args.get(at).copied().unwrap_or(0);
            at += 1;
            v
        };
        let mut string_at = |ptr: u64, _wide: bool| {
            strings
                .iter()
                .find(|(a, _)| *a == ptr)
                .map_or(String::new(), |(_, t)| (*t).to_string())
        };
        format(&chars, wide, false, &mut next, &mut string_at)
    }

    #[test]
    fn integers_are_formatted_with_flags_widths_and_signs() {
        assert_eq!(run("%d items", false, &[42], &[]), "42 items");
        assert_eq!(
            run("%d", false, &[-7i32 as u32 as u64], &[]),
            "-7",
            "32 bits, signed"
        );
        assert_eq!(run("%u", false, &[-1i32 as u32 as u64], &[]), "4294967295");
        assert_eq!(
            run("%5d|%-5d|%05d", false, &[42, 42, 42], &[]),
            "   42|42   |00042"
        );
        assert_eq!(
            run("%05d", false, &[-42i32 as u32 as u64], &[]),
            "-0042",
            "zeros go after the sign"
        );
        assert_eq!(run("%+d % d", false, &[5, 5], &[]), "+5  5");
        assert_eq!(
            run("%x %X %#x %08X", false, &[255, 255, 255, 0xBEEF], &[]),
            "ff FF 0xff 0000BEEF"
        );
        assert_eq!(run("%.3d", false, &[7], &[]), "007");
        assert_eq!(run("%hd", false, &[0x1_0005], &[]), "5", "a short");
        assert_eq!(
            run("%I64d %lld", false, &[u64::MAX, 5_000_000_000], &[]),
            "-1 5000000000"
        );
        assert_eq!(
            run("%ld %lu", false, &[9, 9], &[]),
            "9 9",
            "long is still 32 bits"
        );
        assert_eq!(
            run("%*d|%-*d|", false, &[4, 1, 4, 2], &[]),
            "   1|2   |",
            "a width from the arguments"
        );
    }

    #[test]
    fn strings_and_characters_follow_the_function_that_asks() {
        let strings = [(1, "abc"), (2, "wide")];
        assert_eq!(run("[%s]", false, &[1], &strings), "[abc]");
        assert_eq!(
            run("[%8s|%-8s]", false, &[1, 1], &strings),
            "[     abc|abc     ]"
        );
        assert_eq!(
            run("[%.2s]", false, &[1], &strings),
            "[ab]",
            "a precision cuts a string"
        );
        assert_eq!(run("[%s]", false, &[0], &strings), "[(null)]");
        assert_eq!(
            run("%c%c%c", false, &[b'a' as u64, b'b' as u64, 0x263A], &[]),
            "ab:",
            "a char is 8 bits in the A form"
        );
        assert_eq!(
            run("%c", true, &[0x263A], &[]),
            "\u{263A}",
            "and 16 in the W form"
        );
        assert_eq!(
            run("%C", true, &[b'z' as u64], &[]),
            "z",
            "%C is the other kind"
        );
    }

    #[test]
    fn what_it_does_not_understand_is_left_as_it_is() {
        assert_eq!(run("100%%", false, &[], &[]), "100%");
        assert_eq!(
            run("%f", false, &[1], &[]),
            "%f",
            "floating point is not there"
        );
        assert_eq!(
            run("50%", false, &[], &[]),
            "50%",
            "a lone percent at the end"
        );
        assert_eq!(run("plain text", false, &[], &[]), "plain text");
        assert_eq!(run("%p", false, &[0x7FF6_1000], &[]), "7FF61000");
    }
}
