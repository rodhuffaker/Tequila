use crate::Rect;

/// A BGRA8 pixel buffer: `width * height` pixels, each a little-endian
/// `0xAARRGGBB`, rows packed top to bottom. The layout a display host's
/// `Frame` takes as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bitmap {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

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
        Some(Bitmap::from_pixels(w, h, pixels))
    }

    /// A new bitmap, every pixel `fill`.
    pub fn new(width: u32, height: u32, fill: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![fill; width as usize * height as usize],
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
            if source
                .iter()
                .all(|pixel| pixel & 0xff00_0000 == 0xff00_0000)
            {
                // When the source is already opaque, SRCCOPY is an exact
                // row copy and can use the host's optimized slice path.
                target.copy_from_slice(source);
            } else {
                for (target, source) in target.iter_mut().zip(source) {
                    // Rop::apply makes every raster result opaque and
                    // ignores the source alpha channel.
                    *target = 0xff00_0000 | (source & 0x00ff_ffff);
                }
            }
        }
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
        let mut next = Bitmap::new(width, height, fill);
        let keep = self.bounds().intersect(&next.bounds());
        for y in keep.top..keep.bottom {
            for x in keep.left..keep.right {
                next.pixels[y as usize * width as usize + x as usize] =
                    self.pixels[y as usize * self.width as usize + x as usize];
            }
        }
        *self = next;
    }

    /// Sets every pixel of `rect` that is also inside `clip` (and the
    /// bitmap) to `pixel`.
    pub fn fill(&mut self, rect: &Rect, clip: &Rect, pixel: u32) {
        let r = rect.intersect(clip).intersect(&self.bounds());
        for y in r.top..r.bottom {
            let row = y as usize * self.width as usize;
            self.pixels[row + r.left as usize..row + r.right as usize].fill(pixel);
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
}
