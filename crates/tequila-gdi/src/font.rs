//! Fonts and text layout.
//!
//! [`Font`] stores the requested Windows font attributes and metrics. Runtime
//! text paths use a matched TrueType/OpenType face when available, and retain
//! the built-in 8 by 8 face as a fallback.

use crate::draw::glyph;
use crate::{Bitmap, Rect, GLYPH_HEIGHT, GLYPH_WIDTH};
use freetype::bitmap::PixelMode as FtPixelMode;
use freetype::face::{Face as FtFace, KerningMode, LoadFlag as FtLoadFlag};
use freetype::{Library as FtLibrary, RenderMode as FtRenderMode};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// `FW_BOLD`: a weight at or above this is drawn bold.
const BOLD_WEIGHT: i32 = 600;

struct CachedFtFace {
    // Drop the face before its library; FreeType faces refer to their library.
    face: FtFace<Arc<[u8]>>,
    _library: FtLibrary,
}

thread_local! {
    static FT_FACES: RefCell<HashMap<(usize, usize), Vec<(Arc<[u8]>, CachedFtFace)>>> =
        RefCell::new(HashMap::new());
}

fn with_ft_face<R>(
    font_data: &Arc<[u8]>,
    pixel_size: u32,
    render: impl FnOnce(&FtFace<Arc<[u8]>>) -> Option<R>,
) -> Option<R> {
    FT_FACES.with(|cache| {
        let mut cache = cache.try_borrow_mut().ok()?;
        let key = (font_data.as_ptr() as usize, font_data.len());
        let bucket = cache.entry(key).or_default();
        let index = if let Some(index) = bucket
            .iter()
            .position(|(bytes, _)| Arc::ptr_eq(bytes, font_data))
        {
            index
        } else {
            let library = FtLibrary::init().ok()?;
            let face = library.new_memory_face2(font_data.clone(), 0).ok()?;
            bucket.push((
                font_data.clone(),
                CachedFtFace {
                    face,
                    _library: library,
                },
            ));
            bucket.len() - 1
        };
        let face = &bucket[index].1.face;
        face.set_pixel_sizes(0, pixel_size).ok()?;
        render(face)
    })
}

fn glyph_index(face: &FtFace<Arc<[u8]>>, ch: char) -> u32 {
    face.get_char_index(ch as usize).unwrap_or(0)
}

fn hinted_advance(face: &FtFace<Arc<[u8]>>, glyph: u32) -> Option<i64> {
    face.load_glyph(glyph, FtLoadFlag::DEFAULT).ok()?;
    Some(i64::from(face.glyph().advance().x))
}

fn hinted_kerning(face: &FtFace<Arc<[u8]>>, left: u32, right: u32) -> i64 {
    face.get_kerning(left, right, KerningMode::KerningDefault)
        .map_or(0, |vector| i64::from(vector.x))
}

fn draw_ft_glyph(
    bitmap: &mut Bitmap,
    face: &FtFace<Arc<[u8]>>,
    glyph: u32,
    pen_x: i32,
    baseline_y: i32,
    clip: &Rect,
    fg: u32,
) -> bool {
    if face.load_glyph(glyph, FtLoadFlag::DEFAULT).is_err()
        || face.glyph().render_glyph(FtRenderMode::Normal).is_err()
    {
        return false;
    }
    let slot = face.glyph();
    let image = slot.bitmap();
    let (width, rows, pitch) = (image.width(), image.rows(), image.pitch());
    if width <= 0 || rows <= 0 || pitch == 0 {
        return true;
    }
    let Ok(mode) = image.pixel_mode() else {
        return false;
    };
    if !matches!(mode, FtPixelMode::Gray | FtPixelMode::Mono) {
        return false;
    }
    let bytes = image.buffer();
    let stride = pitch.unsigned_abs() as usize;
    let left = pen_x.saturating_add(slot.bitmap_left());
    let top = baseline_y.saturating_sub(slot.bitmap_top());
    let num_grays = image.raw().num_grays.max(2) as u32;
    for row in 0..rows as usize {
        let source_row = if pitch >= 0 {
            row
        } else {
            rows as usize - 1 - row
        };
        for col in 0..width as usize {
            let coverage = match mode {
                FtPixelMode::Gray => {
                    let Some(&sample) = bytes.get(source_row * stride + col) else {
                        continue;
                    };
                    u32::from(sample) * 255 / (num_grays - 1)
                }
                FtPixelMode::Mono => {
                    let Some(&sample) = bytes.get(source_row * stride + col / 8) else {
                        continue;
                    };
                    if sample & (0x80 >> (col % 8)) != 0 {
                        255
                    } else {
                        0
                    }
                }
                _ => 0,
            };
            let alpha = ((fg >> 24) * coverage + 127) / 255;
            if alpha != 0 {
                bitmap.blend_pixel(
                    left.saturating_add(col as i32),
                    top.saturating_add(row as i32),
                    clip,
                    (alpha << 24) | (fg & 0x00ff_ffff),
                );
            }
        }
    }
    true
}

