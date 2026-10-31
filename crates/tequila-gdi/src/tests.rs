use super::*;

#[test]
fn rectangles_intersect_and_unite_like_windows() {
    let a = Rect::new(0, 0, 10, 10);
    let b = Rect::new(5, 5, 20, 20);
    assert_eq!(a.intersect(&b), Rect::new(5, 5, 10, 10));
    assert_eq!(
        a.intersect(&Rect::new(10, 0, 20, 10)),
        Rect::default(),
        "touching is not overlapping"
    );
    assert_eq!(a.union(&b), Rect::new(0, 0, 20, 20));
    assert_eq!(Rect::default().union(&b), b);
    assert!(a.contains(&Rect::new(2, 2, 3, 3)) && !a.contains(&b));
}

#[test]
fn fills_are_clipped_to_the_clip_and_the_bitmap() {
    let mut bm = Bitmap::new(4, 3, 0);
    bm.fill(&Rect::new(-5, -5, 100, 100), &Rect::new(1, 1, 3, 100), 7);
    assert_eq!(bm.pixel(0, 0), Some(0));
    assert_eq!(bm.pixel(1, 1), Some(7));
    assert_eq!(bm.pixel(2, 2), Some(7));
    assert_eq!(bm.pixel(3, 2), Some(0));
    assert_eq!(bm.pixel(4, 0), None);
}

#[test]
fn equal_bitmaps_hash_equal_and_any_pixel_changes_the_hash() {
    let a = Bitmap::new(3, 3, pixel_of(rgb(1, 2, 3)));
    let mut b = a.clone();
    assert_eq!(a.hash(), b.hash());
    b.fill(&Rect::new(1, 1, 2, 2), &b.bounds(), 0);
    assert_ne!(a.hash(), b.hash());
    assert_ne!(
        Bitmap::new(1, 9, 0).hash(),
        Bitmap::new(9, 1, 0).hash(),
        "size counts"
    );
}

#[test]
fn colors_convert_from_colorref_and_the_system_palette() {
    assert_eq!(pixel_of(rgb(0x11, 0x22, 0x33)), 0xFF11_2233);
    assert_eq!(sys_color(5), Some(0x00FF_FFFF), "COLOR_WINDOW is white");
    assert_eq!(sys_color(99), None);
}

#[test]
fn resizing_keeps_the_overlap() {
    let mut bm = Bitmap::new(2, 2, 5);
    bm.resize(3, 1, 9);
    assert_eq!((bm.pixel(1, 0), bm.pixel(2, 0)), (Some(5), Some(9)));
}

#[test]
fn lines_leave_out_their_last_point() {
    let mut bm = Bitmap::new(10, 10, 0);
    let all = bm.bounds();
    bm.line(1, 1, 5, 1, &all, 9, 1);
    assert_eq!(
        (bm.pixel(1, 1), bm.pixel(4, 1), bm.pixel(5, 1)),
        (Some(9), Some(9), Some(0))
    );
    bm.line(0, 0, 3, 3, &all, 7, 1);
    assert_eq!(
        (bm.pixel(2, 2), bm.pixel(3, 3)),
        (Some(7), Some(0)),
        "diagonal"
    );
    bm.line(8, 5, 8, 2, &all, 5, 1);
    assert_eq!(
        (bm.pixel(8, 5), bm.pixel(8, 3), bm.pixel(8, 2)),
        (Some(5), Some(5), Some(0)),
        "upward"
    );
}

#[test]
fn wide_lines_and_clipping() {
    let mut bm = Bitmap::new(10, 10, 0);
    bm.line(2, 5, 6, 5, &Rect::new(0, 0, 4, 10), 1, 3);
    assert_eq!(
        (bm.pixel(2, 4), bm.pixel(2, 6), bm.pixel(3, 5)),
        (Some(1), Some(1), Some(1))
    );
    assert_eq!(bm.pixel(4, 5), Some(0), "clipped");
}

#[test]
fn text_draws_glyphs_in_the_foreground_and_cells_in_the_background() {
    let mut bm = Bitmap::new(16, 8, 0);
    let all = bm.bounds();
    bm.text(0, 0, "I", &all, 1, Some(2));
    // font8x8's 'I' is a column two pixels wide at x = 2..=3 on row 1.
    let row1: Vec<u32> = (0..8).map(|x| bm.pixel(x, 1).unwrap()).collect();
    assert!(row1.contains(&1) && row1.contains(&2), "{row1:?}");
    assert_eq!(bm.pixel(8, 0), Some(0), "only one cell");
    let mut clear = Bitmap::new(8, 8, 0);
    clear.text(0, 0, "I", &all, 1, None);
    assert!(
        (0..8).all(|x| clear.pixel(x, 1) != Some(2)),
        "transparent: no background"
    );
    assert_eq!(text_extent(5), (40, 8));
}

const INK: u32 = 0xFF11_2233;
const PAPER: u32 = 0xFFEE_DDCC;

#[test]
fn an_ellipse_is_symmetric_stays_inside_its_rectangle_and_leaves_the_corners() {
    let mut bm = Bitmap::new(12, 12, 0);
    bm.ellipse(&Rect::new(1, 1, 11, 11), &bm.bounds(), Some(PAPER), None);
    assert_eq!(
        bm.pixel(1, 1),
        Some(0),
        "the corner of the rectangle is outside the ellipse"
    );
    assert_eq!(bm.pixel(6, 6), Some(PAPER));
    assert_eq!(bm.pixel(0, 6), Some(0), "nothing outside the rectangle");
    assert_eq!(bm.pixel(11, 6), Some(0), "the right edge is excluded");
    for y in 0..12 {
        for x in 0..12 {
            // Mirrored about the rectangle's center (x + x' = 11, y + y' = 11).
            assert_eq!(
                bm.pixel(x, y),
                bm.pixel(11 - x, y),
                "left-right at ({x}, {y})"
            );
            assert_eq!(
                bm.pixel(x, y),
                bm.pixel(x, 11 - y),
                "top-bottom at ({x}, {y})"
            );
        }
    }
}

