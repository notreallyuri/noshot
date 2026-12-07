use super::*;

fn editor() -> Editor {
    // a 1440p monitor with a 1080p one to its right, like DP-1 and DP-2
    Editor::new(
        vec![
            Monitor {
                rect: Rect::new(0, 0, 2560, 1440),
                scale: 1.0,
            },
            Monitor {
                rect: Rect::new(2560, 180, 1920, 1080),
                scale: 1.0,
            },
        ],
        Vec::new(),
        false,
    )
}

fn drag(e: &mut Editor, from: (f64, f64), to: (f64, f64), time: u32) {
    e.press(from, time, None);
    e.motion(to);
    e.release(to, None);
}

#[test]
fn drag_selects_and_waits() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    assert_eq!(e.sel, Some(Rect::new(100, 100, 200, 100)));
    assert_eq!(e.outcome, Outcome::Pending);
    e.key(Key::Enter, Mods::default());
    assert_eq!(
        e.outcome,
        Outcome::Done(Rect::new(100, 100, 200, 100), Action::Default)
    );
}

#[test]
fn instant_finishes_on_release() {
    let mut e = editor();
    e.instant = true;
    drag(&mut e, (10.0, 10.0), (50.0, 50.0), 0);
    assert!(matches!(e.outcome, Outcome::Done(_, Action::Default)));
}

#[test]
fn click_takes_the_monitor() {
    let mut e = editor();
    drag(&mut e, (3000.0, 500.0), (3001.0, 500.0), 0);
    assert_eq!(e.sel, Some(Rect::new(2560, 180, 1920, 1080)));
}

#[test]
fn move_and_resize() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    drag(&mut e, (200.0, 150.0), (250.0, 170.0), 1000); // grab the middle
    assert_eq!(e.sel, Some(Rect::new(150, 120, 200, 100)));
    drag(&mut e, (350.0, 220.0), (400.0, 260.0), 2000); // the bottom-right corner
    assert_eq!(e.sel, Some(Rect::new(150, 120, 250, 140)));
    drag(&mut e, (150.0, 190.0), (500.0, 190.0), 3000); // left edge past the right one
    assert_eq!(e.sel, Some(Rect::new(400, 120, 100, 140)));
}

#[test]
fn moving_stops_at_the_desktop_edge() {
    let mut e = editor();
    drag(&mut e, (10.0, 10.0), (110.0, 110.0), 0);
    drag(&mut e, (60.0, 60.0), (-500.0, -500.0), 1000);
    assert_eq!(e.sel, Some(Rect::new(0, 0, 100, 100)));
}

#[test]
fn double_click_inside_finishes() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    drag(&mut e, (200.0, 150.0), (200.0, 150.0), 1000);
    drag(&mut e, (200.0, 150.0), (200.0, 150.0), 1200);
    assert!(matches!(e.outcome, Outcome::Done(_, Action::Default)));
}

#[test]
fn bar_goes_below_then_above_then_inside() {
    let mut e = editor();
    e.sel = Some(Rect::new(100, 100, 400, 300));
    let (bar, _) = e.layout(None).bar.unwrap();
    assert!(bar.y >= 400.0, "below: {bar:?}");

    e.sel = Some(Rect::new(100, 1200, 400, 230));
    let (bar, _) = e.layout(None).bar.unwrap();
    assert!(bar.y + bar.h <= 1200.0, "above: {bar:?}");

    e.sel = Some(Rect::new(0, 0, 2560, 1440));
    let (bar, _) = e.layout(None).bar.unwrap();
    assert!(bar.y > 0.0 && bar.y + bar.h < 1440.0, "inside: {bar:?}");
    assert!(bar.x + bar.w <= 2560.0);
}

#[test]
fn label_moves_inside_at_the_top_edge() {
    let mut e = editor();
    e.sel = Some(Rect::new(100, 100, 400, 300));
    let (label, text) = e.layout(None).label.unwrap();
    assert_eq!(text, "400 × 300");
    assert!(label.y + label.h <= 100.0);

    e.sel = Some(Rect::new(100, 0, 400, 300));
    let (label, _) = e.layout(None).label.unwrap();
    assert!(label.y >= 0.0);
}

fn recorder() -> Editor {
    editor().with_mode(Mode::Record)
}

#[test]
fn record_mode_bar_is_record_and_cancel_with_no_toolbar() {
    let mut e = recorder();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    let layout = e.layout(None);
    assert_eq!(layout.mode, Mode::Record);
    assert!(layout.tools.is_none());
    let (_, buttons) = layout.bar.unwrap();
    assert_eq!(buttons.len(), 2);
    assert_eq!(
        buttons_of(Mode::Record),
        vec![("Record", true), ("Cancel", false)]
    );
    // the screenshot editor still has its toolbar and five buttons
    let mut s = editor();
    drag(&mut s, (100.0, 100.0), (300.0, 200.0), 0);
    let l = s.layout(None);
    assert!(l.tools.is_some());
    assert_eq!(l.bar.unwrap().1.len(), 5);
}

