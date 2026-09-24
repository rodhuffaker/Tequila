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
