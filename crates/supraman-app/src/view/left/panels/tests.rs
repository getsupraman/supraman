use std::time::Duration;

use gpui::{Bounds, Entity, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, point, px};
use supraman_core::Settings;
use supraman_core::testing::{eventually, polled};

use super::{LeftPanels, Panel};
use crate::view::FleetView;
use crate::view::dock::tests::{WITHIN, draw, keys, shell, window};

fn bounds(view: &Entity<FleetView>, key: &str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    view.read_with(cx, |v, _| v.hits.borrow().get(key).map(|h| h.bounds)).unwrap_or_else(|| panic!("{key} paints"))
}

fn click(view: &Entity<FleetView>, key: &str, cx: &mut VisualTestContext) {
    let at = bounds(view, key, cx).center();
    cx.simulate_click(at, Modifiers::none());
    draw(view, cx);
}

fn drag(view: &Entity<FleetView>, key: &str, dy: f32, cx: &mut VisualTestContext) {
    let from = bounds(view, key, cx).center();
    let to = from + point(px(0.), px(dy));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(from + point(px(0.), px(dy / 2.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    draw(view, cx);
}

/// `n` schedule cards in the Inbox.
fn inbox(view: &Entity<FleetView>, n: usize, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| {
        for i in 0..n {
            v.scheduling.sync_errors.insert(format!("demo/nightly-{i}"), "Task Scheduler refused the task".into());
        }
        cx.notify();
    });
    draw(view, cx);
}

fn tabs(view: &Entity<FleetView>, n: usize, cx: &mut VisualTestContext) -> Vec<u64> {
    let ids = (0..n).map(|_| shell(view, cx).0).collect();
    draw(view, cx);
    ids
}

fn heights(view: &Entity<FleetView>, cx: &mut VisualTestContext) -> Option<[Pixels; 3]> {
    view.read_with(cx, |v, cx| v.sidebar.panels.read(cx).heights)
}

#[gpui::test]
fn the_three_panels_paint_their_headers_and_a_fold_gives_its_room_to_the_others(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    inbox(&view, 2, cx);
    tabs(&view, 2, cx);
    let painted = keys(&view, cx);
    for key in ["inbox-row", "open-tabs-row", "folders-row", "inbox-area", "open-tabs-area", "tree-area", "search-box"] {
        assert!(painted.contains(&key.to_string()), "{key} paints");
    }
    let (inbox_row, tabs_row, folders_row) = (bounds(&view, "inbox-row", cx), bounds(&view, "open-tabs-row", cx), bounds(&view, "folders-row", cx));
    assert!(inbox_row.top() < tabs_row.top() && tabs_row.top() < folders_row.top(), "Inbox, Open Tabs, then Folders");
    let tree = bounds(&view, "tree-area", cx).size.height;

    click(&view, "inbox-row", cx);
    let painted = keys(&view, cx);
    assert!(painted.contains(&"inbox-row".to_string()) && !painted.contains(&"inbox-area".to_string()), "folded: the header alone");
    let grown = bounds(&view, "tree-area", cx).size.height;
    assert!(grown > tree, "the tree takes the Inbox's room: {tree:?} → {grown:?}");

    click(&view, "folders-row", cx);
    assert!(!keys(&view, cx).contains(&"tree-area".to_string()), "Folders folds to its header too");
    click(&view, "folders-row", cx);
    click(&view, "inbox-row", cx);
    assert!(keys(&view, cx).contains(&"inbox-area".to_string()), "opened again");
}

#[gpui::test]
fn a_short_inbox_is_held_at_its_content(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    inbox(&view, 1, cx);
    let inbox = bounds(&view, "inbox-area", cx).size.height;
    let tree = bounds(&view, "tree-area", cx).size.height;
    assert!(inbox < tree / 3., "one card's height, not an even share: Inbox {inbox:?}, tree {tree:?}");
    let content = view.read_with(cx, |v, cx| v.sidebar.panels.read(cx).content[Panel::Inbox.at()].get()).expect("the Inbox's content is measured");
    assert!((inbox - content).abs() < px(2.), "the Inbox's body is its content's height: {inbox:?} for {content:?}");
}

#[gpui::test]
fn a_long_inbox_takes_a_quarter_until_a_border_is_dragged(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    inbox(&view, 12, cx);
    let inbox = bounds(&view, "inbox-row", cx).size.height + bounds(&view, "inbox-area", cx).size.height;
    let folders = bounds(&view, "folders-row", cx).size.height + bounds(&view, "search-box", cx).size.height + bounds(&view, "tree-area", cx).size.height;
    let share = inbox / (inbox + folders);
    assert!((share - 0.25).abs() < 0.02, "Folders three shares to the Inbox's one: Inbox {inbox:?}, Folders {folders:?}");
}

#[gpui::test]
fn a_dragged_border_trades_height_and_the_layout_survives_a_save_and_reload(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let home = tempfile::tempdir().expect("a temp home");
    view.update(cx, |v, _| v.home = Some(home.path().to_path_buf()));
    inbox(&view, 1, cx);
    tabs(&view, 6, cx);
    let tabs_before = bounds(&view, "open-tabs-area", cx).size.height;
    let tree_before = bounds(&view, "tree-area", cx).size.height;
    drag(&view, "left-panels-divider-2", -40., cx);
    let tabs_after = bounds(&view, "open-tabs-area", cx).size.height;
    let tree_after = bounds(&view, "tree-area", cx).size.height;
    assert!((tabs_before - tabs_after - px(40.)).abs() < px(2.), "Open Tabs gives 40 px: {tabs_before:?} → {tabs_after:?}");
    assert!((tree_after - tree_before - px(40.)).abs() < px(2.), "and Folders takes them: {tree_before:?} → {tree_after:?}");
    let dragged = heights(&view, cx).expect("a drag sets the heights");
    assert!(dragged[Panel::OpenTabs.at()] > px(0.) && dragged[Panel::Folders.at()] > px(0.), "{dragged:?}");
    click(&view, "inbox-row", cx);

    let saved = eventually(WITHIN, "the layout in settings.toml", polled(Duration::from_millis(20)), || {
        let window = Settings::load(home.path()).ok()?.window;
        (window.left_panels.is_some() && window.left_folded.is_some()).then_some(window)
    });
    let mut collapsed = Default::default();
    let mut reloaded = LeftPanels::default();
    reloaded.restore(&saved, &mut collapsed);
    let back = reloaded.heights.expect("the heights are back");
    for (kept, back) in dragged.iter().zip(back) {
        assert!((*kept - back).abs() <= px(0.5), "heights back: {dragged:?} → {back:?}");
    }
    assert!(reloaded.is_folded(Panel::Inbox, &collapsed) && !reloaded.is_folded(Panel::OpenTabs, &collapsed) && !reloaded.is_folded(Panel::Folders, &collapsed), "{saved:?}");

    let border = bounds(&view, "left-panels-divider-2", cx).center();
    for count in [1, 2] {
        cx.simulate_event(gpui::MouseDownEvent { position: border, button: MouseButton::Left, modifiers: Modifiers::none(), click_count: count, first_mouse: false });
        cx.simulate_event(gpui::MouseUpEvent { position: border, button: MouseButton::Left, modifiers: Modifiers::none(), click_count: count });
    }
    draw(&view, cx);
    assert_eq!(heights(&view, cx), Some([px(0.); 3]), "a double-click shares the room evenly");
}

#[gpui::test]
fn a_panel_hidden_while_empty_comes_back_at_its_kept_height(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let ids = tabs(&view, 6, cx);
    drag(&view, "left-panels-divider-1", -40., cx);
    let kept = bounds(&view, "open-tabs-area", cx).size.height;
    view.update(cx, |v, cx| ids.iter().for_each(|id| v.close_tab(*id, cx)));
    draw(&view, cx);
    assert!(!keys(&view, cx).contains(&"open-tabs-row".to_string()), "no tab: no Open Tabs");
    tabs(&view, 6, cx);
    let back = bounds(&view, "open-tabs-area", cx).size.height;
    assert!((back - kept).abs() < px(2.), "back at its kept height: {kept:?} → {back:?}");
}

#[gpui::test]
fn the_tree_holds_its_least_height(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    tabs(&view, 40, cx);
    drag(&view, "left-panels-divider-1", 4000., cx);
    let least = super::HEADER * super::FOLDERS_MIN;
    let tree = bounds(&view, "tree-area", cx).size.height + bounds(&view, "search-box", cx).size.height + super::HEADER;
    assert!(tree >= least - px(2.), "Folders held at {least:?}: {tree:?}");
}