fn buttons_of(mode: Mode) -> Vec<(&'static str, bool)> {
    buttons(mode)
        .iter()
        .map(|(l, a)| (*l, a.is_some()))
        .collect()
}

#[test]
fn record_button_cancel_button_enter_escape_and_double_click() {
    let m = Mods::default();
    let area = Rect::new(100, 100, 200, 100);

    let mut e = recorder();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    let (_, b) = e.layout(None).bar.unwrap();
    let p = (b[0].x + 5.0, b[0].y + 5.0);
    e.press(p, 5000, None);
    e.release(p, None);
    assert_eq!(e.outcome, Outcome::Done(area, Action::Default));

    let mut e = recorder();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    let (_, b) = e.layout(None).bar.unwrap();
    let p = (b[1].x + 5.0, b[1].y + 5.0);
    e.press(p, 5000, None);
    e.release(p, None);
    assert_eq!(e.outcome, Outcome::Cancelled);

    let mut e = recorder();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Enter, m);
    assert_eq!(e.outcome, Outcome::Done(area, Action::Default));

    let mut e = recorder();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Escape, m);
    assert_eq!(e.outcome, Outcome::Cancelled);

    let mut e = recorder();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.press((200.0, 150.0), 1000, None);
    e.release((200.0, 150.0), None);
    e.press((200.0, 150.0), 1200, None);
    assert_eq!(e.outcome, Outcome::Done(area, Action::Default));
}

#[test]
fn record_mode_ignores_drawing_and_screenshot_keys() {
    let m = Mods::default();
    for key in [
        Key::Tool(Tool::Pen),
        Key::Color(2),
        Key::Undo,
        Key::Redo,
        Key::Copy,
        Key::Save,
        Key::Search,
        Key::Text,
    ] {
        let mut e = recorder().with_start_tool(Some(Tool::Pen));
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
        e.key(key, m);
        assert_eq!(e.outcome, Outcome::Pending, "{key:?}");
        assert_eq!(e.tool, None, "{key:?}");
    }
    // a drag inside the selection moves it, it doesn't draw
    let mut e = recorder().with_start_tool(Some(Tool::Pen));
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    drag(&mut e, (200.0, 150.0), (250.0, 170.0), 5000);
    assert_eq!(e.sel, Some(Rect::new(150, 120, 200, 100)));
    assert!(e.strokes().is_empty());
}

#[test]
fn record_mode_keeps_selection_editing_and_window_snapping() {
    let m = Mods::default();
    let mut e = recorder();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Right, Mods { ctrl: true, ..m });
    e.key(Key::Down, Mods { shift: true, ..m });
    assert_eq!(e.sel, Some(Rect::new(110, 100, 200, 101)));
    // a click takes the window under it
    let mut w = Editor::new(
        vec![Monitor {
            rect: Rect::new(0, 0, 1000, 800),
            scale: 1.0,
        }],
        vec![Rect::new(50, 60, 400, 300)],
        false,
    )
    .with_mode(Mode::Record);
    w.motion((100.0, 100.0));
    assert_eq!(w.layout(None).sel, Some(Rect::new(50, 60, 400, 300)));
    w.press((100.0, 100.0), 0, None);
    w.release((100.0, 100.0), None);
    assert_eq!(w.sel, Some(Rect::new(50, 60, 400, 300)));
    assert!(w.layout(None).tools.is_none());
}

#[test]
fn buttons_trigger_on_release() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    let (_, buttons) = e.layout(None).bar.unwrap();
    let save = buttons[1];
    let p = (save.x + 5.0, save.y + 5.0);
    e.press(p, 5000, None);
    assert_eq!(e.outcome, Outcome::Pending);
    e.release(p, None);
    assert_eq!(
        e.outcome,
        Outcome::Done(Rect::new(100, 100, 200, 100), Action::Save)
    );
}

#[test]
fn search_button_and_key() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    let (_, buttons) = e.layout(None).bar.unwrap();
    assert_eq!(buttons.len(), 5);
    let b = buttons[2];
    let p = (b.x + 5.0, b.y + 5.0);
    e.press(p, 5000, None);
    e.release(p, None);
    assert_eq!(
        e.outcome,
        Outcome::Done(Rect::new(100, 100, 200, 100), Action::Search)
    );

    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Search, Mods::default());
    assert_eq!(
        e.outcome,
        Outcome::Done(Rect::new(100, 100, 200, 100), Action::Search)
    );
}

