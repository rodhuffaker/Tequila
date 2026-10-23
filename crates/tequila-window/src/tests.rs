use super::*;
use tequila_gdi::Rect;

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
        style: if parent == 0 { 0 } else { metrics::WS_CHILD },
        ex_style: 0,
        placement: Placement::default(),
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
        pt: (0, 0),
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
        ws.next(1, &only_20, true, 0),
        Some(Next::Message(message(0x20, 0x401)))
    );
    let thread_only = Filter {
        window: WindowFilter::ThreadOnly,
        ..Filter::ALL
    };
    assert_eq!(
        ws.next(1, &thread_only, false, 0),
        Some(Next::Message(message(0, 0x402))),
        "not removed"
    );
    let range = Filter {
        min: 0x402,
        max: 0x402,
        ..Filter::ALL
    };
    assert_eq!(
        ws.next(1, &range, true, 0),
        Some(Next::Message(message(0, 0x402)))
    );
    // Quit ignores the filter, but only once nothing it accepts is left.
    assert_eq!(ws.next(1, &only_20, true, 0), Some(Next::Quit(5)));
    assert_eq!(
        ws.next(1, &Filter::ALL, true, 0),
        Some(Next::Message(message(0x10, 0x400)))
    );
    assert_eq!(ws.next(1, &Filter::ALL, true, 0), None);
    assert_eq!(ws.next(2, &Filter::ALL, true, 0), None, "no queue at all");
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
        ws.next(1, &Filter::ALL, true, 0),
        Some(Next::Message(message(0, 0x401)))
    );
    assert!(!ws.is_window(hwnd));
}

fn sent(hwnd: u64, from: u32, wants_reply: bool) -> Sent {
    Sent {
        id: 0,
        hwnd,
        message: 0x400,
        wparam: 0,
        lparam: 0,
        from,
        wide: false,
        wants_reply,
    }
}

#[test]
fn a_sent_message_is_answered_once_whether_early_or_at_the_end() {
    let mut ws = WindowSystem::new();
    ws.ensure_queue(2);
    assert_eq!(
        ws.send_to(9, sent(0x10, 1, true)),
        None,
        "no queue, no send"
    );
    let id = ws.send_to(2, sent(0x10, 1, true)).unwrap();
    assert!(ws.has_sent(2) && !ws.in_send(2));
    assert_eq!(ws.take_reply(id), None, "not answered yet");

    let s = ws.take_sent(2).unwrap();
    assert_eq!((s.id, s.from), (id, 1));
    assert!(ws.in_send(2) && !ws.has_sent(2));
    assert!(ws.reply_early(2, 7));
    assert!(!ws.reply_early(2, 8), "only once");
    ws.finish_sent(2, 99);
    assert!(!ws.in_send(2));
    assert_eq!(ws.take_reply(id), Some(7), "the early answer stands");
    assert_eq!(ws.take_reply(id), None, "collected once");
}

#[test]
fn an_abandoned_send_is_withdrawn_and_its_late_answer_dropped() {
    let mut ws = WindowSystem::new();
    ws.ensure_queue(2);
    let waiting = ws.send_to(2, sent(0x10, 1, true)).unwrap();
    ws.abandon(waiting);
    assert!(!ws.has_sent(2), "withdrawn before anyone ran it");

    let running = ws.send_to(2, sent(0x10, 1, true)).unwrap();
    ws.take_sent(2).unwrap();
    ws.abandon(running);
    ws.finish_sent(2, 5);
    assert_eq!(ws.take_reply(running), None);
}

#[test]
fn a_notification_needs_no_answer() {
    let mut ws = WindowSystem::new();
    ws.ensure_queue(2);
    let id = ws.send_to(2, sent(0x10, 1, false)).unwrap();
    ws.take_sent(2).unwrap();
    assert!(!ws.reply_early(2, 1));
    ws.finish_sent(2, 1);
    assert_eq!(ws.take_reply(id), None);
}