#[test]
fn an_ellipse_outline_is_a_ring_around_its_fill() {
    let mut bm = Bitmap::new(20, 20, 0);
    bm.ellipse(
        &Rect::new(0, 0, 20, 20),
        &bm.bounds(),
        Some(PAPER),
        Some((INK, 2)),
    );
    assert_eq!(bm.pixel(10, 10), Some(PAPER), "the inside is filled");
    assert_eq!(bm.pixel(10, 0), Some(INK), "the ring at the top");
    assert_eq!(bm.pixel(0, 10), Some(INK), "and the left");
    assert_eq!(bm.pixel(10, 3), Some(PAPER), "the ring is only 2 wide");
    // No fill: only the ring.
    let mut ring = Bitmap::new(20, 20, 0);
    ring.ellipse(
        &Rect::new(0, 0, 20, 20),
        &ring.bounds(),
        None,
        Some((INK, 1)),
    );
    assert_eq!(
        (ring.pixel(10, 10), ring.pixel(10, 0)),
        (Some(0), Some(INK))
    );
    // Clipped.
    let mut clipped = Bitmap::new(20, 20, 0);
    clipped.ellipse(
        &Rect::new(0, 0, 20, 20),
        &Rect::new(0, 0, 10, 20),
        Some(PAPER),
        None,
    );
    assert_eq!(
        (clipped.pixel(5, 10), clipped.pixel(15, 10)),
        (Some(PAPER), Some(0))
    );
    // Nothing to draw.
    clipped.ellipse(&Rect::new(5, 5, 5, 9), &clipped.bounds(), Some(INK), None);
}

#[test]
fn raster_operations_combine_source_destination_and_pattern() {
    let (d, s, p) = (0xFF0F_0F0F, 0xFF33_3333, 0xFF55_5555);
    assert_eq!(Rop::SrcCopy.apply(d, s, p), 0xFF33_3333);
    assert_eq!(Rop::SrcPaint.apply(d, s, p), 0xFF3F_3F3F);
    assert_eq!(Rop::SrcAnd.apply(d, s, p), 0xFF03_0303);
    assert_eq!(Rop::SrcInvert.apply(d, s, p), 0xFF3C_3C3C);
    assert_eq!(Rop::NotSrcCopy.apply(d, s, p), 0xFFCC_CCCC);
    assert_eq!(Rop::DstInvert.apply(d, s, p), 0xFFF0_F0F0);
    assert_eq!(Rop::PatCopy.apply(d, s, p), 0xFF55_5555);
    assert_eq!(Rop::PatInvert.apply(d, s, p), 0xFF5A_5A5A);
    assert_eq!(
        (Rop::Blackness.apply(d, s, p), Rop::Whiteness.apply(d, s, p)),
        (0xFF00_0000, 0xFFFF_FFFF)
    );
    assert_eq!(Rop::from_code(0x00CC_0020), Some(Rop::SrcCopy));
    assert_eq!(Rop::from_code(0x00FF_0062), Some(Rop::Whiteness));
    assert_eq!(Rop::from_code(0x1234_5678), None);
    assert!(Rop::SrcAnd.uses_source() && !Rop::PatCopy.uses_source());
}

#[test]
fn a_blit_copies_a_region_clipped_and_leaves_what_the_source_lacks() {
    let mut src = Bitmap::new(4, 4, 0);
    src.fill(&Rect::new(0, 0, 4, 4), &src.bounds(), PAPER);
    src.set_pixel(1, 1, &src.bounds(), INK);
    let mut dst = Bitmap::new(8, 8, 0xFF00_0000);
    // Copy the source's whole area to (2, 2), but only inside a narrower clip.
    dst.blit(
        &Rect::new(2, 2, 6, 6),
        &Rect::new(0, 0, 5, 8),
        &src,
        (0, 0),
        Rop::SrcCopy,
        0,
    );
    assert_eq!(dst.pixel(3, 3), Some(INK), "the source's (1, 1)");
    assert_eq!(dst.pixel(2, 2), Some(PAPER));
    assert_eq!(dst.pixel(5, 3), Some(0xFF00_0000), "outside the clip");
    // Asking for more than the source has: the rest stays.
    let mut big = Bitmap::new(8, 8, 0xFF00_0000);
    big.blit(
        &Rect::new(0, 0, 8, 8),
        &big.bounds(),
        &src,
        (0, 0),
        Rop::SrcCopy,
        0,
    );
    assert_eq!(
        (big.pixel(3, 3), big.pixel(4, 4)),
        (Some(PAPER), Some(0xFF00_0000))
    );
    // A source offset.
    let mut shifted = Bitmap::new(2, 2, 0);
    shifted.blit(
        &Rect::new(0, 0, 2, 2),
        &shifted.bounds(),
        &src,
        (1, 1),
        Rop::SrcCopy,
        0,
    );
    assert_eq!(shifted.pixel(0, 0), Some(INK));
    // A pattern operation needs no source.
    let mut pat = Bitmap::new(2, 2, 0);
    pat.blit(
        &Rect::new(0, 0, 2, 2),
        &pat.bounds(),
        &src,
        (100, 100),
        Rop::PatCopy,
        INK,
    );
    assert_eq!(pat.pixel(1, 1), Some(0xFF11_2233));
}