#[test]
fn text_button_and_key() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    let (_, buttons) = e.layout(None).bar.unwrap();
    assert_eq!(buttons.len(), 5);
    let b = buttons[3];
    let p = (b.x + 5.0, b.y + 5.0);
    e.press(p, 5000, None);
    e.release(p, None);
    assert_eq!(
        e.outcome,
        Outcome::Done(Rect::new(100, 100, 200, 100), Action::Text)
    );

    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Text, Mods::default());
    assert_eq!(
        e.outcome,
        Outcome::Done(Rect::new(100, 100, 200, 100), Action::Text)
    );
}

#[test]
fn arrows_nudge_and_shift_resizes() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Right, Mods::default());
    e.key(
        Key::Down,
        Mods {
            ctrl: true,
            shift: false,
        },
    );
    assert_eq!(e.sel, Some(Rect::new(101, 110, 200, 100)));
    e.key(
        Key::Left,
        Mods {
            shift: true,
            ctrl: false,
        },
    );
    assert_eq!(e.sel, Some(Rect::new(101, 110, 199, 100)));
}

#[test]
fn only_arrows_repeat() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    let shift = Mods {
        shift: true,
        ctrl: false,
    };
    e.repeat_key(Key::Right, Mods::default());
    e.repeat_key(Key::Right, shift);
    assert_eq!(e.sel, Some(Rect::new(101, 100, 201, 100)));
    for k in [Key::Enter, Key::Escape, Key::Copy, Key::Save] {
        assert!(!k.repeats());
        e.repeat_key(k, Mods::default());
        assert_eq!(e.outcome, Outcome::Pending);
    }
}

#[test]
fn no_repeat_after_the_editor_finished() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Enter, Mods::default());
    e.repeat_key(Key::Right, Mods::default());
    assert_eq!(e.sel, Some(Rect::new(100, 100, 200, 100)));
}

fn with_windows() -> Editor {
    let mut e = editor();
    e.windows = vec![
        Rect::new(500, 500, 400, 300), // floating, on top
        Rect::new(10, 40, 1200, 1380), // tiled, under it
    ];
    e
}

#[test]
fn hover_shows_the_window_a_click_would_take() {
    let mut e = with_windows();
    e.motion((600.0, 600.0));
    let l = e.layout(None);
    assert_eq!(l.sel, Some(Rect::new(500, 500, 400, 300)));
    assert!(!l.handles && l.bar.is_none() && l.label.is_some());
    e.motion((100.0, 100.0));
    assert_eq!(e.layout(None).sel, Some(Rect::new(10, 40, 1200, 1380)));
    e.motion((2000.0, 100.0)); // no window there
    assert_eq!(
        e.layout(None),
        Layout {
            mode: Mode::Screenshot,
            sel: None,
            handles: false,
            label: None,
            bar: None,
            hover: None,
            pressed: None,
            tools: None,
            strokes: e.strokes.clone(),
            live: None
        }
    );
}

#[test]
fn click_takes_the_topmost_window_and_drag_still_selects() {
    let mut e = with_windows();
    drag(&mut e, (600.0, 600.0), (601.0, 601.0), 0);
    assert_eq!(e.sel, Some(Rect::new(500, 500, 400, 300)));
    assert!(e.layout(None).handles && e.layout(None).bar.is_some());

    drag(&mut e, (100.0, 100.0), (101.0, 100.0), 1000); // outside the selection: the window below
    assert_eq!(e.sel, Some(Rect::new(10, 40, 1200, 1380)));

    drag(&mut e, (2000.0, 100.0), (2000.0, 100.0), 2000); // no window: the monitor
    assert_eq!(e.sel, Some(Rect::new(0, 0, 2560, 1440)));

    let mut e = with_windows();
    drag(&mut e, (600.0, 600.0), (700.0, 650.0), 0);
    assert_eq!(e.sel, Some(Rect::new(600, 600, 100, 50)));
}

#[test]
fn instant_click_on_a_window_finishes() {
    let mut e = with_windows();
    e.instant = true;
    drag(&mut e, (600.0, 600.0), (600.0, 600.0), 0);
    assert_eq!(
        e.outcome,
        Outcome::Done(Rect::new(500, 500, 400, 300), Action::Default)
    );
}

fn no_mods() -> Mods {
    Mods::default()
}

