//! Device-independent bitmaps: the `BITMAPINFOHEADER`-and-bits form a
//! bitmap resource, a `.bmp` file (past its file header), `SetDIBits` and
//! `CreateDIBSection` store bitmaps in.

use crate::Bitmap;

/// The largest side accepted, so a hostile header cannot ask for gigabytes.
const MAX_SIDE: u32 = 16_384;
/// Keep decoded pixel buffers at or below 128 MiB (four bytes per pixel).
const MAX_PIXELS: u64 = 32 * 1024 * 1024;

/// What a `BITMAPINFOHEADER` says of the bits that follow it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DibInfo {
    /// The header's own size (40, or more for the versions with masks).
    pub header_size: u32,
    pub width: u32,
    pub height: u32,
    /// Rows run top to bottom (a negative height in the header) instead of
    /// bottom to top.
    pub top_down: bool,
    pub bits: u32,
    /// 0 (`BI_RGB`) and 3 (`BI_BITFIELDS`, taken as the usual masks) only.
    pub compression: u32,
    /// The colors in the table that follows (0: all `1 << bits` for 8 or fewer).
    pub colors_used: u32,
}

impl DibInfo {
    /// Parses a header: 40 bytes or more (the older 12-byte core header is not
    /// understood), 1, 4, 8, 16, 24 or 32 bits per pixel, uncompressed.
    pub fn parse(data: &[u8]) -> Option<DibInfo> {
        let u32_at = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?));
        let header_size = u32_at(0)?;
        if header_size < 40 {
            return None;
        }
        let width = u32_at(4)? as i32;
        let raw_height = u32_at(8)? as i32;
        let bits = u32::from(u16::from_le_bytes(data.get(14..16)?.try_into().ok()?));
        let compression = u32_at(16)?;
        if !matches!(compression, 0 | 3)
            || width <= 0
            || raw_height == 0
            || !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32)
        {
            return None;
        }
        let (width, height) = (width as u32, raw_height.unsigned_abs());
        if width > MAX_SIDE
            || height > MAX_SIDE
            || u64::from(width) * u64::from(height) > MAX_PIXELS
        {
            return None;
        }
        Some(DibInfo {
            header_size,
            width,
            height,
            top_down: raw_height < 0,
            bits,
            compression,
            colors_used: u32_at(32)?,
        })
    }

    /// How many colors the table after the header has.
    pub fn palette_len(&self) -> usize {
        if self.bits > 8 {
            return usize::from(self.colors_used > 0) * self.colors_used as usize;
        }
        let all = 1usize << self.bits;
        if self.colors_used == 0 {
            all
        } else {
            (self.colors_used as usize).min(all)
        }
    }

    /// Where the color table starts, and where the bits start, from the
    /// start of the header. `BI_BITFIELDS` puts three masks between them.
    pub fn palette_offset(&self) -> usize {
        self.header_size as usize
            + if self.compression == 3 && self.header_size == 40 {
                12
            } else {
                0
            }
    }

    pub fn bits_offset(&self) -> usize {
        self.palette_offset() + self.palette_len() * 4
    }

    /// Bytes in one row, padded to 4.
    pub fn stride(&self) -> usize {
        (self.width as usize * self.bits as usize).div_ceil(32) * 4
    }

    /// The colors of the table, `0xAARRGGBB`, from `data` (the table's bytes:
    /// blue, green, red, reserved for each).
    pub fn palette(&self, data: &[u8]) -> Vec<u32> {
        data.chunks_exact(4)
            .take(self.palette_len())
            .map(|e| 0xFF00_0000 | u32::from_le_bytes([e[0], e[1], e[2], 0]))
            .collect()
    }
}

impl Bitmap {
    /// Builds a 32-bit DIB bitmap from its raw words without a second pixel
    /// allocation. The words are the DIB's stored rows; this method applies
    /// the top-down/bottom-up orientation and the BI_RGB reserved alpha byte.
    pub fn from_32bpp_dib_words(info: &DibInfo, mut pixels: Vec<u32>) -> Option<Bitmap> {
        if info.bits != 32 || pixels.len() != info.width as usize * info.height as usize {
            return None;
        }
        normalize_32bpp_pixels(&mut pixels);
        if !info.top_down {
            let width = info.width as usize;
            for y in 0..(info.height as usize / 2) {
                let other = info.height as usize - 1 - y;
                let (upper, lower) = pixels.split_at_mut(other * width);
                upper[y * width..(y + 1) * width].swap_with_slice(&mut lower[..width]);
            }
        }
        Some(Bitmap::from_opaque_pixels(info.width, info.height, pixels))
    }

