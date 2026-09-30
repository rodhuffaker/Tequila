use crate::error::PeError;

/// Bounds-checked byte access. Every read validates the requested range
/// against the buffer length before touching it; there is no unchecked
/// indexing anywhere in the parser.
fn slice<'a>(
    data: &'a [u8],
    offset: usize,
    len: usize,
    context: &'static str,
) -> Result<&'a [u8], PeError> {
    let end = offset.checked_add(len).ok_or(PeError::Truncated {
        needed: usize::MAX,
        available: data.len(),
        context,
    })?;
    data.get(offset..end).ok_or(PeError::Truncated {
        needed: end,
        available: data.len(),
        context,
    })
}

pub fn read_u16(data: &[u8], offset: usize, context: &'static str) -> Result<u16, PeError> {
    let bytes = slice(data, offset, 2, context)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

pub fn read_u32(data: &[u8], offset: usize, context: &'static str) -> Result<u32, PeError> {
    let bytes = slice(data, offset, 4, context)?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

pub fn read_u64(data: &[u8], offset: usize, context: &'static str) -> Result<u64, PeError> {
    let bytes = slice(data, offset, 8, context)?;
    Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
}

pub fn read_bytes<'a>(
    data: &'a [u8],
    offset: usize,
    len: usize,
    context: &'static str,
) -> Result<&'a [u8], PeError> {
    slice(data, offset, len, context)
}

/// Reads a NUL-terminated byte string starting at `offset` and decodes it
/// as lossy UTF-8, as Windows import/export/resource names are ASCII in
/// practice but are not guaranteed to be.
pub fn read_cstr(data: &[u8], offset: usize, context: &'static str) -> Result<String, PeError> {
    if offset > data.len() {
        return Err(PeError::Truncated {
            needed: offset,
            available: data.len(),
            context,
        });
    }
    let rest = &data[offset..];
    let end = rest
        .iter()
        .position(|&b| b == 0)
        .ok_or(PeError::Truncated {
            needed: offset + rest.len() + 1,
            available: data.len(),
            context,
        })?;
    Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
}

/// Reads a fixed-length UTF-16LE string (used by the resource directory,
/// which stores a u16 character count rather than a NUL terminator).
pub fn read_utf16_fixed(
    data: &[u8],
    offset: usize,
    char_count: usize,
    context: &'static str,
) -> Result<String, PeError> {
    let bytes = slice(data, offset, char_count * 2, context)?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok(String::from_utf16_lossy(&units))
}