#[test]
fn a_threads_end_answers_its_senders_and_destroys_its_windows() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let mine = ws.create_window(spec(ClassKey::Name("C"), 0), 2).unwrap();
    let child = ws
        .create_window(spec(ClassKey::Name("C"), mine), 2)
        .unwrap();
    let other = ws.create_window(spec(ClassKey::Name("C"), 0), 3).unwrap();
    let running = ws.send_to(2, sent(mine, 1, true)).unwrap();
    let waiting = ws.send_to(2, sent(mine, 1, true)).unwrap();
    ws.take_sent(2).unwrap(); // `running` is taken; `waiting` still waits
    let destroyed = ws.thread_exited(2);
    assert_eq!(destroyed, vec![child, mine]);
    assert!(!ws.is_window(mine) && ws.is_window(other));
    assert_eq!(ws.take_reply(waiting), Some(0));
    assert_eq!(ws.take_reply(running), Some(0));
    assert!(!ws.has_queue(2));
}

#[test]
fn input_is_new_until_the_thread_looks() {
    let mut ws = WindowSystem::new();
    ws.ensure_queue(1);
    assert!(!ws.has_input(1, false, 0) && !ws.has_input(1, true, 0));
    ws.post(1, message(0, 0x400));
    assert!(ws.has_input(1, true, 0));
    ws.next(1, &Filter::ALL, false, 0); // looked, but left it there
    assert!(ws.has_input(1, false, 0) && !ws.has_input(1, true, 0));
    ws.post_quit(1, 0);
    assert!(ws.has_input(1, true, 0));
    ws.mark_seen(1);
    assert!(!ws.has_input(1, true, 0));
}

#[test]
fn a_waiting_sent_message_is_new_input_until_it_runs() {
    let mut ws = WindowSystem::new();
    ws.ensure_queue(2);
    ws.send_to(2, sent(0x10, 1, true)).unwrap();
    assert!(ws.has_input(2, true, 0));
    ws.mark_seen(2);
    assert!(ws.has_input(2, true, 0), "looking does not run it");
    ws.take_sent(2).unwrap();
    ws.finish_sent(2, 0);
    assert!(!ws.has_input(2, true, 0));
}

fn placed(
    class: ClassKey<'_>,
    style: u32,
    parent: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> WindowSpec<'_> {
    WindowSpec {
        style,
        placement: Placement {
            x,
            y,
            width: w,
            height: h,
        },
        ..spec(class, parent)
    }
}

const OVERLAPPEDWINDOW: u32 = 0x00CF_0000;

#[test]
fn an_overlapped_window_has_a_caption_and_frame_around_its_client_area() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let h = ws
        .create_window(
            placed(ClassKey::Name("C"), OVERLAPPEDWINDOW, 0, 100, 50, 300, 200),
            1,
        )
        .unwrap();
    // Sizing frame 8 on every side, caption 23 on top.
    assert_eq!(ws.client_rect(h), Some(Rect::new(0, 0, 284, 161)));
    assert_eq!(ws.client_origin(h), Some((108, 81)));
    assert_eq!(ws.window_rect(h), Some(Rect::new(100, 50, 400, 250)));
    // Plain WS_OVERLAPPED still gets a caption, and with it WS_CAPTION's
    // dialog frame: 3 on each side, 3 + 23 on top.
    let bare = ws
        .create_window(placed(ClassKey::Name("C"), 0, 0, 0, 0, 100, 100), 1)
        .unwrap();
    assert_eq!(ws.client_rect(bare), Some(Rect::new(0, 0, 94, 71)));
}

#[test]
fn cw_usedefault_places_overlapped_windows_but_zeroes_children() {
    let mut ws = WindowSystem::new();
    ws.set_screen(800, 600);
    ws.register_class(class("C")).unwrap();
    let d = CW_USEDEFAULT;
    let a = ws
        .create_window(placed(ClassKey::Name("C"), 0, 0, d, 0, d, 0), 1)
        .unwrap();
    let b = ws
        .create_window(placed(ClassKey::Name("C"), 0, 0, d, 0, d, 0), 1)
        .unwrap();
    assert_eq!(ws.window_rect(a), Some(Rect::new(26, 26, 626, 476)));
    assert_eq!(ws.window_rect(b).unwrap().left, 52, "cascaded");
    let child = ws
        .create_window(
            placed(ClassKey::Name("C"), metrics::WS_CHILD, a, d, 0, d, 0),
            1,
        )
        .unwrap();
    assert_eq!(ws.client_rect(child), Some(Rect::default()));
}

