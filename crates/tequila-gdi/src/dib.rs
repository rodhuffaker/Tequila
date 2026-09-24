//! Device-independent bitmaps: the `BITMAPINFOHEADER`-and-bits form a
//! bitmap resource or `.bmp` file (past its file header) is stored in.

use crate::Bitmap;

/// The largest side accepted, so a hostile header cannot ask for gigabytes.
const MAX_SIDE: u32 = 16_384;

impl Bitmap {
    /// Decodes a packed DIB: a `BITMAPINFOHEADER` (40 bytes; the older
    /// 12-byte core header is not understood), a color table for 1, 4 and 8
    /// bits per pixel, then the rows, each padded to 4 bytes, bottom row
    /// first unless the height is negative. 1, 4, 8, 24 and 32 bits per
    /// pixel, uncompressed (`BI_RGB`) only; anything else is `None`. Every
    /// pixel comes out opaque.
    pub fn from_dib(data: &[u8]) -> Option<Bitmap> {
        let u32_at = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?));
        let header = u32_at(0)? as usize;
        if header < 40 {
            return None;
        }
        let width = u32_at(4)? as i32;
        let raw_height = u32_at(8)? as i32;
        let bits = u16::from_le_bytes(data.get(14..16)?.try_into().ok()?) as u32;
        let compression = u32_at(16)?;
        let used = u32_at(32)? as usize;
        if compression != 0 || width <= 0 || raw_height == 0 || !matches!(bits, 1 | 4 | 8 | 24 | 32) {
            return None;
        }
        let (width, height) = (width as u32, raw_height.unsigned_abs());
        if width > MAX_SIDE || height > MAX_SIDE {
            return None;
        }
        let colors = if bits <= 8 {
            if used == 0 { 1usize << bits } else { used.min(1usize << bits) }
        } else {
            0
        };
        let table_at = header;
        let mut palette = Vec::with_capacity(colors);
        for i in 0..colors {
            let entry = data.get(table_at + i * 4..table_at + i * 4 + 4)?;
            palette.push(0xFF00_0000 | u32::from_le_bytes([entry[0], entry[1], entry[2], 0]));
        }
        let bits_at = table_at + colors * 4;
        let stride = ((width as usize * bits as usize).div_ceil(32)) * 4;
        let mut pixels = vec![0u32; width as usize * height as usize];
        for row in 0..height as usize {
            let source_row = if raw_height > 0 { height as usize - 1 - row } else { row };
            let line = data.get(bits_at + source_row * stride..bits_at + (source_row + 1) * stride)?;
            for x in 0..width as usize {
                let pixel = match bits {
                    1 => palette.get(usize::from(line[x / 8] >> (7 - x % 8) & 1))?,
                    4 => palette.get(usize::from(if x % 2 == 0 { line[x / 2] >> 4 } else { line[x / 2] & 15 }))?,
                    8 => palette.get(usize::from(line[x]))?,
                    24 => &(0xFF00_0000 | u32::from_le_bytes([line[x * 3], line[x * 3 + 1], line[x * 3 + 2], 0])),
                    _ => &(0xFF00_0000 | u32::from_le_bytes([line[x * 4], line[x * 4 + 1], line[x * 4 + 2], 0])),
                };
                pixels[row * width as usize + x] = *pixel;
            }
        }
        Some(Bitmap::from_pixels(width, height, pixels))
    }
}