    /// Decodes a packed DIB: a `BITMAPINFOHEADER`, a color table for 8 bits
    /// or fewer, then the rows. `None` if the header is not one
    /// [`DibInfo::parse`] takes or the data is short. Every pixel comes out
    /// opaque.
    pub fn from_dib(data: &[u8]) -> Option<Bitmap> {
        let info = DibInfo::parse(data)?;
        let palette = info.palette(data.get(info.palette_offset()..)?);
        if palette.len() < info.palette_len() {
            return None;
        }
        Bitmap::decode_dib(&info, &palette, data.get(info.bits_offset()..)?)
    }

    /// The rows in `bits` as a bitmap of `info`'s size, through `palette`
    /// where the depth needs one. `None` if `bits` is too short for them.
    pub fn decode_dib(info: &DibInfo, palette: &[u32], bits: &[u8]) -> Option<Bitmap> {
        Bitmap::decode_dib_lines(info, palette, bits, 0, info.height)
    }

    /// Like [`Bitmap::decode_dib`] for `lines` scan lines from `first` (in the
    /// order the DIB stores them: from the bottom, unless it is top-down),
    /// which are returned as a bitmap `lines` high, its top row the scan
    /// line that is highest in the picture.
    pub fn decode_dib_lines(
        info: &DibInfo,
        palette: &[u32],
        bits: &[u8],
        first: u32,
        lines: u32,
    ) -> Option<Bitmap> {
        let stride = info.stride();
        if first.checked_add(lines)? > info.height {
            return None;
        }
        let (width, w) = (info.width as usize, info.width);
        let mut pixels = vec![0u32; width * lines as usize];
        for i in 0..lines as usize {
            // Scan line `first + i` of the file, and where it lands: with
            // the rows stored bottom-up, later scan lines are higher.
            let scan = first as usize + i;
            let row = if info.top_down {
                i
            } else {
                lines as usize - 1 - i
            };
            let line = bits.get(scan * stride..(scan + 1) * stride)?;
            if info.bits == 32 {
                decode_32bpp_line(&mut pixels[row * width..(row + 1) * width], line);
                continue;
            }
            for x in 0..width {
                pixels[row * width + x] = match info.bits {
                    1 => *palette.get(usize::from(line[x / 8] >> (7 - x % 8) & 1))?,
                    4 => *palette.get(usize::from(if x % 2 == 0 {
                        line[x / 2] >> 4
                    } else {
                        line[x / 2] & 15
                    }))?,
                    8 => *palette.get(usize::from(line[x]))?,
                    // 5-5-5, the usual 16-bit form.
                    16 => {
                        let v = u32::from(u16::from_le_bytes([line[x * 2], line[x * 2 + 1]]));
                        let expand = |c: u32| (c << 3) | (c >> 2);
                        0xFF00_0000
                            | (expand((v >> 10) & 31) << 16)
                            | (expand((v >> 5) & 31) << 8)
                            | expand(v & 31)
                    }
                    24 => {
                        0xFF00_0000
                            | u32::from_le_bytes([line[x * 3], line[x * 3 + 1], line[x * 3 + 2], 0])
                    }
                    _ => {
                        0xFF00_0000
                            | u32::from_le_bytes([line[x * 4], line[x * 4 + 1], line[x * 4 + 2], 0])
                    }
                };
            }
        }
        Some(Bitmap::from_opaque_pixels(w, lines, pixels))
    }

    /// The rows of this bitmap as a DIB of `info`'s shape (24 or 32 bits per
    /// pixel), `lines` scan lines from `first`, each padded to 4 bytes.
    pub fn encode_dib_lines(&self, info: &DibInfo, first: u32, lines: u32) -> Option<Vec<u8>> {
        if !matches!(info.bits, 24 | 32) || first.checked_add(lines)? > info.height {
            return None;
        }
        let stride = info.stride();
        let mut out = vec![0u8; stride * lines as usize];
        for i in 0..lines as usize {
            let scan = first as usize + i;
            // The bitmap row this scan line is.
            let y = if info.top_down {
                scan
            } else {
                info.height as usize - 1 - scan
            };
            for x in 0..info.width as usize {
                let p = self.pixel(x as i32, y as i32).unwrap_or(0).to_le_bytes();
                let at = i * stride + x * (info.bits as usize / 8);
                out[at..at + 3].copy_from_slice(&p[..3]);
                if info.bits == 32 {
                    out[at + 3] = 0;
                }
            }
        }
        Some(out)
    }
}

