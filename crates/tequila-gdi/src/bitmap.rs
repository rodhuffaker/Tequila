use crate::Rect;

/// A BGRA8 pixel buffer: `width * height` pixels, each a little-endian
/// `0xAARRGGBB`, rows packed top to bottom. The layout a display host's
/// `Frame` takes as it is.
#[derive(Debug, Clone)]
pub struct Bitmap {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
    opaque: bool,
}

impl PartialEq for Bitmap {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width && self.height == other.height && self.pixels == other.pixels
    }
}

impl Eq for Bitmap {}

impl Bitmap {
    /// Copies a sub-rectangle. Rectangles outside the bitmap are rejected.
    pub fn crop(&self, rect: &Rect) -> Option<Bitmap> {
        if rect.left < 0
            || rect.top < 0
            || rect.right > self.width as i32
            || rect.bottom > self.height as i32
            || rect.is_empty()
        {
            return None;
        }
        let (w, h) = (rect.width() as u32, rect.height() as u32);
        let mut pixels = Vec::with_capacity(w as usize * h as usize);
        for y in rect.top..rect.bottom {
            for x in rect.left..rect.right {
                pixels.push(self.pixel(x, y)?);
            }
        }
        let mut cropped = Bitmap::from_pixels(w, h, pixels);
        cropped.opaque = self.opaque;
        Some(cropped)
    }