#[test]
fn tools_need_a_selection_and_toggle() {
    let mut e = editor();
    e.key(Key::Tool(Tool::Pen), no_mods());
    assert_eq!(e.tool, None);
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Tool(Tool::Pen), no_mods());
    assert_eq!(e.tool, Some(Tool::Pen));
    e.key(Key::Tool(Tool::Arrow), no_mods());
    assert_eq!(e.tool, Some(Tool::Arrow));
    e.key(Key::Tool(Tool::Arrow), no_mods());
    assert_eq!(e.tool, None);
    e.key(Key::Tool(Tool::Rect), no_mods());
    e.key(Key::Escape, no_mods());
    assert_eq!((e.tool, e.outcome), (None, Outcome::Pending));
    e.key(Key::Escape, no_mods());
    assert_eq!(e.outcome, Outcome::Cancelled);
}

#[test]
fn start_tool_activates_after_the_first_selection_only() {
    let mut e = editor().with_start_tool(Some(Tool::Pen));
    e.press((100.0, 100.0), 0, None);
    assert_eq!(e.tool, None);
    e.motion((300.0, 200.0));
    assert_eq!(e.tool, None);
    e.release((300.0, 200.0), None);
    assert_eq!(
        (e.tool, e.sel),
        (Some(Tool::Pen), Some(Rect::new(100, 100, 200, 100)))
    );
    // the next drag draws
    drag(&mut e, (150.0, 120.0), (250.0, 180.0), 1000);
    assert_eq!(e.strokes.len(), 1);
    assert_eq!(e.sel, Some(Rect::new(100, 100, 200, 100)));
    // Escape leaves the tool, and a new selection does not bring it back
    e.key(Key::Escape, no_mods());
    assert_eq!((e.tool, e.outcome), (None, Outcome::Pending));
    drag(&mut e, (500.0, 500.0), (700.0, 650.0), 2000);
    assert_eq!((e.tool, e.sel), (None, Some(Rect::new(500, 500, 200, 150))));
    assert_eq!(e.strokes.len(), 1);
    e.key(Key::Escape, no_mods());
    assert_eq!(e.outcome, Outcome::Cancelled);
}

#[test]
fn start_tool_activates_on_a_click_selection() {
    let mut e = editor().with_start_tool(Some(Tool::Arrow));
    drag(&mut e, (3000.0, 500.0), (3001.0, 500.0), 0);
    assert_eq!(
        (e.tool, e.sel),
        (Some(Tool::Arrow), Some(Rect::new(2560, 180, 1920, 1080)))
    );
    // a click on a window
    let mut e = editor().with_start_tool(Some(Tool::Rect));
    e.windows = vec![Rect::new(100, 100, 400, 300)];
    drag(&mut e, (200.0, 200.0), (200.0, 200.0), 0);
    assert_eq!(
        (e.tool, e.sel),
        (Some(Tool::Rect), Some(Rect::new(100, 100, 400, 300)))
    );
}

#[test]
fn no_start_tool_means_no_tool() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    assert_eq!(e.tool, None);
}

#[test]
fn drag_with_a_tool_draws_instead_of_moving() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Tool(Tool::Rect), no_mods());
    drag(&mut e, (150.0, 120.0), (250.0, 180.0), 1000);
    assert_eq!(e.sel, Some(Rect::new(100, 100, 200, 100)));
    assert_eq!(e.strokes.len(), 1);
    assert_eq!(e.strokes[0].points, vec![(150.0, 120.0), (250.0, 180.0)]);
    // the selection can still be resized from a handle
    drag(&mut e, (300.0, 200.0), (400.0, 260.0), 2000);
    assert_eq!(e.sel, Some(Rect::new(100, 100, 300, 160)));
    assert_eq!(e.strokes.len(), 1);
    // and a drag that starts outside draws too
    drag(&mut e, (50.0, 50.0), (150.0, 150.0), 3000);
    assert_eq!(e.strokes.len(), 2);
    assert_eq!(e.sel, Some(Rect::new(100, 100, 300, 160)));
}

#[test]
fn double_click_does_not_finish_while_drawing() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Tool(Tool::Pen), no_mods());
    drag(&mut e, (200.0, 150.0), (200.0, 150.0), 1000);
    drag(&mut e, (200.0, 150.0), (200.0, 150.0), 1100);
    assert_eq!(e.outcome, Outcome::Pending);
    assert_eq!(e.strokes.len(), 2); // two dots
}