#[test]
fn a_packed_dib_is_decoded_in_each_depth_and_orientation() {
    // A 2x2 header; `bits` per pixel, `height` as given (negative: top-down).
    fn header(bits: u16, height: i32, colors: u32) -> Vec<u8> {
        let mut h = Vec::new();
        h.extend(40u32.to_le_bytes());
        h.extend(2i32.to_le_bytes());
        h.extend(height.to_le_bytes());
        h.extend(1u16.to_le_bytes());
        h.extend(bits.to_le_bytes());
        h.extend([0u8; 4]); // BI_RGB
        h.extend([0u8; 12]);
        h.extend(colors.to_le_bytes());
        h.extend([0u8; 4]);
        h
    }
    // 24 bits, bottom-up: the first row in the file is the bottom row. Rows
    // pad to 4 bytes (2 * 3 = 6, so 2 bytes of padding).
    let mut dib = header(24, 2, 0);
    dib.extend([255, 0, 0, 0, 255, 0, 0, 0]); // bottom: blue, green (B,G,R order)
    dib.extend([0, 0, 255, 255, 255, 255, 0, 0]); // top: red, white
    let bitmap = Bitmap::from_dib(&dib).expect("24-bit");
    assert_eq!((bitmap.width(), bitmap.height()), (2, 2));
    assert_eq!(bitmap.pixel(0, 0), Some(0xFFFF_0000), "top left is red");
    assert_eq!(bitmap.pixel(1, 0), Some(0xFFFF_FFFF));
    assert_eq!(bitmap.pixel(0, 1), Some(0xFF00_00FF), "bottom left is blue");
    assert_eq!(bitmap.pixel(1, 1), Some(0xFF00_FF00));
    // 8 bits with a two-entry table, top-down.
    let mut dib = header(8, -2, 2);
    dib.extend([0, 0, 0, 0, 10, 20, 30, 0]); // black, and B=10 G=20 R=30
    dib.extend([0, 1, 0, 0, 1, 0, 0, 0]);
    let bitmap = Bitmap::from_dib(&dib).expect("8-bit");
    assert_eq!(bitmap.pixel(0, 0), Some(0xFF00_0000));
    assert_eq!(bitmap.pixel(1, 0), Some(0xFF1E_140A));
    assert_eq!(bitmap.pixel(0, 1), Some(0xFF1E_140A));
    // 1 bit, two colors, most significant bit first.
    let mut dib = header(1, -2, 2);
    dib.extend([0, 0, 0, 0, 255, 255, 255, 0]);
    dib.extend([0b0100_0000, 0, 0, 0, 0b1000_0000, 0, 0, 0]);
    let bitmap = Bitmap::from_dib(&dib).expect("1-bit");
    assert_eq!(bitmap.pixel(0, 0), Some(0xFF00_0000));
    assert_eq!(bitmap.pixel(1, 0), Some(0xFFFF_FFFF));
    assert_eq!(bitmap.pixel(0, 1), Some(0xFFFF_FFFF));
    // Compressed, truncated and absurd headers are refused, not misread.
    let mut compressed = header(24, 2, 0);
    compressed[16] = 1;
    assert!(Bitmap::from_dib(&compressed).is_none());
    assert!(
        Bitmap::from_dib(&header(24, 2, 0)).is_none(),
        "no pixels at all"
    );
    assert!(Bitmap::from_dib(&[0u8; 8]).is_none());
}

#[test]
fn direct_32bpp_dib_normalization_matches_bitmap_decode() {
    for top_down in [false, true] {
        let height = if top_down { -2i32 } else { 2i32 };
        let mut header = Vec::new();
        header.extend(40u32.to_le_bytes());
        header.extend(2i32.to_le_bytes());
        header.extend(height.to_le_bytes());
        header.extend(1u16.to_le_bytes());
        header.extend(32u16.to_le_bytes());
        header.extend([0u8; 4]); // BI_RGB
        header.extend([0u8; 12]);
        header.extend(0u32.to_le_bytes());
        header.extend([0u8; 4]);
        let info = DibInfo::parse(&header).expect("valid 32-bit DIB");
        let raw = [0x0011_2233u32, 0x0044_5566, 0x0077_8899, 0x00aa_bbcc];
        let expected =
            Bitmap::from_32bpp_dib_words(&info, raw.to_vec()).expect("decoded 32-bit DIB");
        let mut actual = Bitmap::new(2, 2, 0);
        let raw_bytes = raw
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect::<Vec<_>>();
        actual.pixels_as_bytes_mut().copy_from_slice(&raw_bytes);
        actual.normalize_32bpp_dib_in_place(top_down);
        assert_eq!(actual, expected, "top_down={top_down}");
    }
}

mod region {
    use crate::{Bitmap, CombineMode, Rect, Region};

    fn pixels(r: &Region, w: i32, h: i32) -> String {
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| if r.contains(x, y) { '#' } else { '.' })
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_rectangle_is_one_band_and_an_empty_one_is_nothing() {
        let r = Region::from_rect(&Rect::new(2, 1, 6, 4));
        assert_eq!(r.bounds(), Rect::new(2, 1, 6, 4));
        assert!(r.contains(2, 1) && r.contains(5, 3));
        assert!(
            !r.contains(6, 1) && !r.contains(2, 4),
            "right and bottom are outside"
        );
        assert!(Region::from_rect(&Rect::new(3, 3, 3, 9)).is_empty());
        assert_eq!(Region::empty().bounds(), Rect::default());
    }

