use super::*;

fn class(name: &str) -> Class {
    Class {
        name: name.to_string(),
        wndproc: 0x1000,
        window_extra: 16,
        ..Class::default()
    }
}

fn spec(class: ClassKey<'_>, parent: u64) -> WindowSpec<'_> {
    WindowSpec {
        class,
        style: 0,
        ex_style: 0,
        rect: Rect::default(),
        parent,
        id: 0,
        instance: 0,
    }
}

fn message(hwnd: u64, number: u32) -> Message {
    Message {
        hwnd,
        message: number,
        wparam: 0,
        lparam: 0,
        time: 0,
    }
}

#[test]
fn classes_are_unique_case_insensitively_and_found_by_name_or_atom() {
    let mut ws = WindowSystem::new();
    let atom = ws.register_class(class("Main")).unwrap();
    assert!(atom >= 0xC000);
    assert_eq!(
        ws.register_class(class("MAIN")),
        Err(WindowError::ClassExists)
    );
    assert_eq!(ws.class(&ClassKey::Name("main")).unwrap().atom, atom);
    assert_eq!(ws.class(&ClassKey::Atom(atom)).unwrap().name, "Main");
}

#[test]
fn a_class_with_windows_cannot_be_unregistered() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let hwnd = ws.create_window(spec(ClassKey::Name("C"), 0), 1).unwrap();
    assert_eq!(
        ws.unregister_class(&ClassKey::Name("c")),
        Err(WindowError::ClassHasWindows)
    );
    ws.remove_window(hwnd);
    assert_eq!(ws.unregister_class(&ClassKey::Name("c")), Ok(()));
    assert_eq!(
        ws.unregister_class(&ClassKey::Name("c")),
        Err(WindowError::ClassNotFound)
    );
}

#[test]
fn windows_start_from_their_class_and_need_a_live_parent() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    assert_eq!(
        ws.create_window(spec(ClassKey::Name("nope"), 0), 1),
        Err(WindowError::ClassNotFound)
    );
    assert_eq!(
        ws.create_window(spec(ClassKey::Name("C"), 0x9999), 1),
        Err(WindowError::InvalidWindow)
    );
    let hwnd = ws.create_window(spec(ClassKey::Name("C"), 0), 7).unwrap();
    let w = ws.window(hwnd).unwrap();
    assert_eq!((w.wndproc, w.thread, w.extra.len()), (0x1000, 7, 16));
}

#[test]
fn extra_bytes_are_read_and_written_in_place_within_bounds() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let hwnd = ws.create_window(spec(ClassKey::Name("C"), 0), 1).unwrap();
    let w = ws.window_mut(hwnd).unwrap();
    assert_eq!(w.extra_set(8, 8, 0x1122_3344_5566_7788), Some(0));
    assert_eq!(w.extra_get(8, 8), Some(0x1122_3344_5566_7788));
    assert_eq!(w.extra_get(8, 4), Some(0x5566_7788));
    assert_eq!(w.extra_get(9, 8), None, "one byte past the end");
    assert_eq!(w.extra_set(16, 4, 1), None);
}

#[test]
fn a_subtree_lists_parents_before_children_in_creation_order() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let top = ws.create_window(spec(ClassKey::Name("C"), 0), 1).unwrap();
    let a = ws.create_window(spec(ClassKey::Name("C"), top), 1).unwrap();
    let b = ws.create_window(spec(ClassKey::Name("C"), top), 1).unwrap();
    let a1 = ws.create_window(spec(ClassKey::Name("C"), a), 1).unwrap();
    assert_eq!(ws.subtree(top), vec![top, a, a1, b]);
    assert_eq!(ws.subtree(0x9999), Vec::<u64>::new());
}

#[test]
fn messages_come_out_in_order_through_the_filter_and_quit_comes_last() {
    let mut ws = WindowSystem::new();
    ws.post(1, message(0x10, 0x400));
    ws.post(1, message(0x20, 0x401));
    ws.post(1, message(0, 0x402));
    ws.post_quit(1, 5);

    let only_20 = Filter {
        window: WindowFilter::Window(0x20),
        ..Filter::ALL
    };
    assert_eq!(
        ws.next(1, &only_20, true),
        Some(Next::Message(message(0x20, 0x401)))
    );
    let thread_only = Filter {
        window: WindowFilter::ThreadOnly,
        ..Filter::ALL
    };
    assert_eq!(
        ws.next(1, &thread_only, false),
        Some(Next::Message(message(0, 0x402))),
        "not removed"
    );
    let range = Filter {
        min: 0x402,
        max: 0x402,
        ..Filter::ALL
    };
    assert_eq!(
        ws.next(1, &range, true),
        Some(Next::Message(message(0, 0x402)))
    );
    // Quit ignores the filter, but only once nothing it accepts is left.
    assert_eq!(ws.next(1, &only_20, true), Some(Next::Quit(5)));
    assert_eq!(
        ws.next(1, &Filter::ALL, true),
        Some(Next::Message(message(0x10, 0x400)))
    );
    assert_eq!(ws.next(1, &Filter::ALL, true), None);
    assert_eq!(ws.next(2, &Filter::ALL, true), None, "no queue at all");
}

#[test]
fn a_removed_windows_posted_messages_are_discarded() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let hwnd = ws.create_window(spec(ClassKey::Name("C"), 0), 1).unwrap();
    ws.post(1, message(hwnd, 0x400));
    ws.post(1, message(0, 0x401));
    ws.remove_window(hwnd);
    assert_eq!(
        ws.next(1, &Filter::ALL, true),
        Some(Next::Message(message(0, 0x401)))
    );
    assert!(!ws.is_window(hwnd));
}