fn pixel_size(font: &Font) -> u32 {
    if font.requested_height < 0 {
        font.requested_height.unsigned_abs()
    } else {
        font.height as u32
    }
    .clamp(4, 512)
}

fn face_ascent(face: &FtFace<Arc<[u8]>>, fallback: i32) -> i32 {
    face.size_metrics().map_or(fallback, |metrics| {
        ((i64::from(metrics.ascender) + 32) >> 6).clamp(0, i64::from(i32::MAX)) as i32
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Font {
    /// The height of a character cell in pixels, ascent plus descent.
    pub height: i32,
    /// How far each character advances (the face is monospaced).
    pub advance: i32,
    /// `lfHeight` as it was asked for: negative for a character height,
    /// positive for a cell height.
    pub requested_height: i32,
    pub weight: i32,
    pub italic: bool,
    pub underline: bool,
    pub strike_out: bool,
    pub charset: u8,
    /// The requested face name.
    pub face: String,
    /// The 8 by 8 face as it is, with no stretching: what the stock fonts are.
    pub native: bool,
}

/// What `GetTextMetrics` says about a font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metrics {
    pub height: i32,
    pub ascent: i32,
    pub descent: i32,
    pub internal_leading: i32,
    pub external_leading: i32,
    pub ave_char_width: i32,
    pub max_char_width: i32,
    pub weight: i32,
    pub italic: bool,
    pub underlined: bool,
    pub struck_out: bool,
}

impl Font {
    /// The stock system font: a 16-pixel outline in a 16-pixel cell.
    pub fn stock() -> Self {
        Self {
            height: 16,
            advance: GLYPH_WIDTH,
            requested_height: 16,
            weight: 400,
            italic: false,
            underline: false,
            strike_out: false,
            charset: 0,
            face: "System".to_string(),
            native: false,
        }
    }

    /// The font `CreateFont` describes. A negative `height` is a character
    /// height and the cell is a fifth again as high (room for the descent
    /// and leading a real face has); a positive one is the cell; 0 is a
    /// default of 16. A `width` of 0 is half the height.
    pub fn create(
        height: i32,
        width: i32,
        weight: i32,
        italic: bool,
        underline: bool,
        strike_out: bool,
        charset: u8,
        face: &str,
    ) -> Self {
        let cell = match height {
            0 => 16,
            h if h < 0 => ((-i64::from(h) * 6 + 2) / 5).clamp(4, 512) as i32,
            h => h.clamp(4, 512),
        };
        let bold = weight >= BOLD_WEIGHT;
        let base = if width > 0 {
            width.clamp(2, 512)
        } else {
            (cell / 2).max(3)
        };
        Self {
            height: cell,
            // Bold is a little wider, as heavier faces are.
            advance: (base + i32::from(bold) * (cell / 16).max(1)).clamp(2, 512),
            requested_height: height,
            weight: if weight == 0 { 400 } else { weight },
            italic,
            underline,
            strike_out,
            charset,
            face: if face.is_empty() {
                "System".to_string()
            } else {
                face.to_string()
            },
            native: false,
        }
    }

    pub fn is_bold(&self) -> bool {
        self.weight >= BOLD_WEIGHT
    }

    pub fn ascent(&self) -> i32 {
        if self.native {
            GLYPH_HEIGHT - 1
        } else {
            (self.height * 4 + 2) / 5
        }
    }

    pub fn metrics(&self) -> Metrics {
        Metrics {
            height: self.height,
            ascent: self.ascent(),
            descent: self.height - self.ascent(),
            internal_leading: if self.requested_height < 0 {
                self.height + self.requested_height
            } else {
                0
            },
            external_leading: 0,
            ave_char_width: self.advance,
            max_char_width: self.advance,
            weight: self.weight,
            italic: self.italic,
            underlined: self.underline,
            struck_out: self.strike_out,
        }
    }

    /// How wide `text` is drawn on one line.
    pub fn text_width(&self, text: &str) -> i32 {
        self.advance
            .saturating_mul(text.chars().count().min(i32::MAX as usize) as i32)
    }

    /// Measure text with the selected outline face instead of the fallback
    /// cell width, using FreeType's hinted advances and kerning.
    pub fn text_width_with_ttf(&self, font_data: &Arc<[u8]>, text: &str) -> Option<i32> {
        with_ft_face(font_data, pixel_size(self), |face| {
            let mut width = 0i64;
            let mut previous = 0;
            for ch in text.chars() {
                let glyph = glyph_index(face, ch);
                if previous != 0 {
                    width += hinted_kerning(face, previous, glyph);
                }
                width += hinted_advance(face, glyph)?;
                previous = glyph;
            }
            Some(((width + 32) >> 6).clamp(0, i64::from(i32::MAX)) as i32)
        })
    }
}

impl Bitmap {
    /// Draw glyph IDs from a shaped run without converting them back through
    /// Unicode. DirectWrite glyph indices are face-specific and that reverse
    /// mapping loses characters (and often selects the wrong glyph).
    pub fn text_with_ttf_glyphs_positioned(
        &mut self,
        font: &Font,
        font_data: &Arc<[u8]>,
        glyphs: &[(u16, i32, i32)],
        clip: &Rect,
        fg: u32,
    ) -> bool {
        with_ft_face(font_data, pixel_size(font), |face| {
            let ascent = face_ascent(face, font.ascent());
            for &(glyph_id, x, y) in glyphs {
                if !draw_ft_glyph(
                    self,
                    face,
                    u32::from(glyph_id),
                    x,
                    y.saturating_add(ascent),
                    clip,
                    fg,
                ) {
                    return None;
                }
            }
            Some(())
        })
        .is_some()
    }

    /// Draws individually positioned glyphs from one TrueType/OpenType face.
    /// Looking up and scaling the cached face once per run avoids hashing the
    /// font bytes and taking the cache mutex for every character.
    pub fn text_with_ttf_positioned(
        &mut self,
        font: &Font,
        font_data: &Arc<[u8]>,
        glyphs: &[(char, i32, i32)],
        clip: &Rect,
        fg: u32,
    ) -> bool {
        with_ft_face(font_data, pixel_size(font), |face| {
            let ascent = face_ascent(face, font.ascent());
            for &(ch, x, y) in glyphs {
                let glyph = glyph_index(face, ch);
                if !draw_ft_glyph(self, face, glyph, x, y.saturating_add(ascent), clip, fg) {
                    return None;
                }
            }
            Some(())
        })
        .is_some()
    }

    /// Draws a TrueType/OpenType face into this bitmap. `y` is the top of the
    /// font cell, matching `text_in`; glyph contours are rasterized by
    /// FreeType and alpha-composited over the destination.
    pub fn text_with_ttf(
        &mut self,
        font: &Font,
        font_data: &Arc<[u8]>,
        x: i32,
        y: i32,
        text: &str,
        clip: &Rect,
        fg: u32,
        bg: Option<u32>,
    ) -> bool {
        let Some(width) = with_ft_face(font_data, pixel_size(font), |face| {
            let ascent = face_ascent(face, font.ascent());
            let mut width = 0i64;
            let mut previous = 0;
            for ch in text.chars() {
                let glyph = glyph_index(face, ch);
                if previous != 0 {
                    width += hinted_kerning(face, previous, glyph);
                }
                width += hinted_advance(face, glyph)?;
                previous = glyph;
            }
            let width_px = ((width + 32) >> 6).clamp(0, i64::from(i32::MAX)) as i32;
            if let Some(background) = bg {
                self.fill(
                    &Rect::new(
                        x,
                        y,
                        x.saturating_add(width_px),
                        y.saturating_add(font.height),
                    ),
                    clip,
                    background,
                );
            }
            let mut pen = 0i64;
            previous = 0;
            for ch in text.chars() {
                let glyph = glyph_index(face, ch);
                if previous != 0 {
                    pen += hinted_kerning(face, previous, glyph);
                }
                let gx = x.saturating_add(((pen + 32) >> 6) as i32);
                if !draw_ft_glyph(self, face, glyph, gx, y.saturating_add(ascent), clip, fg) {
                    return None;
                }
                pen += hinted_advance(face, glyph)?;
                previous = glyph;
            }
            Some(width_px)
        }) else {
            return false;
        };
        if font.underline || font.strike_out {
            let thickness = (font.height / 16).max(1);
            if font.underline {
                let line_y = y.saturating_add(font.ascent()).saturating_add(1);
                self.fill(
                    &Rect::new(
                        x,
                        line_y,
                        x.saturating_add(width),
                        line_y.saturating_add(thickness),
                    ),
                    clip,
                    fg,
                );
            }
            if font.strike_out {
                let line_y = y.saturating_add(font.height / 2);
                self.fill(
                    &Rect::new(
                        x,
                        line_y,
                        x.saturating_add(width),
                        line_y.saturating_add(thickness),
                    ),
                    clip,
                    fg,
                );
            }
        }
        true
    }

    /// Draws `text` in `font` with its top-left corner at (`x`, `y`), as
    /// [`Bitmap::text`] does for the stock font: glyph pixels in `fg`, the
    /// cell behind them in `bg` if there is one.
    #[allow(clippy::too_many_arguments)]
    pub fn text_in(
        &mut self,
        font: &Font,
        x: i32,
        y: i32,
        text: &str,
        clip: &Rect,
        fg: u32,
        bg: Option<u32>,
    ) {
        if font.native {
            self.text(x, y, text, clip, fg, bg);
            self.decorate(
                font,
                x,
                y,
                text.chars().count().min(i32::MAX as usize) as i32,
                clip,
                fg,
            );
            return;
        }
        let (w, h) = (font.advance, font.height);
        let bold = font.is_bold();
        // The glyph is stretched to `gw` columns, the rest being the bold's
        // extra and the italic's slant.
        let gw = if bold { w - (h / 16).max(1) } else { w }.max(1);
        for (i, c) in text.chars().enumerate() {
            let left = x.saturating_add(w.saturating_mul(i.min(i32::MAX as usize) as i32));
            if let Some(bg) = bg {
                self.fill(
                    &Rect::new(left, y, left.saturating_add(w), y.saturating_add(h)),
                    clip,
                    bg,
                );
            }
            let rows = glyph(c);
            for py in 0..h {
                let row = rows[(py * GLYPH_HEIGHT / h) as usize];
                let slant = if font.italic { (h - 1 - py) / 4 } else { 0 };
                for px in 0..gw {
                    let col = px * GLYPH_WIDTH / gw;
                    if row & (1 << col) != 0 {
                        self.set_pixel(
                            left.saturating_add(px).saturating_add(slant),
                            y.saturating_add(py),
                            clip,
                            fg,
                        );
                        if bold {
                            self.set_pixel(
                                left.saturating_add(px)
                                    .saturating_add(slant)
                                    .saturating_add(1),
                                y.saturating_add(py),
                                clip,
                                fg,
                            );
                        }
                    }
                }
            }
        }
        self.decorate(
            font,
            x,
            y,
            text.chars().count().min(i32::MAX as usize) as i32,
            clip,
            fg,
        );
    }

    /// The underline and strike-out lines under `count` characters.
    fn decorate(&mut self, font: &Font, x: i32, y: i32, count: i32, clip: &Rect, fg: u32) {
        let width = font.advance.saturating_mul(count);
        let thick = (font.height / 16).max(1);
        if font.underline {
            let at = y.saturating_add(font.ascent()).saturating_add(1);
            self.fill(
                &Rect::new(x, at, x.saturating_add(width), at.saturating_add(thick)),
                clip,
                fg,
            );
        }
        if font.strike_out {
            let at = y.saturating_add(font.height / 2);
            self.fill(
                &Rect::new(x, at, x.saturating_add(width), at.saturating_add(thick)),
                clip,
                fg,
            );
        }
    }
}

// ---- laying text out (DrawText) ----------------------------------------------------

/// `DrawText`'s formatting flags that change how lines are made.
#[derive(Debug, Clone, Copy, Default)]
pub struct LayoutFlags {
    pub single_line: bool,
    pub word_break: bool,
    pub expand_tabs: bool,
    pub no_prefix: bool,
    /// `DT_END_ELLIPSIS`: a line that is too wide ends in "...".
    pub end_ellipsis: bool,
}

/// One line of laid-out text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub width: i32,
    /// The index of the character to underline (a `&` prefix), if any.
    pub mnemonic: Option<usize>,
}

/// Breaks `text` into lines: at newlines, unless `single_line` (which makes
/// them plain spaces); at spaces so no line is wider than `max_width` when
/// `word_break`; with `&` marking a mnemonic unless `no_prefix`; tabs
/// expanded to 8 columns if asked. A word wider than the width is broken
/// between characters.
pub fn layout(font: &Font, text: &str, max_width: i32, flags: LayoutFlags) -> Vec<Line> {
    // Prefixes first: "&&" is one "&", "&x" underlines x.
    let mut chars: Vec<char> = Vec::new();
    let mut marks: Vec<usize> = Vec::new(); // indices into `chars` to underline
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if c == '&' && !flags.no_prefix {
            match it.peek().copied() {
                Some('&') => {
                    chars.push('&');
                    it.next();
                }
                Some(next) if next != '\n' && next != '\r' => {
                    marks.push(chars.len());
                }
                _ => {}
            }
            continue;
        }
        chars.push(c);
    }
    // Tabs to spaces, keeping the marks pointing at the same characters.
    let mut expanded: Vec<(char, Option<usize>)> = Vec::new();
    let mut column = 0usize;
    for (i, &c) in chars.iter().enumerate() {
        let marked = marks.contains(&i).then_some(i);
        match c {
            '\t' if flags.expand_tabs => {
                let n = 8 - column % 8;
                for _ in 0..n {
                    expanded.push((' ', None));
                }
                column += n;
            }
            '\n' if !flags.single_line => {
                expanded.push(('\n', None));
                column = 0;
            }
            '\r' => {}
            '\n' => {
                expanded.push((' ', None));
                column += 1;
            }
            c => {
                expanded.push((c, marked));
                column += 1;
            }
        }
    }
    // Lines at newlines, then wrapped.
    let mut lines: Vec<Vec<(char, Option<usize>)>> = vec![Vec::new()];
    for item in expanded {
        if item.0 == '\n' {
            lines.push(Vec::new());
        } else {
            lines.last_mut().expect("a line").push(item);
        }
    }
    let per_line = |line: &[(char, Option<usize>)]| -> Line {
        Line {
            text: line.iter().map(|(c, _)| *c).collect(),
            width: font.advance * line.len() as i32,
            mnemonic: line.iter().position(|(_, m)| m.is_some()),
        }
    };
    let mut out = Vec::new();
    for line in lines {
        if !flags.word_break || max_width <= 0 {
            out.push(line);
            continue;
        }
        let fit = (max_width / font.advance).max(1) as usize;
        let mut rest = line.as_slice();
        loop {
            if rest.len() <= fit {
                out.push(rest.to_vec());
                break;
            }
            // Break after the last space that fits, else between characters.
            let cut = rest[..=fit].iter().rposition(|(c, _)| *c == ' ');
            match cut {
                Some(i) if i > 0 => {
                    out.push(rest[..i].to_vec());
                    rest = &rest[i + 1..];
                }
                _ => {
                    out.push(rest[..fit].to_vec());
                    rest = &rest[fit..];
                }
            }
        }
    }
    let mut lines: Vec<Line> = out.iter().map(|l| per_line(l)).collect();
    if flags.end_ellipsis && max_width > 0 {
        for line in &mut lines {
            if line.width > max_width {
                let keep = ((max_width / font.advance) as usize).saturating_sub(3);
                line.text = line.text.chars().take(keep).collect::<String>() + "...";
                line.width = font.advance * line.text.chars().count() as i32;
                line.mnemonic = line.mnemonic.filter(|m| *m < keep);
            }
        }
    }
    lines
}