    /// A new bitmap, every pixel `fill`.
    pub fn new(width: u32, height: u32, fill: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![fill; width as usize * height as usize],
            opaque: fill >> 24 == 0xff,
        }
    }

    /// A bitmap of `width` by `height` from its pixels, row by row from the
    /// top (`0xAARRGGBB`). `pixels` must have exactly that many.
    pub fn from_pixels(width: u32, height: u32, pixels: Vec<u32>) -> Self {
        assert_eq!(pixels.len(), width as usize * height as usize);
        Self {
            width,
            height,
            pixels,
            opaque: false,
        }
    }

    /// Constructs pixels whose alpha is known to be opaque.
    pub(crate) fn from_opaque_pixels(width: u32, height: u32, pixels: Vec<u32>) -> Self {
        assert_eq!(pixels.len(), width as usize * height as usize);
        Self {
            width,
            height,
            pixels,
            opaque: true,
        }
    }

    /// Copies the pixels of `rect` (clipped to the bitmap) from `other`,
    /// which is the same size.
    pub fn copy_from(&mut self, other: &Bitmap, rect: &Rect) {
        let r = rect.intersect(&self.bounds());
        for y in r.top..r.bottom {
            let row = y as usize * self.width as usize;
            self.pixels[row + r.left as usize..row + r.right as usize]
                .copy_from_slice(&other.pixels[row + r.left as usize..row + r.right as usize]);
        }
        if !other.opaque {
            self.opaque = false;
        }
    }

    /// Fast clipped `SRCCOPY` for `BitBlt`. Computes clipping once, then
    /// walks contiguous rows instead of rechecking bounds and filling a
    /// one-pixel rectangle for every output pixel.
    pub(crate) fn blit_src_copy(
        &mut self,
        dest: &Rect,
        clip: &Rect,
        src: &Bitmap,
        (src_x, src_y): (i32, i32),
    ) {
        let visible = dest.intersect(clip).intersect(&self.bounds());
        if visible.is_empty() {
            return;
        }

        // Intersect destination coordinates with the source rectangle,
        // doing the translation in i64 so extreme source offsets cannot
        // overflow before they are clipped.
        let left = (visible.left as i64).max(dest.left as i64 - src_x as i64);
        let top = (visible.top as i64).max(dest.top as i64 - src_y as i64);
        let right = (visible.right as i64).min(dest.left as i64 + src.width as i64 - src_x as i64);
        let bottom =
            (visible.bottom as i64).min(dest.top as i64 + src.height as i64 - src_y as i64);
        if left >= right || top >= bottom {
            return;
        }

        let width = (right - left) as usize;
        let left = left as usize;
        for y in top..bottom {
            let source_y = (src_y as i64 + y - dest.top as i64) as usize;
            let source_x = (src_x as i64 + left as i64 - dest.left as i64) as usize;
            let source_start = source_y * src.width as usize + source_x;
            let dest_start = y as usize * self.width as usize + left;
            let source = &src.pixels[source_start..source_start + width];
            let target = &mut self.pixels[dest_start..dest_start + width];
            if src.opaque {
                target.copy_from_slice(source);
            } else {
                copy_opaque_pixels(target, source);
            }
        }
    }

    /// Copies clipped source pixels without discarding their alpha channel.
    /// Used by layered windows, whose alpha is meaningful to the host
    /// compositor; ordinary GDI `SRCCOPY` continues to use `blit_src_copy`.
    pub fn blit_alpha_copy(
        &mut self,
        dest: &Rect,
        clip: &Rect,
        src: &Bitmap,
        (src_x, src_y): (i32, i32),
    ) {
        let visible = dest.intersect(clip).intersect(&self.bounds());
        let left = (visible.left as i64).max(dest.left as i64 - src_x as i64);
        let top = (visible.top as i64).max(dest.top as i64 - src_y as i64);
        let right = (visible.right as i64).min(dest.left as i64 + src.width as i64 - src_x as i64);
        let bottom =
            (visible.bottom as i64).min(dest.top as i64 + src.height as i64 - src_y as i64);
        if left >= right || top >= bottom {
            return;
        }
        let left = left as usize;
        let width = (right - left as i64) as usize;
        for y in top as usize..bottom as usize {
            let source_y = (src_y as i64 + y as i64 - dest.top as i64) as usize;
            let source_x = (src_x as i64 + left as i64 - dest.left as i64) as usize;
            let source_start = source_y * src.width as usize + source_x;
            let dest_start = y * self.width as usize + left;
            self.pixels[dest_start..dest_start + width]
                .copy_from_slice(&src.pixels[source_start..source_start + width]);
        }
        self.opaque = false;
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn bounds(&self) -> Rect {
        Rect::sized(self.width as i32, self.height as i32)
    }

    pub fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return None;
        }
        Some(self.pixels[y as usize * self.width as usize + x as usize])
    }

    /// Changes the size, keeping what overlaps and filling the rest with
    /// `fill`.
    pub fn resize(&mut self, width: u32, height: u32, fill: u32) {
        let old_opaque = self.opaque;
        let mut next = Bitmap::new(width, height, fill);
        let keep = self.bounds().intersect(&next.bounds());
        let copy_width = keep.width() as usize;
        let old_width = self.width as usize;
        let new_width = width as usize;
        for y in keep.top as usize..keep.bottom as usize {
            let old_start = y * old_width + keep.left as usize;
            let new_start = y * new_width + keep.left as usize;
            next.pixels[new_start..new_start + copy_width]
                .copy_from_slice(&self.pixels[old_start..old_start + copy_width]);
        }
        *self = next;
        let fill_opaque = fill >> 24 == 0xff;
        self.opaque =
            old_opaque && (fill_opaque || keep == self.bounds()) || keep.is_empty() && fill_opaque;
    }

    /// Sets every pixel of `rect` that is also inside `clip` (and the
    /// bitmap) to `pixel`.
    pub fn fill(&mut self, rect: &Rect, clip: &Rect, pixel: u32) {
        let r = rect.intersect(clip).intersect(&self.bounds());
        for y in r.top..r.bottom {
            let row = y as usize * self.width as usize;
            self.pixels[row + r.left as usize..row + r.right as usize].fill(pixel);
        }
        if r == self.bounds() {
            self.opaque = pixel >> 24 == 0xff;
        } else if pixel >> 24 != 0xff {
            self.opaque = false;
        }
    }

    /// Source-over alpha-composites `pixel` (0xAARRGGBB) onto the pixel at
    /// (`x`, `y`), if it is inside `clip` and the bitmap. Used by the D3D9
    /// rasterizer, whose triangles carry their own per-pixel alpha.
    pub fn blend_pixel(&mut self, x: i32, y: i32, clip: &Rect, pixel: u32) {
        if x < clip.left || x >= clip.right || y < clip.top || y >= clip.bottom {
            return;
        }
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let a = pixel >> 24;
        if a == 0 {
            return;
        }
        let index = y as usize * self.width as usize + x as usize;
        if a == 0xff {
            self.pixels[index] = pixel;
            return;
        }
        let dst = self.pixels[index];
        let mix = |shift: u32| -> u32 {
            let s = (pixel >> shift) & 0xff;
            let d = (dst >> shift) & 0xff;
            (s * a + d * (255 - a)) / 255
        };
        let da = dst >> 24;
        let out_a = a + da * (255 - a) / 255;
        self.pixels[index] = (out_a << 24) | (mix(16) << 16) | (mix(8) << 8) | mix(0);
        if out_a != 0xff {
            self.opaque = false;
        }
    }

    /// The pixels as bytes, B, G, R, A.
    pub fn bytes(&self) -> Vec<u8> {
        #[cfg(target_endian = "little")]
        {
            let len = std::mem::size_of_val(self.pixels.as_slice());
            // SAFETY: `u32` has no padding, all vector elements are
            // initialized, and little-endian memory order matches the
            // documented BGRA8 byte representation of these pixels.
            return unsafe {
                std::slice::from_raw_parts(self.pixels.as_ptr().cast::<u8>(), len).to_vec()
            };
        }
        #[cfg(target_endian = "big")]
        {
            let mut bytes = Vec::with_capacity(self.pixels.len() * 4);
            for pixel in &self.pixels {
                bytes.extend_from_slice(&pixel.to_le_bytes());
            }
            bytes
        }
    }

    /// Consumes this bitmap and returns its dimensions and owned pixels.
    pub fn into_pixels(self) -> (u32, u32, Vec<u32>) {
        (self.width, self.height, self.pixels)
    }

    /// Copies this bitmap into a reusable pixel allocation and returns a
    /// presentation copy with the same dimensions and opacity state.
    pub fn clone_into_pixels(&self, mut pixels: Vec<u32>) -> Self {
        pixels.resize(self.pixels.len(), 0);
        pixels.copy_from_slice(&self.pixels);
        Self {
            width: self.width,
            height: self.height,
            pixels,
            opaque: self.opaque,
        }
    }

    /// Mutable BGRA bytes for a 32-bit DIB read directly into this bitmap.
    /// The caller must only use this for a little-endian 32-bit pixel buffer.
    pub fn pixels_as_bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: u32 has no padding and the vector is initialized; the
        // returned byte slice covers exactly the same storage.
        unsafe {
            std::slice::from_raw_parts_mut(
                self.pixels.as_mut_ptr().cast::<u8>(),
                self.pixels.len() * std::mem::size_of::<u32>(),
            )
        }
    }

    /// Applies the 32-bit BI_RGB DIB rules to raw words already read into
    /// this bitmap: the reserved high byte is opaque and bottom-up DIB rows
    /// are reversed in place.
    pub fn normalize_32bpp_dib_in_place(&mut self, top_down: bool) {
        crate::dib::normalize_32bpp_pixels(&mut self.pixels);
        if !top_down {
            let width = self.width as usize;
            for y in 0..(self.height as usize / 2) {
                let other = self.height as usize - 1 - y;
                let (upper, lower) = self.pixels.split_at_mut(other * width);
                upper[y * width..(y + 1) * width].swap_with_slice(&mut lower[..width]);
            }
        }
        self.opaque = true;
    }

    /// A 64-bit FNV-1a hash of the size and every pixel: equal bitmaps,
    /// equal hashes, on every host. What traces and comparisons record in
    /// place of a whole frame.
    pub fn hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        eat(&self.width.to_le_bytes());
        eat(&self.height.to_le_bytes());
        for p in &self.pixels {
            eat(&p.to_le_bytes());
        }
        h
    }

    /// A fast in-process fingerprint for deciding whether a presented frame
    /// changed. Unlike `hash`, this is not a stable trace or test value.
    pub fn presentation_hash(&self) -> u64 {
        const MULTIPLIER: u64 = 0x9e37_79b1_85eb_ca87;
        const ROUND: u64 = 0xe703_7ed1_a0b4_28db;
        let seed = (u64::from(self.width) << 32) | u64::from(self.height);
        let (mut h0, mut h1, mut h2, mut h3) = (
            seed ^ 0xa076_1d64_78bd_642f,
            seed ^ 0xe703_7ed1_a0b4_28db,
            seed ^ 0x8ebc_6af0_9c88_c6e3,
            seed ^ 0x5899_65cc_7537_4cc3,
        );
        let mut pixels = self.pixels.chunks_exact(8);
        for block in &mut pixels {
            let word0 = u64::from(block[0]) | (u64::from(block[1]) << 32);
            let word1 = u64::from(block[2]) | (u64::from(block[3]) << 32);
            let word2 = u64::from(block[4]) | (u64::from(block[5]) << 32);
            let word3 = u64::from(block[6]) | (u64::from(block[7]) << 32);
            h0 = (h0 ^ word0.wrapping_mul(MULTIPLIER))
                .rotate_left(29)
                .wrapping_mul(ROUND);
            h1 = (h1 ^ word1.wrapping_mul(MULTIPLIER))
                .rotate_left(29)
                .wrapping_mul(ROUND);
            h2 = (h2 ^ word2.wrapping_mul(MULTIPLIER))
                .rotate_left(29)
                .wrapping_mul(ROUND);
            h3 = (h3 ^ word3.wrapping_mul(MULTIPLIER))
                .rotate_left(29)
                .wrapping_mul(ROUND);
        }
        let remainder = pixels.remainder();
        let mut h = h0 ^ h1.rotate_left(13) ^ h2.rotate_left(31) ^ h3.rotate_left(47);
        for pair in remainder.chunks_exact(2) {
            let word = u64::from(pair[0]) | (u64::from(pair[1]) << 32);
            h = (h ^ word.wrapping_mul(MULTIPLIER))
                .rotate_left(29)
                .wrapping_mul(ROUND);
        }
        if let Some(&pixel) = remainder.chunks_exact(2).remainder().first() {
            h ^= u64::from(pixel).wrapping_mul(MULTIPLIER);
        }
        h ^= h >> 32;
        h = h.wrapping_mul(MULTIPLIER);
        h ^ (h >> 29)
    }
}