    #[test]
    fn combining_gives_the_set_operations_and_a_canonical_form() {
        let a = Region::from_rect(&Rect::new(0, 0, 6, 4));
        let b = Region::from_rect(&Rect::new(3, 2, 9, 6));
        assert_eq!(
            pixels(&a.combine(&b, CombineMode::And), 9, 6),
            ".........\n.........\n...###...\n...###...\n.........\n........."
        );
        let or = a.combine(&b, CombineMode::Or);
        assert_eq!(or.bounds(), Rect::new(0, 0, 9, 6));
        assert!(or.contains(0, 0) && or.contains(8, 5) && !or.contains(8, 0) && !or.contains(0, 5));
        // A minus B and A xor B.
        let diff = a.combine(&b, CombineMode::Diff);
        assert!(
            diff.contains(0, 3)
                && diff.contains(2, 3)
                && !diff.contains(3, 3)
                && diff.contains(5, 1)
        );
        let xor = a.combine(&b, CombineMode::Xor);
        assert!(xor.contains(0, 0) && xor.contains(8, 5) && !xor.contains(4, 3));
        // Structure is canonical: two ways to the same pixels are equal.
        let left = Region::from_rect(&Rect::new(0, 0, 3, 3));
        let right = Region::from_rect(&Rect::new(3, 0, 6, 3));
        assert_eq!(
            left.combine(&right, CombineMode::Or),
            Region::from_rect(&Rect::new(0, 0, 6, 3))
        );
        let top = Region::from_rect(&Rect::new(0, 0, 4, 2));
        let bottom = Region::from_rect(&Rect::new(0, 2, 4, 5));
        assert_eq!(
            top.combine(&bottom, CombineMode::Or),
            Region::from_rect(&Rect::new(0, 0, 4, 5))
        );
    }

    #[test]
    fn an_ellipse_is_symmetric_and_agrees_with_the_one_that_is_drawn() {
        let rect = Rect::new(1, 2, 12, 9);
        let e = Region::ellipse(&rect);
        assert_eq!(e.bounds(), Rect::new(1, 2, 12, 9).intersect(&e.bounds()));
        // The same pixels as `Bitmap::ellipse` fills.
        let mut bmp = Bitmap::new(14, 11, 0);
        bmp.ellipse(&rect, &Rect::sized(14, 11), Some(0xFF), None);
        for y in 0..11 {
            for x in 0..14 {
                assert_eq!(
                    e.contains(x, y),
                    bmp.pixel(x, y) == Some(0xFF),
                    "at {x},{y}"
                );
            }
        }
        // Mirror symmetry left to right.
        for y in 2..9 {
            for x in 1..12 {
                assert_eq!(
                    e.contains(x, y),
                    e.contains(12 + 1 - 1 - x, y),
                    "at {x},{y}"
                );
            }
        }
    }

    #[test]
    fn a_rounded_rectangle_loses_its_corners_and_keeps_its_middle() {
        let r = Region::rounded(&Rect::new(0, 0, 10, 8), 6, 6);
        assert!(!r.contains(0, 0) && !r.contains(9, 0) && !r.contains(0, 7) && !r.contains(9, 7));
        assert!(r.contains(5, 0) && r.contains(0, 4) && r.contains(9, 4) && r.contains(5, 7));
        // No rounding at all is the rectangle.
        assert_eq!(
            Region::rounded(&Rect::new(0, 0, 5, 5), 0, 0),
            Region::from_rect(&Rect::new(0, 0, 5, 5))
        );
    }

    #[test]
    fn a_polygon_is_filled_by_the_alternate_or_winding_rule() {
        // A right triangle.
        let t = Region::polygon(&[(0, 0), (8, 0), (0, 8)], false);
        assert!(t.contains(1, 1) && t.contains(6, 0) && !t.contains(7, 7) && !t.contains(6, 5));
        // A five-pointed star drawn as one path: its middle is filled by the
        // winding rule and left empty by the alternate one.
        let star = [(5, 0), (8, 9), (0, 3), (10, 3), (2, 9)];
        assert!(Region::polygon(&star, true).contains(5, 4));
        assert!(!Region::polygon(&star, false).contains(5, 4));
        assert!(
            Region::polygon(&[(0, 0), (5, 5)], false).is_empty(),
            "two points enclose nothing"
        );
    }

    #[test]
    fn offsetting_moves_the_shape_and_rects_lists_its_pieces() {
        let mut r = Region::from_rect(&Rect::new(0, 0, 3, 2))
            .combine(&Region::from_rect(&Rect::new(5, 0, 8, 2)), CombineMode::Or);
        r.offset(10, 20);
        assert_eq!(
            r.rects(),
            vec![Rect::new(10, 20, 13, 22), Rect::new(15, 20, 18, 22)]
        );
        assert!(
            r.intersects(&Rect::new(12, 21, 16, 30)) && !r.intersects(&Rect::new(13, 20, 15, 22))
        );
    }

    #[test]
    fn drawing_outside_a_region_is_undone() {
        let mut bmp = Bitmap::new(8, 4, 0xFF00_0000);
        let original = bmp.clone();
        bmp.fill(&Rect::sized(8, 4), &Rect::sized(8, 4), 0xFFFF_FFFF);
        let region = Region::from_rect(&Rect::new(2, 1, 5, 3));
        bmp.keep_inside(&original, &region);
        for y in 0..4 {
            for x in 0..8 {
                let want = if region.contains(x, y) {
                    0xFFFF_FFFF
                } else {
                    0xFF00_0000
                };
                assert_eq!(bmp.pixel(x, y), Some(want), "at {x},{y}");
            }
        }
    }
}

mod fonts {
    use crate::{layout, Bitmap, Font, LayoutFlags, Rect};

