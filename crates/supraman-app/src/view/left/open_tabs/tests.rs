use std::path::Path;

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use supraman_claude::{Kind, Session};

use supraman_ui::dock::layout::Layout;

use super::KEY;
use crate::saved_tabs::SavedTab;
use crate::view::{FleetView, TabKind};
use crate::view::dock::tests::{draw, keys, shell, window};

const SID: &str = "0b10c4ed-0000-4000-8000-000000000001";

fn click(view: &Entity<FleetView>, key: &str, cx: &mut VisualTestContext) {
    let bounds = view.read_with(cx, |v, _| v.hits.borrow().get(key).map(|h| h.bounds)).unwrap_or_else(|| panic!("{key} paints"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    draw(view, cx);
}

/// A shell running a session parked on a permission prompt, a plain shell, and a tab whose dock holds two shells,
/// moved first in the strip so the strip's order is not the tabs' ids'.
fn three_tabs(view: &Entity<FleetView>, cx: &mut VisualTestContext) -> [u64; 4] {
    let (blocked, _) = shell(view, cx);
    let (plain, _) = shell(view, cx);
    let (docked, _) = shell(view, cx);
    let (panel, _) = shell(view, cx);
    view.update(cx, |v, cx| {
        v.sessions.push(Session {
            id: "0b10c4ed".into(),
            session_id: SID.into(),
            name: "parked".into(),
            cwd: std::env::temp_dir(),
            kind: Kind::Background,
            state: None,
            status: None,
            waiting_for: Some("permission prompt".into()),
            pid: Some(1),
            started_at: None,
        });
        v.invalidate_tree();
        v.tab_mut(blocked).expect("the blocked tab").claude = Some(SID.into());
        assert!(v.add_panel(docked, panel, cx), "the dock takes a second panel");
        v.reorder_tabs(2, 0);
        v.activate_tab(blocked, cx);
    });
    draw(view, cx);
    [blocked, plain, docked, panel]
}

#[gpui::test]
fn open_tabs_lists_every_tab_in_strip_order_with_its_session_and_its_docks_panels(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let [blocked, plain, docked, panel] = three_tabs(&view, cx);

    let rows = view.read_with(cx, |v, cx| v.open_tab_rows(cx));
    let order: Vec<(u64, usize)> = rows.iter().map(|r| (r.id, r.level)).collect();
    assert_eq!(order, [(docked, 0), (panel, 1), (blocked, 0), (plain, 0)], "strip order, the dock's other panel one level in");
    let selected: Vec<u64> = rows.iter().filter(|r| r.selected).map(|r| r.id).collect();
    assert_eq!(selected, [blocked], "the active tab's row is selected");

    let row = rows.iter().find(|r| r.id == blocked).expect("the blocked row");
    let (session, look) = row.session.as_ref().expect("the blocked tab shows its session");
    assert_eq!(session.session.session_id, SID);
    assert_eq!(crate::fleet::State::of_row(session).word(), "waiting");
    assert_eq!(look.waiting_for.as_deref(), Some("waiting for: permission prompt"));
    let warning = cx.update(|_, cx| theme::ActiveTheme::theme(cx).status().warning);
    assert_eq!(cx.update(|_, cx| look.chrome.fills(cx).rest), Some(warning.opacity(0.12)), "the blocked band");
    assert!(rows.iter().filter(|r| r.id != blocked).all(|r| r.session.is_none()), "no other tab runs a session");

    let painted = keys(&view, cx);
    for id in [docked, panel, blocked, plain] {
        assert!(painted.contains(&format!("open-tab-row-{id}")), "row {id} paints");
    }
    assert!(painted.contains(&format!("open-tab-waiting-{blocked}")), "the waiting-for line paints under the blocked row");
    assert!(!painted.iter().any(|k| k.starts_with("open-tab-waiting-") && *k != format!("open-tab-waiting-{blocked}")));

    click(&view, &format!("open-tab-row-{plain}"), cx);
    assert_eq!(view.read_with(cx, |v, _| v.active), Some(plain), "a click on a row activates its tab");
    click(&view, &format!("open-tab-row-{panel}"), cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.active, Some(docked), "a panel's row shows its tab");
        assert_eq!(v.docks.focused(docked), panel, "with that panel focused");
    });
    let rows = view.read_with(cx, |v, cx| v.open_tab_rows(cx));
    let selected: Vec<u64> = rows.iter().filter(|r| r.selected).map(|r| r.id).collect();
    assert_eq!(selected, [docked, panel], "the shown panel's row too");
}