/// Copies one SRCCOPY row while discarding source alpha, as GDI raster ops
/// do here. Full-window DIB copies are large enough to use baseline SSE2 on
/// x86_64 rather than paying for millions of scalar debug-build iterations.
#[inline(always)]
fn copy_opaque_pixels(target: &mut [u32], source: &[u32]) {
    debug_assert_eq!(target.len(), source.len());
    #[cfg(target_arch = "x86_64")]
    {
        use std::sync::OnceLock;
        static HAS_AVX2: OnceLock<bool> = OnceLock::new();
        if *HAS_AVX2.get_or_init(|| std::is_x86_feature_detected!("avx2")) {
            // SAFETY: the call is guarded by runtime AVX2 detection.
            unsafe { copy_opaque_pixels_avx2(target, source) };
            return;
        }
        use std::arch::x86_64::{
            __m128i, _mm_and_si128, _mm_loadu_si128, _mm_or_si128, _mm_set1_epi32, _mm_storeu_si128,
        };
        // SAFETY: SSE2 is baseline on x86_64. Each vector access is
        // unaligned and remains within the corresponding slice.
        unsafe {
            let rgb = _mm_set1_epi32(0x00ff_ffff);
            let alpha = _mm_set1_epi32(0xff00_0000u32 as i32);
            let vector_len = target.len() & !3;
            let mut index = 0;
            while index < vector_len {
                let pixels = _mm_loadu_si128(source.as_ptr().add(index).cast::<__m128i>());
                let pixels = _mm_or_si128(_mm_and_si128(pixels, rgb), alpha);
                _mm_storeu_si128(target.as_mut_ptr().add(index).cast::<__m128i>(), pixels);
                index += 4;
            }
            for (target, source) in target[vector_len..].iter_mut().zip(&source[vector_len..]) {
                *target = 0xff00_0000 | (source & 0x00ff_ffff);
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    for (target, source) in target.iter_mut().zip(source) {
        *target = 0xff00_0000 | (source & 0x00ff_ffff);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn copy_opaque_pixels_avx2(target: &mut [u32], source: &[u32]) {
    use std::arch::x86_64::{
        __m256i, _mm256_and_si256, _mm256_loadu_si256, _mm256_or_si256, _mm256_set1_epi32,
        _mm256_storeu_si256,
    };
    let rgb = _mm256_set1_epi32(0x00ff_ffff);
    let alpha = _mm256_set1_epi32(0xff00_0000u32 as i32);
    let vector_len = target.len() & !7;
    let mut index = 0;
    while index < vector_len {
        let pixels = _mm256_loadu_si256(source.as_ptr().add(index).cast::<__m256i>());
        let pixels = _mm256_or_si256(_mm256_and_si256(pixels, rgb), alpha);
        _mm256_storeu_si256(target.as_mut_ptr().add(index).cast::<__m256i>(), pixels);
        index += 8;
    }
    for (target, source) in target[vector_len..].iter_mut().zip(&source[vector_len..]) {
        *target = 0xff00_0000 | (source & 0x00ff_ffff);
    }
}