    #[test]
    fn a_font_is_made_to_the_size_asked_for() {
        // A character height of 13 (10 points at 96 dpi) is a cell of 16.
        let f = Font::create(-13, 0, 400, false, false, false, 0, "Tahoma");
        assert_eq!((f.height, f.advance), (16, 8));
        let m = f.metrics();
        assert_eq!(
            (m.height, m.ascent, m.descent, m.internal_leading),
            (16, 13, 3, 3)
        );
        assert_eq!(m.ave_char_width, 8);
        // A positive height is the cell, a width overrides the default, bold is a little wider.
        assert_eq!(
            Font::create(20, 0, 400, false, false, false, 0, "").height,
            20
        );
        assert_eq!(
            Font::create(-13, 6, 400, false, false, false, 0, "").advance,
            6
        );
        assert!(Font::create(-13, 0, 700, false, false, false, 0, "").advance > 8);
        assert_eq!(
            Font::create(0, 0, 400, false, false, false, 0, "").height,
            16,
            "the default"
        );
        assert_eq!(f.text_width("hello"), 40);
        // The stock system font uses a readable 16-pixel cell.
        let s = Font::stock();
        assert_eq!((s.height, s.advance, s.metrics().ascent), (16, 8, 13));
    }

    #[test]
    fn text_in_a_font_fills_its_cells_and_marks_its_decorations() {
        let clip = Rect::sized(64, 32);
        // A stretched font's glyph is inside its cell, and the cell's
        // background is drawn behind it.
        let f = Font::create(16, 0, 400, false, false, false, 0, "");
        let mut bmp = Bitmap::new(64, 32, 0xFF00_0000);
        bmp.text_in(&f, 4, 2, "H", &clip, 0xFFFF_FFFF, Some(0xFF11_2233));
        assert_eq!(
            bmp.pixel(6, 2),
            Some(0xFF11_2233),
            "between the H's bars is background"
        );
        assert_eq!(
            bmp.pixel(3, 2),
            Some(0xFF00_0000),
            "outside the cell is untouched"
        );
        let lit = (2..18)
            .flat_map(|y| (4..12).map(move |x| (x, y)))
            .filter(|&(x, y)| bmp.pixel(x, y) == Some(0xFFFF_FFFF))
            .count();
        assert!(lit > 10, "the glyph is drawn: {lit} pixels");
        // Doubling the height doubles the ink, and is deterministic.
        let mut again = Bitmap::new(64, 32, 0xFF00_0000);
        again.text_in(&f, 4, 2, "H", &clip, 0xFFFF_FFFF, Some(0xFF11_2233));
        assert_eq!(bmp.hash(), again.hash());
        // Underline and strike-out add a line under and through the text.
        let u = Font::create(16, 0, 400, false, true, true, 0, "");
        let mut lined = Bitmap::new(64, 32, 0xFF00_0000);
        lined.text_in(&u, 0, 0, " ", &clip, 0xFFFF_FFFF, None);
        assert_eq!(
            lined.pixel(0, u.ascent() + 1),
            Some(0xFFFF_FFFF),
            "underline"
        );
        assert_eq!(lined.pixel(0, 8), Some(0xFFFF_FFFF), "strike-out");
        // Bold puts down more ink than regular.
        let count = |font: &Font| {
            let mut b = Bitmap::new(64, 32, 0);
            b.text_in(font, 0, 0, "Hi", &clip, 0xFFFF_FFFF, None);
            (0..32)
                .flat_map(|y| (0..64).map(move |x| (x, y)))
                .filter(|&(x, y)| b.pixel(x, y) == Some(0xFFFF_FFFF))
                .count()
        };
        assert!(count(&Font::create(16, 0, 700, false, false, false, 0, "")) > count(&f));
    }

    fn texts(lines: &[crate::Line]) -> Vec<String> {
        lines.iter().map(|l| l.text.clone()).collect()
    }

    #[test]
    fn text_is_broken_into_lines_the_way_drawtext_does() {
        let f = Font::stock(); // 8 pixels a character
        let plain = LayoutFlags::default();
        assert_eq!(texts(&layout(&f, "one\ntwo", 0, plain)), ["one", "two"]);
        assert_eq!(
            texts(&layout(&f, "one\r\ntwo", 0, plain)),
            ["one", "two"],
            "a carriage return is nothing"
        );
        let single = LayoutFlags {
            single_line: true,
            ..plain
        };
        assert_eq!(
            texts(&layout(&f, "one\ntwo", 0, single)),
            ["one two"],
            "one line, the break a space"
        );
        // Word wrapping at 80 pixels: ten characters.
        let wrap = LayoutFlags {
            word_break: true,
            ..plain
        };
        assert_eq!(
            texts(&layout(&f, "the quick brown fox", 80, wrap)),
            ["the quick", "brown fox"]
        );
        assert_eq!(
            texts(&layout(&f, "abcdefghijklmnop", 80, wrap)),
            ["abcdefghij", "klmnop"],
            "a long word is broken"
        );
        assert_eq!(layout(&f, "ab", 80, wrap)[0].width, 16);
        // Prefixes: &x underlines x, && is an ampersand, none of it with no_prefix.
        let lines = layout(&f, "&File && more", 0, plain);
        assert_eq!(lines[0].text, "File & more");
        assert_eq!(lines[0].mnemonic, Some(0));
        let raw = layout(
            &f,
            "&File",
            0,
            LayoutFlags {
                no_prefix: true,
                ..plain
            },
        );
        assert_eq!((raw[0].text.as_str(), raw[0].mnemonic), ("&File", None));
        // Tabs, and an ellipsis for what does not fit.
        let tabs = LayoutFlags {
            expand_tabs: true,
            ..plain
        };
        assert_eq!(layout(&f, "a\tb", 0, tabs)[0].text, "a       b");
        let ell = LayoutFlags {
            end_ellipsis: true,
            ..plain
        };
        assert_eq!(
            layout(&f, "abcdefghijklmnop", 80, ell)[0].text,
            "abcdefg..."
        );
    }
}

