//! Fonts and text layout.
//!
//! Tequila has one typeface, an 8 by 8 bitmap face. A [`Font`] is that face
//! made to the size a program asked for: each glyph is stretched (nearest
//! neighbor, so the same on every host) to a cell of the font's advance by
//! its height, made heavier for bold, slanted for italic and lined for
//! underline and strike-out. The shapes are not Windows', but the numbers a
//! program lays itself out by (`TEXTMETRIC`, text extents) are consistent
//! with what is drawn, which is what layout needs.

use crate::draw::glyph;
use crate::{Bitmap, Rect, GLYPH_HEIGHT, GLYPH_WIDTH};
use ab_glyph::{point, Font as _, FontArc, GlyphId, PxScale, ScaleFont};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// `FW_BOLD`: a weight at or above this is drawn bold.
const BOLD_WEIGHT: i32 = 600;

fn cached_ttf(font_data: &Arc<[u8]>) -> Option<FontArc> {
    // `text::font_data` keeps the Arc allocation alive in its process-wide
    // cache. Keying by that allocation avoids hashing a full font file for
    // every DirectWrite glyph run (and verifies equality if an address is
    // ever reused).
    static CACHE: OnceLock<Mutex<HashMap<(usize, usize), Vec<(Arc<[u8]>, FontArc)>>>> =
        OnceLock::new();
    let key = (font_data.as_ptr() as usize, font_data.len());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(face) = cache
        .lock()
        .ok()?
        .get(&key)
        .and_then(|bucket| {
            bucket
                .iter()
                .find(|(bytes, _)| Arc::ptr_eq(bytes, font_data))
        })
        .map(|(_, face)| face.clone())
    {
        return Some(face);
    }
    let face = FontArc::try_from_vec(font_data.to_vec()).ok()?;
    let bytes = font_data.clone();
    let mut cache = cache.lock().ok()?;
    let bucket = cache.entry(key).or_default();
    if let Some((_, existing)) = bucket
        .iter()
        .find(|(cached, _)| Arc::ptr_eq(cached, font_data))
    {
        Some(existing.clone())
    } else {
        bucket.push((bytes, face.clone()));
        Some(face)
    }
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
    /// The face name asked for (nothing here has other faces, but a program
    /// may ask what it got).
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
    /// The stock fonts: the face as it is, 8 by 8.
    pub fn stock() -> Self {
        Self {
            height: GLYPH_HEIGHT,
            advance: GLYPH_WIDTH,
            requested_height: GLYPH_HEIGHT,
            weight: 400,
            italic: false,
            underline: false,
            strike_out: false,
            charset: 0,
            face: "System".to_string(),
            native: true,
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
        let Some(face) = cached_ttf(font_data) else {
            return false;
        };
        let size = if font.requested_height < 0 {
            font.requested_height.unsigned_abs() as f32
        } else {
            font.height as f32
        }
        .clamp(4.0, 512.0);
        let ascent = face.as_scaled(PxScale::from(size)).ascent();
        for &(glyph_id, x, y) in glyphs {
            let glyph = GlyphId(glyph_id)
                .with_scale_and_position(PxScale::from(size), point(x as f32, y as f32 + ascent));
            if let Some(outlined) = face.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let left = bounds.min.x.floor() as i32;
                let top = bounds.min.y.floor() as i32;
                outlined.draw(|gx, gy, coverage| {
                    let alpha = (((fg >> 24) as f32) * coverage).round().clamp(0.0, 255.0) as u32;
                    if alpha != 0 {
                        self.blend_pixel(
                            left.saturating_add(gx as i32),
                            top.saturating_add(gy as i32),
                            clip,
                            (alpha << 24) | (fg & 0x00ff_ffff),
                        );
                    }
                });
            }
        }
        true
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
        let Some(face) = cached_ttf(font_data) else {
            return false;
        };
        let size = if font.requested_height < 0 {
            font.requested_height.unsigned_abs() as f32
        } else {
            font.height as f32
        }
        .clamp(4.0, 512.0);
        let scaled = face.as_scaled(PxScale::from(size));
        let ascent = scaled.ascent();
        for &(ch, x, y) in glyphs {
            let mut glyph = scaled.scaled_glyph(ch);
            glyph.position = point(x as f32, y as f32 + ascent);
            if let Some(outlined) = face.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let left = bounds.min.x.floor() as i32;
                let top = bounds.min.y.floor() as i32;
                outlined.draw(|gx, gy, coverage| {
                    let alpha = (((fg >> 24) as f32) * coverage).round().clamp(0.0, 255.0) as u32;
                    if alpha != 0 {
                        self.blend_pixel(
                            left.saturating_add(gx as i32),
                            top.saturating_add(gy as i32),
                            clip,
                            (alpha << 24) | (fg & 0x00ff_ffff),
                        );
                    }
                });
            }
        }
        true
    }

    /// Draws a TrueType/OpenType face into this bitmap. `y` is the top of the
    /// font cell, matching `text_in`; glyph contours are rasterized by
    /// `ab_glyph` and alpha-composited over the destination.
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
        let Some(face) = cached_ttf(font_data) else {
            return false;
        };
        let size = if font.requested_height < 0 {
            font.requested_height.unsigned_abs() as f32
        } else {
            font.height as f32
        }
        .clamp(4.0, 512.0);
        let scaled = face.as_scaled(PxScale::from(size));
        let ascent = scaled.ascent();
        let mut pen_x = x as f32;
        if let Some(background) = bg {
            let width = text
                .chars()
                .map(|ch| scaled.h_advance(scaled.glyph_id(ch)))
                .sum::<f32>()
                .ceil() as i32;
            self.fill(
                &Rect::new(x, y, x.saturating_add(width), y.saturating_add(font.height)),
                clip,
                background,
            );
        }
        for ch in text.chars() {
            let id = scaled.glyph_id(ch);
            let advance = scaled.h_advance(id);
            let mut glyph = scaled.scaled_glyph(ch);
            glyph.position = point(pen_x, y as f32 + ascent);
            if let Some(outlined) = face.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let left = bounds.min.x.floor() as i32;
                let top = bounds.min.y.floor() as i32;
                outlined.draw(|gx, gy, coverage| {
                    let alpha = (((fg >> 24) as f32) * coverage).round().clamp(0.0, 255.0) as u32;
                    if alpha != 0 {
                        self.blend_pixel(
                            left.saturating_add(gx as i32),
                            top.saturating_add(gy as i32),
                            clip,
                            (alpha << 24) | (fg & 0x00ff_ffff),
                        );
                    }
                });
            }
            pen_x += advance;
        }
        if font.underline || font.strike_out {
            let width = (pen_x - x as f32).ceil() as i32;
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