#[test]
fn undo_redo_and_new_stroke_clears_redo() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Tool(Tool::Arrow), no_mods());
    e.key(Key::Color(3), no_mods());
    drag(&mut e, (120.0, 120.0), (200.0, 150.0), 1000);
    drag(&mut e, (130.0, 130.0), (250.0, 190.0), 2000);
    assert_eq!(e.strokes[0].color, 3);
    e.key(Key::Undo, no_mods());
    assert_eq!(e.strokes.len(), 1);
    e.key(Key::Redo, no_mods());
    assert_eq!(e.strokes.len(), 2);
    e.key(Key::Undo, no_mods());
    drag(&mut e, (110.0, 110.0), (160.0, 170.0), 3000);
    e.key(Key::Redo, no_mods());
    assert_eq!(e.strokes.len(), 2);
    e.key(Key::Undo, no_mods());
    e.key(Key::Undo, no_mods());
    e.key(Key::Undo, no_mods());
    assert!(e.strokes.is_empty());
}

#[test]
fn strokes_stay_put_when_the_selection_moves() {
    let mut e = editor();
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    e.key(Key::Tool(Tool::Pen), no_mods());
    drag(&mut e, (150.0, 120.0), (250.0, 180.0), 1000);
    let before = e.strokes();
    e.key(Key::Right, no_mods());
    assert_eq!(e.strokes(), before);
}

#[test]
fn layout_shows_toolbar_and_strokes() {
    let mut e = editor();
    assert!(e.layout(None).tools.is_none()); // no selection
    drag(&mut e, (100.0, 100.0), (300.0, 200.0), 0);
    let tb = e.layout(None).tools.unwrap();
    assert_eq!(
        (tb.tool, tb.color, tb.can_undo, tb.can_redo),
        (None, 0, false, false)
    );
    e.key(Key::Tool(Tool::Marker), no_mods());
    e.key(Key::Color(2), no_mods());
    let l = e.layout(None);
    let tb = l.tools.as_ref().unwrap();
    assert_eq!((tb.tool, tb.color), (Some(Tool::Marker), 2));
    let lab = l.label.unwrap().0;
    assert!(tb.rect.x >= lab.x + 1.0);
    // same height, same top and bottom edge
    assert_eq!(lab.h, tb.rect.h);
    assert_eq!(lab.y, tb.rect.y);
    e.press((150.0, 150.0), 0, None);
    e.motion((160.0, 150.0));
    let l = e.layout(None);
    assert!(l.live.is_some() && l.bar.is_none() && l.tools.is_none());
    e.release((160.0, 150.0), None);
    let l = e.layout(None);
    assert!(l.live.is_none() && l.tools.unwrap().can_undo);
}