mod shapes {
    use crate::{arc_points, ArcKind, Bitmap, Rect, Rop};

    const INK: u32 = 0xFFFF_FFFF;
    const PAPER: u32 = 0xFF00_0000;

    fn canvas(w: u32, h: u32) -> (Bitmap, Rect) {
        (Bitmap::new(w, h, PAPER), Rect::sized(w as i32, h as i32))
    }

    fn lit(b: &Bitmap) -> usize {
        (0..b.height() as i32)
            .flat_map(|y| (0..b.width() as i32).map(move |x| (x, y)))
            .filter(|&(x, y)| b.pixel(x, y) == Some(INK))
            .count()
    }

    #[test]
    fn a_filled_polygon_and_its_outline_are_drawn() {
        let (mut b, clip) = canvas(20, 20);
        b.polygon(&[(2, 2), (16, 2), (2, 16)], &clip, Some(INK), None, false);
        assert_eq!(b.pixel(4, 4), Some(INK));
        assert_eq!(b.pixel(15, 15), Some(PAPER), "outside the triangle");
        let (mut o, clip) = canvas(20, 20);
        o.polygon(
            &[(2, 2), (16, 2), (2, 16)],
            &clip,
            None,
            Some((INK, 1)),
            false,
        );
        assert_eq!(o.pixel(8, 2), Some(INK), "the top edge");
        assert_eq!(o.pixel(4, 4), Some(PAPER), "not filled");
        assert_eq!(
            o.pixel(2, 10),
            Some(INK),
            "the left edge, closing back to the first point"
        );
    }

    #[test]
    fn a_polyline_includes_its_last_point_and_can_close() {
        let (mut b, clip) = canvas(12, 12);
        b.polyline(&[(1, 1), (8, 1), (8, 8)], false, &clip, INK, 1);
        assert_eq!(b.pixel(8, 8), Some(INK));
        assert_eq!(b.pixel(1, 8), Some(PAPER), "not closed");
        let (mut c, clip) = canvas(12, 12);
        c.polyline(&[(1, 1), (8, 1), (8, 8)], true, &clip, INK, 1);
        assert_eq!(c.pixel(4, 4), Some(INK), "the closing diagonal");
    }

    #[test]
    fn a_rounded_rectangle_has_its_corners_cut_and_a_ring_of_its_own() {
        let (mut b, clip) = canvas(24, 20);
        b.round_rect(&Rect::new(1, 1, 21, 17), 8, 8, &clip, Some(INK), None);
        assert_eq!(b.pixel(1, 1), Some(PAPER), "the corner is rounded off");
        assert_eq!(b.pixel(10, 8), Some(INK));
        assert_eq!(b.pixel(10, 1), Some(INK), "the top edge's middle");
        let (mut o, clip) = canvas(24, 20);
        o.round_rect(&Rect::new(1, 1, 21, 17), 8, 8, &clip, None, Some((INK, 1)));
        assert_eq!(o.pixel(10, 1), Some(INK));
        assert_eq!(o.pixel(10, 8), Some(PAPER), "hollow");
    }

    #[test]
    fn arcs_run_counterclockwise_between_the_rays_and_a_full_ellipse_when_they_meet() {
        let rect = Rect::new(0, 0, 20, 20);
        // From the right (3 o'clock) to the top (12 o'clock): the upper right quarter.
        let q = arc_points(&rect, (20, 10), (10, 0));
        assert_eq!(
            q.first(),
            Some(&(19, 10)),
            "the rightmost pixel of the ellipse"
        );
        assert_eq!(q.last(), Some(&(10, 0)));
        assert!(
            q.iter().all(|&(x, y)| x >= 10 && y <= 10),
            "in the upper right: {q:?}"
        );
        // The same two points make a whole ellipse: points in every quadrant.
        let all = arc_points(&rect, (20, 10), (20, 10));
        assert!(
            all.iter().any(|&(x, y)| x < 10 && y > 10)
                && all.iter().any(|&(x, y)| x > 10 && y < 10)
        );
        assert!(arc_points(&Rect::new(0, 0, 0, 5), (0, 0), (1, 1)).is_empty());
        // Drawn: a quarter arc is a curve, a pie of it is filled.
        let (mut a, clip) = canvas(24, 24);
        a.arc(
            &Rect::new(2, 2, 22, 22),
            (22, 12),
            (12, 2),
            ArcKind::Arc,
            &clip,
            None,
            Some((INK, 1)),
        );
        assert_eq!(a.pixel(21, 12), Some(INK));
        assert_eq!(
            a.pixel(12, 12),
            Some(PAPER),
            "the middle is not touched by an arc"
        );
        assert_eq!(
            a.pixel(5, 18),
            Some(PAPER),
            "and the other side is not drawn"
        );
        let (mut p, clip) = canvas(24, 24);
        p.arc(
            &Rect::new(2, 2, 22, 22),
            (22, 12),
            (12, 2),
            ArcKind::Pie,
            &clip,
            Some(INK),
            Some((INK, 1)),
        );
        assert_eq!(p.pixel(16, 8), Some(INK), "the pie's inside");
        assert_eq!(p.pixel(6, 16), Some(PAPER));
        let (mut c, clip) = canvas(24, 24);
        c.arc(
            &Rect::new(2, 2, 22, 22),
            (22, 12),
            (12, 2),
            ArcKind::Chord,
            &clip,
            Some(INK),
            None,
        );
        assert!(
            lit(&c) > 0 && lit(&c) < lit(&p),
            "a chord has less inside than a pie"
        );
    }

