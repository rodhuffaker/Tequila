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