fn item_center(e: &Editor, item: Item) -> (f64, f64) {
    let tb = e.layout(None).tools.unwrap();
    let (r, _) = tb.items.iter().find(|(_, i)| *i == item).copied().unwrap();
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

fn click(e: &mut Editor, item: Item, time: u32) {
    let p = item_center(e, item);
    e.press(p, time, None);
    e.release(p, None);
}

fn selected() -> Editor {
    let mut e = editor();
    drag(&mut e, (400.0, 400.0), (900.0, 700.0), 0);
    e
}

#[test]
fn clicking_toolbar_items_acts_like_their_keys() {
    let mut e = selected();
    click(&mut e, Item::Tool(Tool::Rect), 1000);
    assert_eq!(e.tool, Some(Tool::Rect));
    click(&mut e, Item::Tool(Tool::Rect), 2000);
    assert_eq!(e.tool, None);
    click(&mut e, Item::Tool(Tool::Pen), 3000);
    click(&mut e, Item::Color(3), 4000);
    assert_eq!((e.tool, e.color), (Some(Tool::Pen), 3));
    assert_eq!(e.outcome, Outcome::Pending);

    drag(&mut e, (450.0, 450.0), (600.0, 500.0), 5000);
    assert_eq!(e.strokes.len(), 1);
    let tb = e.layout(None).tools.unwrap();
    assert!(tb.can_undo && !tb.can_redo);
    click(&mut e, Item::Undo, 6000);
    let tb = e.layout(None).tools.unwrap();
    assert!(e.strokes.is_empty() && !tb.can_undo && tb.can_redo);
    click(&mut e, Item::Redo, 7000);
    let tb = e.layout(None).tools.unwrap();
    assert!(e.strokes.len() == 1 && tb.can_undo && !tb.can_redo);
}

#[test]
fn pressing_the_toolbar_never_draws() {
    let mut e = selected();
    e.key(Key::Tool(Tool::Pen), no_mods());
    let tb = e.layout(None).tools.unwrap();
    // the pen button, and the padding of the panel around the buttons
    click(&mut e, Item::Tool(Tool::Arrow), 1000);
    assert_eq!(e.tool, Some(Tool::Arrow));
    let pad = (tb.rect.x + 1.0, tb.rect.y + 1.0);
    e.press(pad, 2000, None);
    e.motion((pad.0 + 20.0, pad.1));
    assert!(e.live.is_none());
    e.release((pad.0 + 20.0, pad.1), None);
    assert!(e.strokes.is_empty() && e.tool == Some(Tool::Arrow));
    assert_eq!(e.sel, Some(Rect::new(400, 400, 500, 300)));
}

#[test]
fn releasing_off_the_item_does_nothing() {
    let mut e = selected();
    let p = item_center(&e, Item::Tool(Tool::Pen));
    e.press(p, 1000, None);
    assert_eq!(e.layout(None).tools.unwrap().pressed, Some(0));
    e.motion((p.0, p.1 - 200.0));
    assert_eq!(e.layout(None).tools.unwrap().pressed, Some(0));
    assert_eq!(e.layout(None).tools.unwrap().hover, None);
    e.release((p.0, p.1 - 200.0), None);
    assert_eq!(e.tool, None);
    assert_eq!(e.sel, Some(Rect::new(400, 400, 500, 300)));
}

#[test]
fn hovering_an_item_gives_its_tooltip() {
    let mut e = selected();
    e.motion(item_center(&e, Item::Tool(Tool::Pen)));
    let tb = e.layout(None).tools.unwrap();
    assert_eq!(tb.tip.as_ref().unwrap().1, "Pen   P");
    assert!(tb.tip.as_ref().unwrap().0.y < tb.rect.y);
    e.motion(item_center(&e, Item::Color(0)));
    assert_eq!(e.layout(None).tools.unwrap().tip.unwrap().1, "Red   1");
    e.motion(item_center(&e, Item::Undo));
    assert_eq!(
        e.layout(None).tools.unwrap().tip.unwrap().1,
        "Undo   Ctrl+Z"
    );
    e.motion((10.0, 10.0));
    assert!(e.layout(None).tools.unwrap().tip.is_none());
}

fn assert_on_monitor_clear_of_bar(e: &Editor, mon: Rect) {
    let l = e.layout(None);
    let tb = l.tools.unwrap();
    let (bar, _) = l.bar.unwrap();
    let on = |r: &RectF| {
        r.x >= mon.x as f64
            && r.y >= mon.y as f64
            && r.x + r.w <= mon.right() as f64
            && r.y + r.h <= mon.bottom() as f64
    };
    assert!(on(&tb.rect), "toolbar {:?} off {:?}", tb.rect, mon);
    assert!(
        !tb.rect.overlaps(&bar),
        "toolbar {:?} overlaps bar {:?}",
        tb.rect,
        bar
    );
    for (r, _) in &tb.items {
        assert!(tb.rect.contains((r.x + 1.0, r.y + 1.0)));
    }
}

#[test]
fn toolbar_stays_clear_of_the_bar_and_on_the_monitor() {
    // a narrow selection: label, toolbar and bar all want the same strip
    let mut e = editor();
    drag(&mut e, (500.0, 500.0), (560.0, 540.0), 0);
    assert_on_monitor_clear_of_bar(&e, Rect::new(0, 0, 2560, 1440));
    // right edge of the left monitor, and the top of it
    let mut e = editor();
    drag(&mut e, (2400.0, 300.0), (2559.0, 400.0), 0);
    assert_on_monitor_clear_of_bar(&e, Rect::new(0, 0, 2560, 1440));
    let mut e = editor();
    drag(&mut e, (2400.0, 0.0), (2559.0, 100.0), 0);
    assert_on_monitor_clear_of_bar(&e, Rect::new(0, 0, 2560, 1440));
    // the whole monitor (a click): everything inside
    let mut e = editor();
    drag(&mut e, (3000.0, 500.0), (3001.0, 500.0), 0);
    assert_on_monitor_clear_of_bar(&e, Rect::new(2560, 180, 1920, 1080));
    // top-left corner, tiny
    let mut e = editor();
    drag(&mut e, (0.0, 0.0), (20.0, 20.0), 0);
    assert_on_monitor_clear_of_bar(&e, Rect::new(0, 0, 2560, 1440));
}

fn typing_editor() -> Editor {
    let mut e = selected();
    e.key(Key::Tool(Tool::Text), no_mods());
    e.press((450.0, 450.0), 0, None);
    e.release((450.0, 450.0), None);
    e
}

fn type_str(e: &mut Editor, t: &str) {
    for c in t.chars() {
        e.key(Key::Char(c), no_mods());
    }
}

#[test]
fn toolbar_has_every_tool_in_order() {
    let tools: Vec<_> = Item::ROW
        .iter()
        .filter_map(|i| match i {
            Some(Item::Tool(t)) => Some(*t),
            _ => None,
        })
        .collect();
    assert_eq!(
        tools,
        [
            Tool::Pen,
            Tool::Arrow,
            Tool::Rect,
            Tool::Ellipse,
            Tool::Triangle,
            Tool::Text,
            Tool::Step,
            Tool::Marker,
            Tool::Pixelate
        ]
    );
    let tb = selected().layout(None).tools.unwrap();
    assert_eq!(tb.items.len(), 16);
}

#[test]
fn shift_while_dragging_makes_a_square() {
    let mut e = selected();
    e.key(Key::Tool(Tool::Ellipse), no_mods());
    e.press((450.0, 450.0), 0, None);
    e.set_mods(Mods {
        shift: true,
        ctrl: false,
    });
    e.motion((550.0, 480.0));
    assert_eq!(e.live.as_ref().unwrap().points[1], (550.0, 550.0));
    // letting go of Shift restores the free box without moving the pointer
    e.set_mods(no_mods());
    assert_eq!(e.live.as_ref().unwrap().points[1], (550.0, 480.0));
    e.set_mods(Mods {
        shift: true,
        ctrl: false,
    });
    e.release((430.0, 520.0), None);
    assert_eq!(e.strokes[0].points, vec![(450.0, 450.0), (380.0, 520.0)]);
}

#[test]
fn a_click_with_the_text_tool_starts_typing() {
    let mut e = typing_editor();
    assert!(e.typing());
    assert_eq!(e.layout(None).live.unwrap().points[0], (450.0, 450.0));
    type_str(&mut e, "Hi");
    e.key(Key::Backspace, no_mods());
    type_str(&mut e, "ey");
    e.key(
        Key::Enter,
        Mods {
            shift: true,
            ctrl: false,
        },
    );
    type_str(&mut e, "t1");
    assert_eq!(e.typing.as_ref().unwrap().text, "Hey\nt1");
    assert!(e.strokes.is_empty());
    // Enter keeps the text and does not finish the screenshot
    e.key(Key::Enter, no_mods());
    assert!(!e.typing() && e.outcome == Outcome::Pending);
    assert_eq!(e.strokes.len(), 1);
    assert_eq!(e.strokes[0].text, "Hey\nt1");
    assert_eq!(e.tool, Some(Tool::Text));
}

#[test]
fn shortcuts_are_text_while_typing_and_escape_commits_then_leaves() {
    let mut e = typing_editor();
    // the editor says it is typing, so the front end sends characters
    type_str(&mut e, "pa5");
    e.key(Key::Left, no_mods());
    assert_eq!(e.sel, Some(Rect::new(400, 400, 500, 300)), "no nudge");
    assert_eq!((e.color, e.tool), (0, Some(Tool::Text)));
    e.key(Key::Escape, no_mods());
    assert_eq!(e.strokes.len(), 1);
    assert_eq!(e.tool, Some(Tool::Text));
    e.key(Key::Escape, no_mods());
    assert_eq!((e.tool, e.outcome), (None, Outcome::Pending));
}

#[test]
fn empty_text_is_dropped_and_clicking_elsewhere_commits() {
    let mut e = typing_editor();
    e.key(Key::Enter, no_mods());
    assert!(e.strokes.is_empty() && !e.typing());
    e.press((450.0, 450.0), 0, None);
    e.release((450.0, 450.0), None);
    type_str(&mut e, "one");
    // another click, outside the selection too
    e.press((100.0, 100.0), 0, None);
    e.release((100.0, 100.0), None);
    assert_eq!(e.strokes.len(), 1);
    assert!(e.typing());
    assert_eq!(e.sel, Some(Rect::new(400, 400, 500, 300)));
    e.key(Key::Enter, no_mods());
    assert_eq!(e.strokes.len(), 1, "the second one stayed empty");
    // a text is one undo step
    e.key(Key::Undo, no_mods());
    assert!(e.strokes.is_empty());
}

#[test]
fn ctrl_z_while_typing_drops_the_pending_text_only() {
    let mut e = selected();
    e.key(Key::Tool(Tool::Rect), no_mods());
    drag(&mut e, (450.0, 450.0), (600.0, 600.0), 1000);
    e.key(Key::Tool(Tool::Text), no_mods());
    e.press((450.0, 650.0), 0, None);
    e.release((450.0, 650.0), None);
    type_str(&mut e, "abc");
    e.key(Key::Undo, no_mods());
    assert!(!e.typing());
    assert_eq!(e.strokes.len(), 1, "the rectangle is still there");
    assert!(e.undone.is_empty());
}

#[test]
fn copy_and_tool_switch_commit_the_pending_text() {
    let mut e = typing_editor();
    type_str(&mut e, "hello");
    e.key(Key::Copy, no_mods());
    assert_eq!(
        e.outcome,
        Outcome::Done(Rect::new(400, 400, 500, 300), Action::Copy)
    );
    assert_eq!(e.strokes().len(), 1);
    assert_eq!(e.strokes()[0].text, "hello");

    let mut e = typing_editor();
    type_str(&mut e, "x");
    e.key(Key::Tool(Tool::Pen), no_mods());
    assert!(!e.typing());
    assert_eq!((e.strokes.len(), e.tool), (1, Some(Tool::Pen)));
}

#[test]
fn toolbar_colour_recolours_the_pending_text() {
    let mut e = typing_editor();
    type_str(&mut e, "x");
    click(&mut e, Item::Color(3), 1000);
    assert!(e.typing(), "the toolbar click does not end the text");
    assert_eq!(e.typing.as_ref().unwrap().color, 3);
    e.key(Key::Enter, no_mods());
    assert_eq!(e.strokes[0].color, 3);
}

#[test]
fn typing_keys_repeat() {
    assert!(Key::Char('a').repeats() && Key::Backspace.repeats() && Key::Delete.repeats());
    assert!(!Key::Enter.repeats());
}

#[test]
fn step_tool_increments_and_respects_undo_redo() {
    let mut e = selected();
    e.key(Key::Tool(Tool::Step), no_mods());
    // click + drag aims the badge before releasing
    e.press((450.0, 450.0), 0, None);
    e.motion((480.0, 460.0));
    e.release((480.0, 460.0), None);
    e.press((520.0, 500.0), 0, None);
    e.release((520.0, 500.0), None);
    assert_eq!(e.strokes.len(), 2);
    assert_eq!(e.strokes[0].step, 1);
    assert_eq!(e.strokes[0].points, vec![(480.0, 460.0)]);
    assert_eq!(e.strokes[1].step, 2);

    // undo step 2 and place another -> restarts at 2
    e.key(Key::Undo, no_mods());
    assert_eq!(e.strokes.len(), 1);
    e.press((560.0, 520.0), 0, None);
    e.release((560.0, 520.0), None);
    assert_eq!(e.strokes[1].step, 2);
}

#[test]
fn size_stepping_clamps_updates_strokes_and_shows_pill() {
    let mut e = selected();
    // ignored with no tool active
    e.key(Key::SizeUp, no_mods());
    assert_eq!(e.size(), 1.0);

    e.key(Key::Tool(Tool::Pen), no_mods());
    assert!(e.layout(None).tools.unwrap().size_pill.is_none());

    e.key(Key::SizeUp, no_mods());
    assert_eq!(e.size(), 1.35);
    assert_eq!(e.layout(None).tools.unwrap().size_pill.unwrap().1, "1.35×");

    // clamp at min and max
    for _ in 0..10 {
        e.key(Key::SizeUp, no_mods());
    }
    assert_eq!(e.size(), *draw::SIZES.last().unwrap());
    for _ in 0..10 {
        e.key(Key::SizeDown, no_mods());
    }
    assert_eq!(e.size(), draw::SIZES[0]);

    // updates live text size too
    e.key(Key::Tool(Tool::Text), no_mods());
    e.press((450.0, 450.0), 0, None);
    e.release((450.0, 450.0), None);
    e.key(Key::SizeUp, no_mods());
    assert_eq!(e.typing.as_ref().unwrap().size, 0.75);
}

#[test]
fn text_caret_navigation_ctrl_backspace_and_drag_reposition() {
    let mut e = typing_editor();
    type_str(&mut e, "hello world");
    e.key(Key::Home, no_mods());
    type_str(&mut e, "say ");
    assert_eq!(e.typing.as_ref().unwrap().text, "say hello world");
    e.key(Key::End, no_mods());
    e.key(
        Key::Backspace,
        Mods {
            shift: false,
            ctrl: true,
        },
    );
    assert_eq!(e.typing.as_ref().unwrap().text, "say hello ");

    // dragging the live text moves its anchor without committing
    e.motion((455.0, 455.0));
    assert_eq!(e.cursor(None), Cursor::Move);
    e.press((455.0, 455.0), 100, None);
    assert_eq!(e.cursor(None), Cursor::Grabbing);
    e.motion((505.0, 495.0));
    e.release((505.0, 495.0), None);
    assert!(e.typing());
    assert_eq!(e.typing.as_ref().unwrap().points[0], (500.0, 490.0));

    // clicking outside still commits it
    e.press((650.0, 650.0), 200, None);
    e.release((650.0, 650.0), None);
    assert_eq!(e.strokes.len(), 1);
    assert_eq!(e.strokes[0].points[0], (500.0, 490.0));
}
