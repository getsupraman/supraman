use std::time::Duration;

use gpui::{Entity, Modifiers, MouseButton, SharedString, TestAppContext, VisualTestContext};
use supraman_core::folders::{Entries, Entry, FolderEntry};
use supraman_ui::controls::tooltip::LAST_SHOWN;

use crate::view::FleetView;
use crate::view::dock::tests::{draw, keys, window};

const ALPHA: &str = r"C:\demo\alpha";
const BETA: &str = r"C:\demo\group\beta";

fn tree(view: &Entity<FleetView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, _| {
        v.listed.entries = Entries::new(vec![
            Entry::Folder(FolderEntry::new(ALPHA)),
            Entry::Group { name: "demo".into(), folders: vec![FolderEntry::new(BETA)] },
        ]);
        v.invalidate_tree();
    });
    draw(view, cx);
}

fn center(view: &Entity<FleetView>, key: &str, cx: &mut VisualTestContext) -> gpui::Point<gpui::Pixels> {
    view.read_with(cx, |v, _| v.hits.borrow().get(key).map(|h| h.bounds.center())).unwrap_or_else(|| panic!("{key} paints"))
}

fn tooltip_at(view: &Entity<FleetView>, key: &str, cx: &mut VisualTestContext) -> Option<SharedString> {
    let at = center(view, key, cx);
    LAST_SHOWN.with(|l| l.borrow_mut().take());
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_secs(2));
    draw(view, cx);
    LAST_SHOWN.with(|l| l.borrow().clone())
}

fn menu_keys(view: &Entity<FleetView>, row: &str, cx: &mut VisualTestContext) -> Vec<String> {
    let at = center(view, row, cx);
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    draw(view, cx);
    view.read_with(cx, |v, _| v.dialogs.menu.as_ref().map(|m| m.items.iter().map(|i| i.key.to_string()).collect()).unwrap_or_default())
}

#[gpui::test]
fn a_folder_rows_name_shows_its_full_path_and_copy_full_path_puts_it_on_the_clipboard(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    tree(&view, cx);
    let painted = keys(&view, cx);
    assert!(painted.contains(&"tree-label-repo-alpha".to_string()) && painted.contains(&"tree-label-repo-demo/beta".to_string()), "both folder rows paint: {painted:?}");

    assert_eq!(tooltip_at(&view, "tree-label-repo-alpha", cx).as_deref(), Some(ALPHA), "a top-level folder's name");
    assert_eq!(tooltip_at(&view, "tree-label-repo-demo/beta", cx).as_deref(), Some(BETA), "a group member's name");
    assert_eq!(tooltip_at(&view, "tree-label-group-demo", cx), None, "a group is no folder: no path");

    let menu = menu_keys(&view, "repo-row-demo/beta", cx);
    let at = menu.iter().position(|k| k == "open-folder").expect("Open folder");
    assert_eq!(menu.get(at + 1).map(String::as_str), Some("copy-path"), "Copy full path right after Open folder: {menu:?}");
    let copy = center(&view, "menu-copy-path", cx);
    cx.simulate_click(copy, Modifiers::none());
    draw(&view, cx);
    assert_eq!(cx.update(|_, cx| supraman_ui::clipboard::text(cx)).as_deref(), Some(BETA), "the full path copied");
    assert!(view.read_with(cx, |v, _| v.dialogs.menu.is_none()), "the menu closes");

    let group = menu_keys(&view, "group-row-demo", cx);
    assert!(!group.is_empty() && !group.iter().any(|k| k == "copy-path"), "a group's menu has no Copy full path: {group:?}");
    cx.simulate_keystrokes("escape");

    view.update(cx, |v, cx| v.search.update(cx, |s, cx| s.set_text("beta", cx)));
    draw(&view, cx);
    assert_eq!(tooltip_at(&view, "tree-label-result-repo-demo/beta", cx).as_deref(), Some(BETA), "a search result's folder name");
}