    #[test]
    fn stretching_picks_the_nearest_pixel_and_mirrors_on_opposite_signs() {
        let mut src = Bitmap::new(2, 2, PAPER);
        src.fill(&Rect::new(0, 0, 1, 1), &Rect::sized(2, 2), 0xFF11_1111);
        src.fill(&Rect::new(1, 0, 2, 1), &Rect::sized(2, 2), 0xFF22_2222);
        src.fill(&Rect::new(0, 1, 1, 2), &Rect::sized(2, 2), 0xFF33_3333);
        src.fill(&Rect::new(1, 1, 2, 2), &Rect::sized(2, 2), 0xFF44_4444);
        let (mut b, clip) = canvas(8, 8);
        // Doubled to 4 by 4: each pixel becomes a 2 by 2 block.
        b.stretch_blit((0, 0, 4, 4), &clip, &src, (0, 0, 2, 2), Rop::SrcCopy, 0);
        assert_eq!(
            (b.pixel(0, 0), b.pixel(1, 1)),
            (Some(0xFF11_1111), Some(0xFF11_1111))
        );
        assert_eq!(
            (b.pixel(2, 0), b.pixel(3, 1)),
            (Some(0xFF22_2222), Some(0xFF22_2222))
        );
        assert_eq!(
            (b.pixel(0, 2), b.pixel(3, 3)),
            (Some(0xFF33_3333), Some(0xFF44_4444))
        );
        assert_eq!(b.pixel(4, 4), Some(PAPER), "nothing beyond the destination");
        // Mirrored left to right (a negative source width).
        let (mut m, clip) = canvas(8, 8);
        m.stretch_blit((0, 0, 2, 2), &clip, &src, (2, 0, -2, 2), Rop::SrcCopy, 0);
        assert_eq!(
            (m.pixel(0, 0), m.pixel(1, 0)),
            (Some(0xFF22_2222), Some(0xFF11_1111))
        );
        // Shrunk: four pixels to one takes the middle of them.
        let (mut s, clip) = canvas(8, 8);
        s.stretch_blit((0, 0, 1, 1), &clip, &src, (0, 0, 2, 2), Rop::SrcCopy, 0);
        assert!(s.pixel(0, 0).is_some_and(|p| p != PAPER));
        // A raster operation applies: SRCINVERT twice restores.
        let (mut x, clip) = canvas(4, 4);
        x.stretch_blit((0, 0, 4, 4), &clip, &src, (0, 0, 2, 2), Rop::SrcInvert, 0);
        x.stretch_blit((0, 0, 4, 4), &clip, &src, (0, 0, 2, 2), Rop::SrcInvert, 0);
        assert_eq!(x.pixel(1, 1), Some(PAPER));
    }
}

#[test]
fn dib_rows_decode_and_encode_in_both_orders_and_in_pieces() {
    use crate::DibInfo;
    let header = |bits: u16, height: i32| {
        let mut h = Vec::new();
        h.extend(40u32.to_le_bytes());
        h.extend(3i32.to_le_bytes());
        h.extend(height.to_le_bytes());
        h.extend(1u16.to_le_bytes());
        h.extend(bits.to_le_bytes());
        h.extend([0u8; 24]);
        h
    };
    let info = DibInfo::parse(&header(24, 2)).expect("a header");
    assert_eq!(
        (info.width, info.height, info.bits, info.top_down),
        (3, 2, 24, false)
    );
    assert_eq!(info.stride(), 12, "three 3-byte pixels, padded to 4");
    assert_eq!((info.palette_len(), info.bits_offset()), (0, 40));
    assert!(DibInfo::parse(&header(24, -2)).unwrap().top_down);
    assert_eq!(DibInfo::parse(&header(8, 2)).unwrap().palette_len(), 256);
    assert!(DibInfo::parse(&header(7, 2)).is_none() && DibInfo::parse(&[0u8; 10]).is_none());
    // A 2 by 3 bitmap, encoded bottom-up and read back, whole and in two pieces.
    let mut bmp = Bitmap::new(3, 2, 0);
    for (i, c) in [
        0xFF10_2030u32,
        0xFF40_5060,
        0xFF70_8090,
        0xFFA0_B0C0,
        0xFFD0_E0F0,
        0xFF01_0203,
    ]
    .iter()
    .enumerate()
    {
        bmp.fill(
            &Rect::new(
                i as i32 % 3,
                i as i32 / 3,
                i as i32 % 3 + 1,
                i as i32 / 3 + 1,
            ),
            &Rect::sized(3, 2),
            *c,
        );
    }
    let bytes = bmp.encode_dib_lines(&info, 0, 2).expect("encoded");
    assert_eq!(
        &bytes[..3],
        &[0xC0, 0xB0, 0xA0],
        "the first scan line is the bottom row: BGR of 0xA0B0C0"
    );
    assert_eq!(Bitmap::decode_dib(&info, &[], &bytes), Some(bmp.clone()));
    let top = Bitmap::decode_dib_lines(&info, &[], &bytes, 1, 1).unwrap();
    assert_eq!(
        top.pixel(0, 0),
        bmp.pixel(0, 0),
        "scan line 1 is the top row"
    );
    // Top-down is the other way round, and 32 bits works the same.
    let down = DibInfo::parse(&header(32, -2)).unwrap();
    let bytes = bmp.encode_dib_lines(&down, 0, 2).unwrap();
    assert_eq!(
        &bytes[..4],
        &[0x30, 0x20, 0x10, 0],
        "the first scan line is the top row"
    );
    assert_eq!(Bitmap::decode_dib(&down, &[], &bytes), Some(bmp));
    assert!(
        Bitmap::decode_dib(&down, &[], &bytes[..10]).is_none(),
        "short data"
    );
    assert!(
        Bitmap::new(3, 2, 0)
            .encode_dib_lines(&DibInfo::parse(&header(8, 2)).unwrap(), 0, 2)
            .is_none(),
        "no palette encoding"
    );
}