#[test]
fn children_sit_inside_their_parents_client_area() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let top = ws
        .create_window(
            placed(ClassKey::Name("C"), OVERLAPPEDWINDOW, 0, 100, 50, 300, 200),
            1,
        )
        .unwrap();
    let child = ws
        .create_window(
            placed(
                ClassKey::Name("C"),
                metrics::WS_CHILD | metrics::WS_BORDER,
                top,
                10,
                20,
                50,
                40,
            ),
            1,
        )
        .unwrap();
    assert_eq!(ws.top_level(child), Some(top));
    assert_eq!(
        ws.offset_in_top_level(child),
        Some((11, 21)),
        "plus its 1-pixel border"
    );
    assert_eq!(ws.window_rect(child), Some(Rect::new(118, 101, 168, 141)));
}

#[test]
fn only_visible_invalid_windows_get_wm_paint_and_only_after_posted_messages() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let h = ws
        .create_window(
            placed(ClassKey::Name("C"), metrics::WS_POPUP, 0, 0, 0, 10, 10),
            1,
        )
        .unwrap();
    ws.invalidate(h, None, true, true);
    assert_eq!(
        ws.next(1, &Filter::ALL, true, 0),
        None,
        "hidden: no WM_PAINT"
    );
    ws.set_visible(h, true);
    ws.post(1, message(h, 0x400));
    assert_eq!(
        ws.next(1, &Filter::ALL, true, 0),
        Some(Next::Message(message(h, 0x400)))
    );
    assert_eq!(ws.next(1, &Filter::ALL, true, 0), Some(Next::Paint(h)));
    assert_eq!(
        ws.next(1, &Filter::ALL, true, 0),
        Some(Next::Paint(h)),
        "until validated"
    );
    let above_paint = Filter {
        min: 0x10,
        max: 0x20,
        ..Filter::ALL
    };
    assert_eq!(
        ws.next(1, &above_paint, true, 0),
        None,
        "the range filter applies"
    );
    assert!(ws.window(h).unwrap().erase);
    ws.validate(h, None);
    assert_eq!(ws.next(1, &Filter::ALL, true, 0), None);
    assert!(!ws.has_input(1, false, 0));
}

#[test]
fn invalidating_a_parent_reaches_its_children_unless_it_clips_them() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let popup = metrics::WS_POPUP | metrics::WS_VISIBLE;
    let child_style = metrics::WS_CHILD | metrics::WS_VISIBLE;
    let top = ws
        .create_window(placed(ClassKey::Name("C"), popup, 0, 0, 0, 100, 100), 1)
        .unwrap();
    let kid = ws
        .create_window(
            placed(ClassKey::Name("C"), child_style, top, 50, 50, 20, 20),
            1,
        )
        .unwrap();
    // Being created WS_VISIBLE already invalidated it fully; start clean so
    // the clipped invalidation below is the only thing under test.
    ws.validate(kid, None);
    ws.invalidate(top, Some(Rect::new(0, 0, 55, 55)), false, true);
    assert_eq!(ws.window(kid).unwrap().update, Rect::new(0, 0, 5, 5));
    ws.validate(kid, None);
    ws.window_mut(top).unwrap().style |= metrics::WS_CLIPCHILDREN;
    ws.invalidate(top, None, false, true);
    assert!(ws.window(kid).unwrap().update.is_empty());
    // A partial validation that does not cover the (bounding) region keeps it.
    ws.validate(top, Some(Rect::new(0, 0, 10, 10)));
    assert_eq!(ws.window(top).unwrap().update, Rect::new(0, 0, 100, 100));
}

#[test]
fn showing_a_window_invalidates_it_and_its_visible_children() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let top = ws
        .create_window(
            placed(ClassKey::Name("C"), metrics::WS_POPUP, 0, 0, 0, 30, 30),
            1,
        )
        .unwrap();
    let kid = ws
        .create_window(
            placed(
                ClassKey::Name("C"),
                metrics::WS_CHILD | metrics::WS_VISIBLE,
                top,
                0,
                0,
                5,
                5,
            ),
            1,
        )
        .unwrap();
    assert!(!ws.is_visible(kid), "its parent is hidden");
    assert_eq!(ws.set_visible(top, true), Some(false));
    assert!(ws.is_visible(kid));
    assert_eq!(ws.window(top).unwrap().update, Rect::new(0, 0, 30, 30));
    assert_eq!(ws.window(kid).unwrap().update, Rect::new(0, 0, 5, 5));
    assert_eq!(
        ws.next(1, &Filter::ALL, false, 0),
        Some(Next::Paint(top)),
        "parents first"
    );
}