#[gpui::test]
fn folded_open_tabs_paints_its_header_and_no_rows(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    three_tabs(&view, cx);
    click(&view, "open-tabs-row", cx);
    assert!(view.read_with(cx, |v, _| v.sidebar.collapsed.contains(KEY)), "a click on the header folds it");
    let painted = keys(&view, cx);
    assert!(painted.contains(&"open-tabs-row".to_string()));
    assert!(!painted.iter().any(|k| k.starts_with("open-tab-row-")), "folded: no rows");
    click(&view, "open-tabs-row", cx);
    assert!(keys(&view, cx).iter().any(|k| k.starts_with("open-tab-row-")), "opened again: its rows");
}

#[gpui::test]
fn open_tabs_shows_only_while_a_tab_is_open(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    draw(&view, cx);
    assert!(!keys(&view, cx).contains(&"open-tabs-row".to_string()));
}

const SAVED_SID: &str = "0b10c4ed-0000-4000-8000-000000000002";

/// A restored placeholder of a hand tab and one of a dock whose first panel is that hand tab, its session parked.
fn saved_tabs(view: &Entity<FleetView>, cx: &mut VisualTestContext) -> [u64; 2] {
    let hand = SavedTab::Claude { title: "parked".into(), cwd: std::env::temp_dir(), session_id: Some(SAVED_SID.into()), name: "parked".into() };
    let shell = SavedTab::Shell { title: "pwsh".into(), cwd: std::env::temp_dir(), shell: None };
    let dock = SavedTab::Dock { panels: vec![hand.clone(), shell], layout: Layout::Leaf(0).add(1).expect("two panels"), focused: 0 };
    let ids = view.update(cx, |v, cx| {
        v.sessions.push(Session {
            id: "0b10c4ed".into(),
            session_id: SAVED_SID.into(),
            name: "parked".into(),
            cwd: std::env::temp_dir(),
            kind: Kind::Interactive,
            state: None,
            status: None,
            waiting_for: Some("permission prompt".into()),
            pid: Some(1),
            started_at: None,
        });
        v.invalidate_tree();
        let [hand, dock] = [hand, dock].map(|saved| v.push_tab(saved.title().to_string(), TabKind::Saved(saved.clone()), saved.cwd().map(Path::to_path_buf), cx));
        [hand, dock]
    });
    draw(view, cx);
    ids
}

#[gpui::test]
fn a_restored_session_tab_shows_its_session_in_open_tabs(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let [hand, dock] = saved_tabs(&view, cx);

    let rows = view.read_with(cx, |v, cx| v.open_tab_rows(cx));
    let warning = cx.update(|_, cx| theme::ActiveTheme::theme(cx).status().warning);
    for id in [hand, dock] {
        let row = rows.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("row {id}"));
        let (session, look) = row.session.as_ref().unwrap_or_else(|| panic!("placeholder {id} shows its session"));
        assert_eq!(session.session.session_id, SAVED_SID);
        assert_eq!(crate::fleet::State::of_row(session).word(), "waiting");
        assert_eq!(look.waiting_for.as_deref(), Some("waiting for: permission prompt"));
        assert_eq!(cx.update(|_, cx| look.chrome.fills(cx).rest), Some(warning.opacity(0.12)), "the blocked band");
    }
    let painted = keys(&view, cx);
    assert!(painted.contains(&format!("open-tab-waiting-{hand}")), "the waiting-for line paints under the placeholder's row");
}