mod brushes {
    use crate::{hatch_image, Bitmap, Rect, HS_BDIAGONAL, HS_CROSS, HS_FDIAGONAL, HS_HORIZONTAL};

    const MARK: u32 = 0x0100_0000;

    #[test]
    fn hatches_are_eight_pixels_apart_with_a_transparent_background() {
        let h = hatch_image(HS_HORIZONTAL, 0x00FF_0000).expect("a style");
        assert_eq!((h.width(), h.height()), (8, 8));
        assert_eq!(h.pixel(0, 4), Some(0xFFFF_0000));
        assert_eq!(h.pixel(3, 4), Some(0xFFFF_0000));
        assert_eq!(
            h.pixel(3, 3).map(|p| p >> 24),
            Some(0),
            "the rest is transparent"
        );
        let f = hatch_image(HS_FDIAGONAL, 0).unwrap();
        assert!(
            (0..8).all(|i| f.pixel(i, i) == Some(0xFF00_0000)),
            "a line down and to the right"
        );
        let b = hatch_image(HS_BDIAGONAL, 0).unwrap();
        assert!(
            (0..8).all(|i| b.pixel(7 - i, i) == Some(0xFF00_0000)),
            "and one up and to the right"
        );
        let c = hatch_image(HS_CROSS, 0).unwrap();
        assert_eq!(
            (c.pixel(4, 0), c.pixel(0, 4), c.pixel(0, 0).map(|p| p >> 24)),
            (Some(0xFF00_0000), Some(0xFF00_0000), Some(0))
        );
        assert!(hatch_image(6, 0).is_none());
    }

    #[test]
    fn a_pattern_tiles_from_its_origin_over_what_the_mask_marks() {
        let mut tile = Bitmap::new(2, 2, 0);
        tile.fill(&Rect::new(0, 0, 1, 1), &Rect::sized(2, 2), 0xFF11_1111);
        tile.fill(&Rect::new(1, 1, 2, 2), &Rect::sized(2, 2), 0xFF22_2222);
        let mut mask = Bitmap::new(6, 4, 0);
        mask.fill(&Rect::new(1, 1, 5, 3), &Rect::sized(6, 4), MARK);
        let mut bmp = Bitmap::new(6, 4, 0xFFAA_AAAA);
        bmp.paint_pattern(
            &mask,
            MARK,
            &tile,
            (0, 0),
            Some(0xFF99_9999),
            &Rect::sized(6, 4),
        );
        assert_eq!(bmp.pixel(0, 0), Some(0xFFAA_AAAA), "outside the mask");
        assert_eq!(
            bmp.pixel(2, 2),
            Some(0xFF11_1111),
            "(2,2) is the tile's (0,0)"
        );
        assert_eq!(
            bmp.pixel(3, 2),
            Some(0xFF99_9999),
            "a transparent pixel shows the background"
        );
        assert_eq!(
            bmp.pixel(3, 1),
            Some(0xFF22_2222),
            "(3,1) is the tile's (1,1)"
        );
        // Moving the origin moves the pattern; no background leaves the pixel alone.
        let mut moved = Bitmap::new(6, 4, 0xFFAA_AAAA);
        moved.paint_pattern(&mask, MARK, &tile, (1, 0), None, &Rect::sized(6, 4));
        assert_eq!(moved.pixel(3, 2), Some(0xFF11_1111));
        assert_eq!(
            moved.pixel(2, 2),
            Some(0xFFAA_AAAA),
            "no background: untouched"
        );
    }

    #[test]
    fn a_dashed_line_alternates_and_carries_its_pattern_across_segments() {
        let clip = Rect::sized(40, 4);
        let mut b = Bitmap::new(40, 4, 0);
        let mut phase = 0;
        // 3 on, 2 off.
        b.dashed_line((0, 1), (10, 1), &clip, 0xFFFF_FFFF, 1, &[3, 2], &mut phase);
        let row: String = (0..10)
            .map(|x| {
                if b.pixel(x, 1) == Some(0xFFFF_FFFF) {
                    '#'
                } else {
                    '.'
                }
            })
            .collect();
        assert_eq!(row, "###..###..");
        assert_eq!(phase, 10);
        // A second segment carries on where the pattern was.
        let mut c = Bitmap::new(40, 4, 0);
        let mut phase = 0;
        c.dashed_line((0, 1), (4, 1), &clip, 0xFFFF_FFFF, 1, &[3, 2], &mut phase);
        c.dashed_line((4, 1), (10, 1), &clip, 0xFFFF_FFFF, 1, &[3, 2], &mut phase);
        let row: String = (0..10)
            .map(|x| {
                if c.pixel(x, 1) == Some(0xFFFF_FFFF) {
                    '#'
                } else {
                    '.'
                }
            })
            .collect();
        assert_eq!(row, "###..###..");
        // No pattern is a solid line.
        let mut d = Bitmap::new(40, 4, 0);
        d.dashed_line((0, 1), (5, 1), &clip, 0xFFFF_FFFF, 1, &[], &mut 0);
        assert!((0..5).all(|x| d.pixel(x, 1) == Some(0xFFFF_FFFF)));
    }
}