#[test]
fn resizing_repaints_all_with_redraw_styles_and_only_the_new_area_without() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("Plain")).unwrap();
    ws.register_class(Class {
        style: metrics::CS_HREDRAW | metrics::CS_VREDRAW,
        ..class("Redraw")
    })
    .unwrap();
    let popup = metrics::WS_POPUP | metrics::WS_VISIBLE;
    let plain = ws
        .create_window(placed(ClassKey::Name("Plain"), popup, 0, 0, 0, 10, 10), 1)
        .unwrap();
    let redraw = ws
        .create_window(placed(ClassKey::Name("Redraw"), popup, 0, 0, 0, 10, 10), 1)
        .unwrap();
    ws.validate(plain, None);
    ws.validate(redraw, None);

    let moved = ws.place_window(plain, Rect::new(5, 5, 15, 15)).unwrap();
    assert_eq!(
        moved,
        Placed {
            moved: true,
            resized: false
        }
    );
    assert!(
        ws.window(plain).unwrap().update.is_empty(),
        "moving alone repaints nothing"
    );

    ws.place_window(plain, Rect::new(5, 5, 25, 15)).unwrap();
    assert_eq!(
        ws.window(plain).unwrap().update,
        Rect::new(10, 0, 20, 10),
        "only the new strip"
    );
    ws.place_window(redraw, Rect::new(0, 0, 20, 10)).unwrap();
    assert_eq!(
        ws.window(redraw).unwrap().update,
        Rect::new(0, 0, 20, 10),
        "all of it"
    );
    assert!(ws.window(redraw).unwrap().erase);
    assert_eq!(ws.place_window(0x9999, Rect::default()), None);
}

#[test]
fn input_messages_come_after_posted_ones_and_the_quit() {
    let mut ws = WindowSystem::new();
    ws.post_input(1, message(0x10, 0x100));
    ws.post(1, message(0x10, 0x400));
    assert!(ws.input_pending());
    assert_eq!(
        ws.next(1, &Filter::ALL, true, 0),
        Some(Next::Message(message(0x10, 0x400)))
    );
    ws.post_quit(1, 0);
    assert_eq!(ws.next(1, &Filter::ALL, true, 0), Some(Next::Quit(0)));
    assert_eq!(
        ws.next(1, &Filter::ALL, true, 0),
        Some(Next::Message(message(0x10, 0x100)))
    );
    assert!(!ws.input_pending());
}

#[test]
fn keys_remember_down_and_toggle_state() {
    let mut input = InputState::default();
    assert!(!input.set_key(0x41, true));
    assert!(input.set_key(0x41, true), "auto-repeat: already down");
    assert_eq!(input.key_state(0x41), 0x8000);
    input.set_key(0x41, false);
    assert_eq!(input.key_state(0x41), 0);
    input.set_key(0x14, true); // Caps Lock
    input.set_key(0x14, false);
    assert_eq!(input.key_state(0x14), 1, "toggled on, not down");
}

#[test]
fn hit_testing_finds_the_deepest_visible_topmost_window() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let popup = metrics::WS_POPUP | metrics::WS_VISIBLE;
    let child = metrics::WS_CHILD | metrics::WS_VISIBLE;
    let top = ws
        .create_window(placed(ClassKey::Name("C"), popup, 0, 100, 100, 100, 100), 1)
        .unwrap();
    let a = ws
        .create_window(placed(ClassKey::Name("C"), child, top, 10, 10, 50, 50), 1)
        .unwrap();
    let b = ws
        .create_window(placed(ClassKey::Name("C"), child, top, 40, 40, 50, 50), 1)
        .unwrap();
    let hidden = ws
        .create_window(
            placed(ClassKey::Name("C"), metrics::WS_CHILD, top, 0, 0, 5, 5),
            1,
        )
        .unwrap();
    assert_eq!(ws.window_at(top, 115, 115), a);
    assert_eq!(
        ws.window_at(top, 145, 145),
        a,
        "a was created first: on top"
    );
    assert_eq!(ws.window_at(top, 175, 175), b);
    assert_eq!(ws.children(top), vec![a, b, hidden]);
    assert_eq!(ws.window_at(top, 195, 105), top);
    assert_ne!(ws.window_at(top, 101, 101), hidden);
    ws.input.focus = a;
    ws.remove_window(a);
    assert_eq!(ws.input.focus, 0, "a destroyed window loses the focus");
}

