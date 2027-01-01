//! Reading guest strings safely. Guest code hands Tequila arbitrary
//! pointers; every read here reports an unreadable one as an error and
//! never faults.

use tequila_host::HostMemory;

const PAGE: usize = 0x1000;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum StringError {
    /// Part of the string is not readable memory.
    Unreadable,
    /// No terminator within the allowed length.
    TooLong,
}

/// Reads bytes up to a NUL terminator, at most `max` of them. Reads stop at
/// page boundaries, so a string that ends just before an unmapped page is
/// read without touching the page after it.
fn read_until_nul<H: HostMemory>(
    host: &H,
    ptr: usize,
    unit: usize,
    max_units: usize,
) -> Result<Vec<u8>, StringError> {
    let mut bytes: Vec<u8> = Vec::new();
    let limit = max_units * unit;
    let mut at = ptr;
    while bytes.len() <= limit {
        let room = PAGE - (at % PAGE);
        // Whole units only, and never more than needed to prove TooLong.
        let want = (room - room % unit).min(limit + unit - bytes.len());
        if want == 0 {
            return Err(StringError::Unreadable); // a unit straddles the page end
        }
        let mut chunk = vec![0u8; want];
        host.read(at, &mut chunk)
            .map_err(|_| StringError::Unreadable)?;
        for unit_bytes in chunk.chunks_exact(unit) {
            if unit_bytes.iter().all(|&b| b == 0) {
                return Ok(bytes);
            }
            bytes.extend_from_slice(unit_bytes);
            if bytes.len() > limit {
                return Err(StringError::TooLong);
            }
        }
        at += want;
    }
    Err(StringError::TooLong)
}

/// The raw bytes of a NUL-terminated `char *` string, undecoded. Most
/// callers want [`read_ansi`]'s own Latin-1 decode; a caller that
/// already knows the real active code page (e.g. `MultiByteToWideChar`
/// given an explicit `CP_UTF8`) decodes these bytes itself instead.
pub(super) fn read_ansi_bytes<H: HostMemory>(
    host: &H,
    ptr: usize,
    max_chars: usize,
) -> Result<Vec<u8>, StringError> {
    read_until_nul(host, ptr, 1, max_chars)
}

/// An ANSI (`char *`) string. Windows decodes it with the active code
/// page; this treats each byte as the Unicode scalar of the same value
/// (Latin-1), which agrees with Windows-1252 for ASCII and most Western
/// text. (INFERRED; see docs/BEHAVIOR_LEDGER.md.)
pub(super) fn read_ansi<H: HostMemory>(
    host: &H,
    ptr: usize,
    max_chars: usize,
) -> Result<String, StringError> {
    let bytes = read_ansi_bytes(host, ptr, max_chars)?;
    Ok(bytes.into_iter().map(char::from).collect())
}

/// A UTF-16 (`WCHAR *`) string. Unpaired surrogates become U+FFFD.
pub(super) fn read_wide<H: HostMemory>(
    host: &H,
    ptr: usize,
    max_chars: usize,
) -> Result<String, StringError> {
    let bytes = read_until_nul(host, ptr, 2, max_chars)?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok(String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests {
    use tequila_host::Protection;
    use tequila_host_linux::LinuxHostMemory;

    use super::*;

    /// Two pages, the first readable and the second not.
    fn edge(host: &LinuxHostMemory) -> usize {
        let base = host.reserve(2 * PAGE, None).unwrap();
        host.protect(base, PAGE, Protection::READ_WRITE).unwrap();
        base
    }

    #[test]
    fn reads_strings_that_end_exactly_at_an_unmapped_page() {
        let host = LinuxHostMemory::new();
        let base = edge(&host);
        // "hi\0" with the terminator in the last three bytes of the page.
        host.write(base + PAGE - 3, b"hi\0").unwrap();
        assert_eq!(read_ansi(&host, base + PAGE - 3, 260).unwrap(), "hi");
        // Wide, terminator in the last two bytes.
        host.write(base + PAGE - 6, &[b'o', 0, b'k', 0, 0, 0])
            .unwrap();
        assert_eq!(read_wide(&host, base + PAGE - 6, 260).unwrap(), "ok");
    }

    #[test]
    fn unterminated_or_unreadable_strings_are_errors_not_faults() {
        let host = LinuxHostMemory::new();
        let base = edge(&host);
        host.write(base + PAGE - 4, b"abcd").unwrap();
        // Runs into the unmapped page before finding a terminator.
        assert_eq!(
            read_ansi(&host, base + PAGE - 4, 260),
            Err(StringError::Unreadable)
        );
        assert_eq!(read_ansi(&host, 0, 260), Err(StringError::Unreadable));
        assert_eq!(read_wide(&host, 8, 260), Err(StringError::Unreadable));
        // A wide unit straddling the page end.
        assert_eq!(
            read_wide(&host, base + PAGE - 1, 260),
            Err(StringError::Unreadable)
        );
    }

    #[test]
    fn length_limit_is_exact() {
        let host = LinuxHostMemory::new();
        let base = edge(&host);
        host.write(base, &[b'x'; 300]).unwrap(); // NUL follows: the page is zero-filled
        assert_eq!(read_ansi(&host, base, 300).unwrap().len(), 300);
        assert_eq!(read_ansi(&host, base, 299), Err(StringError::TooLong));
        host.write(base + 260, &[0]).unwrap();
        assert_eq!(read_ansi(&host, base, 260).unwrap().len(), 260);
        assert_eq!(read_ansi(&host, base, 259), Err(StringError::TooLong));
        // Wide strings count characters, not bytes.
        let wide: Vec<u8> = std::iter::repeat_n([b'w', 0], 100).flatten().collect();
        host.write(base + 1000, &wide).unwrap();
        assert_eq!(read_wide(&host, base + 1000, 100).unwrap().len(), 100);
        assert_eq!(read_wide(&host, base + 1000, 99), Err(StringError::TooLong));
    }

    #[test]
    fn ansi_is_latin1_and_wide_is_utf16() {
        let host = LinuxHostMemory::new();
        let base = edge(&host);
        host.write(base, &[0x63, 0x61, 0x66, 0xE9, 0]).unwrap();
        assert_eq!(read_ansi(&host, base, 10).unwrap(), "caf\u{e9}");
        let wide: Vec<u8> = "h\u{e9}llo\u{1F600}"
            .encode_utf16()
            .chain([0])
            .flat_map(|u| u.to_le_bytes())
            .collect();
        host.write(base + 100, &wide).unwrap();
        assert_eq!(
            read_wide(&host, base + 100, 10).unwrap(),
            "h\u{e9}llo\u{1F600}"
        );
        assert_eq!(
            read_ansi(&host, base + 200, 10).unwrap(),
            "",
            "empty string"
        );
    }
}