/// Decodes the common 32-bit DIB row, forcing its reserved/alpha byte to
/// opaque. The guest byte order and the bitmap's native `u32` layout are
/// both little-endian on our supported x86_64 host.
#[inline(always)]
fn decode_32bpp_line(pixels: &mut [u32], bytes: &[u8]) {
    debug_assert!(bytes.len() >= pixels.len() * 4);
    #[cfg(target_arch = "x86_64")]
    {
        use std::sync::OnceLock;
        static HAS_AVX2: OnceLock<bool> = OnceLock::new();
        if *HAS_AVX2.get_or_init(|| std::is_x86_feature_detected!("avx2")) {
            // SAFETY: the call is guarded by runtime AVX2 detection.
            unsafe { decode_32bpp_line_avx2(pixels, bytes) };
            return;
        }
        use std::arch::x86_64::{
            __m128i, _mm_loadu_si128, _mm_or_si128, _mm_set1_epi32, _mm_storeu_si128,
        };
        let vector_len = pixels.len() & !3;
        // SAFETY: SSE2 is baseline on x86_64; each unaligned vector load
        // reads four complete pixels from the row and each store writes four
        // elements inside `pixels`.
        unsafe {
            let opaque = _mm_set1_epi32(0xff00_0000u32 as i32);
            let mut index = 0;
            while index < vector_len {
                let source = _mm_loadu_si128(bytes.as_ptr().add(index * 4).cast::<__m128i>());
                _mm_storeu_si128(
                    pixels.as_mut_ptr().add(index).cast::<__m128i>(),
                    _mm_or_si128(source, opaque),
                );
                index += 4;
            }
        }
        for (pixel, bytes) in pixels[vector_len..]
            .iter_mut()
            .zip(bytes[vector_len * 4..].chunks_exact(4))
        {
            *pixel = 0xff00_0000 | u32::from_le_bytes(bytes.try_into().expect("four-byte pixel"));
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    for (pixel, bytes) in pixels.iter_mut().zip(bytes.chunks_exact(4)) {
        *pixel = 0xff00_0000 | u32::from_le_bytes(bytes.try_into().expect("four-byte pixel"));
    }
}

#[inline(always)]
pub(crate) fn normalize_32bpp_pixels(pixels: &mut [u32]) {
    #[cfg(target_arch = "x86_64")]
    {
        use std::sync::OnceLock;
        static HAS_AVX2: OnceLock<bool> = OnceLock::new();
        if *HAS_AVX2.get_or_init(|| std::is_x86_feature_detected!("avx2")) {
            // SAFETY: the call is guarded by runtime AVX2 detection.
            unsafe { normalize_32bpp_pixels_avx2(pixels) };
            return;
        }
        use std::arch::x86_64::{
            __m128i, _mm_loadu_si128, _mm_or_si128, _mm_set1_epi32, _mm_storeu_si128,
        };
        let vector_len = pixels.len() & !3;
        // SAFETY: SSE2 is baseline on x86_64; unaligned accesses stay in the
        // initialized pixel slice.
        unsafe {
            let alpha = _mm_set1_epi32(0xff00_0000u32 as i32);
            let mut index = 0;
            while index < vector_len {
                let value = _mm_loadu_si128(pixels.as_ptr().add(index).cast::<__m128i>());
                _mm_storeu_si128(
                    pixels.as_mut_ptr().add(index).cast::<__m128i>(),
                    _mm_or_si128(value, alpha),
                );
                index += 4;
            }
        }
        for pixel in &mut pixels[vector_len..] {
            *pixel |= 0xff00_0000;
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    for pixel in pixels {
        *pixel |= 0xff00_0000;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn normalize_32bpp_pixels_avx2(pixels: &mut [u32]) {
    use std::arch::x86_64::{
        __m256i, _mm256_loadu_si256, _mm256_or_si256, _mm256_set1_epi32, _mm256_storeu_si256,
    };
    let alpha = _mm256_set1_epi32(0xff00_0000u32 as i32);
    let vector_len = pixels.len() & !7;
    let mut index = 0;
    while index < vector_len {
        let value = _mm256_loadu_si256(pixels.as_ptr().add(index).cast::<__m256i>());
        _mm256_storeu_si256(
            pixels.as_mut_ptr().add(index).cast::<__m256i>(),
            _mm256_or_si256(value, alpha),
        );
        index += 8;
    }
    for pixel in &mut pixels[vector_len..] {
        *pixel |= 0xff00_0000;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn decode_32bpp_line_avx2(pixels: &mut [u32], bytes: &[u8]) {
    use std::arch::x86_64::{
        __m256i, _mm256_loadu_si256, _mm256_or_si256, _mm256_set1_epi32, _mm256_storeu_si256,
    };
    let opaque = _mm256_set1_epi32(0xff00_0000u32 as i32);
    let vector_len = pixels.len() & !7;
    let mut index = 0;
    while index < vector_len {
        let source = _mm256_loadu_si256(bytes.as_ptr().add(index * 4).cast::<__m256i>());
        _mm256_storeu_si256(
            pixels.as_mut_ptr().add(index).cast::<__m256i>(),
            _mm256_or_si256(source, opaque),
        );
        index += 8;
    }
    for (pixel, bytes) in pixels[vector_len..]
        .iter_mut()
        .zip(bytes[vector_len * 4..].chunks_exact(4))
    {
        *pixel = 0xff00_0000 | u32::from_le_bytes(bytes.try_into().expect("four-byte pixel"));
    }
}