#[test]
fn key_text_is_found_once_for_its_own_message() {
    let mut ws = WindowSystem::new();
    let m = message(0x10, 0x100);
    ws.remember_key_text(&m, 'h');
    assert_eq!(ws.take_key_text(&message(0x10, 0x101)), None);
    assert_eq!(ws.take_key_text(&m), Some('h'));
    assert_eq!(ws.take_key_text(&m), None);
}

#[test]
fn a_timer_is_due_every_interval_and_comes_after_everything_else() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let h = ws.create_window(spec(ClassKey::Name("C"), 0), 1).unwrap();
    assert_eq!(ws.set_timer(1, h, 7, 100, 0, 1000), Ok(7));
    assert_eq!(ws.next(1, &Filter::ALL, true, 1099), None, "not due yet");
    assert!(!ws.has_input(1, false, 1099));
    assert!(ws.has_input(1, false, 1100));
    ws.post(1, message(h, 0x400));
    assert_eq!(
        ws.next(1, &Filter::ALL, true, 1100),
        Some(Next::Message(message(h, 0x400))),
        "posted messages first"
    );
    let timer = |time: u32| {
        Some(Next::Message(Message {
            hwnd: h,
            message: TIMER_MESSAGE,
            wparam: 7,
            lparam: 0,
            time,
            pt: (0, 0),
        }))
    };
    // Late by three intervals: one WM_TIMER, and the next an interval later.
    assert_eq!(ws.next(1, &Filter::ALL, true, 1350), timer(1350));
    assert_eq!(ws.next(1, &Filter::ALL, true, 1449), None);
    assert_eq!(ws.next_timer_due(1), Some(1450));
    assert!(ws.kill_timer(1, h, 7));
    assert!(!ws.kill_timer(1, h, 7));
    assert_eq!(ws.next(1, &Filter::ALL, true, 5000), None);
}

#[test]
fn thread_timers_get_their_own_ids_and_setting_again_restarts() {
    let mut ws = WindowSystem::new();
    ws.ensure_queue(1);
    let a = ws.set_timer(1, 0, 0, 1, 0x1234, 0).unwrap();
    let b = ws.set_timer(1, 0, 0, 50, 0, 0).unwrap();
    assert_ne!(a, b);
    assert_eq!(
        ws.next_timer_due(1),
        Some(MIN_INTERVAL),
        "clamped to the minimum"
    );
    assert_eq!(
        ws.set_timer(1, 0, a, 500, 0x1234, 100),
        Ok(a),
        "restarted, same id"
    );
    assert_eq!(ws.next_timer_due(1), Some(50));
    let only_thread = Filter {
        window: WindowFilter::ThreadOnly,
        ..Filter::ALL
    };
    let Some(Next::Message(m)) = ws.next(1, &only_thread, false, 700) else {
        panic!("a thread timer");
    };
    assert_eq!((m.hwnd, m.wparam), (0, b), "the earliest due first");
    assert_eq!(
        ws.set_timer(1, 0x9999, 1, 10, 0, 0),
        Err(WindowError::InvalidWindow)
    );
}

#[test]
fn timers_go_with_their_window_and_thread() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let h = ws.create_window(spec(ClassKey::Name("C"), 0), 1).unwrap();
    ws.set_timer(1, h, 1, 10, 0, 0).unwrap();
    ws.set_timer(2, 0, 0, 10, 0, 0).unwrap();
    ws.remove_window(h);
    assert_eq!(ws.next_timer_due(1), None);
    ws.thread_exited(2);
    assert_eq!(ws.next_timer_due(2), None);
}

#[test]
fn a_popup_made_with_a_parent_is_owned_not_a_child() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let owner = ws.create_window(spec(ClassKey::Name("C"), 0), 1).unwrap();
    let popup = ws
        .create_window(
            WindowSpec {
                style: metrics::WS_POPUP,
                ..spec(ClassKey::Name("C"), owner)
            },
            1,
        )
        .unwrap();
    let child = ws
        .create_window(
            WindowSpec {
                style: metrics::WS_CHILD,
                ..spec(ClassKey::Name("C"), owner)
            },
            1,
        )
        .unwrap();
    let w = ws.window(popup).unwrap();
    assert_eq!((w.parent, w.owner), (0, owner));
    assert_eq!(ws.window(child).unwrap().owner, 0);
    assert_eq!(ws.owned_by(owner), vec![popup]);
    assert_eq!(ws.children(owner), vec![child]);
    assert_eq!(ws.top_level(popup), Some(popup));
}

#[test]
fn a_window_is_enabled_only_if_everything_above_it_is() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let top = ws.create_window(spec(ClassKey::Name("C"), 0), 1).unwrap();
    let child = ws
        .create_window(
            WindowSpec {
                style: metrics::WS_CHILD,
                ..spec(ClassKey::Name("C"), top)
            },
            1,
        )
        .unwrap();
    assert!(ws.is_enabled(child));
    ws.window_mut(top).unwrap().style |= metrics::WS_DISABLED;
    assert!(!ws.is_enabled(top) && !ws.is_enabled(child));
    assert!(!ws.is_enabled(0xdead));
}

#[test]
fn system_classes_keep_their_fixed_atom() {
    let mut ws = WindowSystem::new();
    assert_eq!(
        ws.register_system_class(class("#32770"), 0x8002),
        Ok(0x8002)
    );
    assert_eq!(ws.class(&ClassKey::Atom(0x8002)).unwrap().name, "#32770");
    assert_eq!(
        ws.register_system_class(class("#32770"), 0x8003),
        Err(WindowError::ClassExists)
    );
    let atom = ws.register_class(class("Mine")).unwrap();
    assert!(atom >= 0xC000);
}

#[test]
fn hit_testing_passes_through_a_transparent_window_to_the_one_beneath() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let top = ws
        .create_window(
            WindowSpec {
                style: metrics::WS_POPUP | metrics::WS_VISIBLE,
                placement: Placement {
                    x: 0,
                    y: 0,
                    width: 100,
                    height: 100,
                },
                ..spec(ClassKey::Name("C"), 0)
            },
            1,
        )
        .unwrap();
    let child = |ws: &mut WindowSystem, x, y, w, h| {
        ws.create_window(
            WindowSpec {
                style: metrics::WS_CHILD | metrics::WS_VISIBLE,
                placement: Placement {
                    x,
                    y,
                    width: w,
                    height: h,
                },
                ..spec(ClassKey::Name("C"), top)
            },
            1,
        )
        .unwrap()
    };
    // Created first, so on top of the one made after it.
    let cover = child(&mut ws, 0, 0, 100, 100);
    let under = child(&mut ws, 10, 10, 20, 20);
    let (ox, oy) = ws.client_origin(top).unwrap();
    assert_eq!(ws.window_at(top, ox + 15, oy + 15), cover);
    ws.window_mut(cover).unwrap().hit_transparent = true;
    assert_eq!(ws.window_at(top, ox + 15, oy + 15), under);
    assert_eq!(
        ws.window_at(top, ox + 60, oy + 60),
        top,
        "nothing beneath there"
    );
}

#[test]
fn scroll_bars_take_room_from_the_client_area() {
    let mut ws = WindowSystem::new();
    ws.register_class(class("C")).unwrap();
    let make = |ws: &mut WindowSystem, style| {
        ws.create_window(
            WindowSpec {
                style: metrics::WS_POPUP | style,
                placement: Placement {
                    x: 0,
                    y: 0,
                    width: 100,
                    height: 80,
                },
                ..spec(ClassKey::Name("C"), 0)
            },
            1,
        )
        .unwrap()
    };
    let plain = make(&mut ws, 0);
    let v = make(&mut ws, metrics::WS_VSCROLL);
    let h = make(&mut ws, metrics::WS_HSCROLL);
    let both = make(&mut ws, metrics::WS_VSCROLL | metrics::WS_HSCROLL);
    let size = |ws: &WindowSystem, w| {
        let r = ws.client_rect(w).unwrap();
        (r.width(), r.height())
    };
    assert_eq!(size(&ws, plain), (100, 80));
    assert_eq!(size(&ws, v), (84, 80), "a vertical bar is on the right");
    assert_eq!(size(&ws, h), (100, 64), "a horizontal one at the bottom");
    assert_eq!(size(&ws, both), (84, 64));
    let inset = metrics::insets(metrics::WS_POPUP | metrics::WS_VSCROLL, 0, 96);
    assert_eq!(
        (inset.left, inset.top, inset.right, inset.bottom),
        (0, 0, 16, 0)
    );
}
