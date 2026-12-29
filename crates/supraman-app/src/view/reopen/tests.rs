use gpui::{Entity, TestAppContext, VisualTestContext};
use supraman_claude::{Claude, Kind, Session};
use supraman_term::{Event as TerminalEvent, Terminal};

use crate::hosted::Started;
use crate::saved_tabs::{self, Reopen, SavedTab, SavedTabs, Titles, World};
use crate::view::{FleetView, TabKind};
use crate::view::dock::tests::{shell, window};

const SID: &str = "0c10c4ed-0000-4000-8000-000000000001";
const OWN: &str = "shop · supraman · claude";

fn session(name: &str) -> Session {
    Session {
        id: SID[..8].into(),
        session_id: SID.into(),
        name: name.into(),
        cwd: std::env::temp_dir(),
        kind: Kind::Background,
        state: None,
        status: None,
        waiting_for: None,
        pid: None,
        started_at: None,
    }
}

/// A window whose host runs [`SID`] and whose `claude` is no program, with a display-only terminal to send events from.
fn hosting(cx: &mut TestAppContext) -> (Entity<FleetView>, u64, Entity<Terminal>, &mut VisualTestContext) {
    let (view, cx) = window(cx);
    let (id, terminal) = shell(&view, cx);
    view.update(cx, |v, _| {
        v.lifecycle.claude = Claude { program: "C:/no-such-folder/claude.exe".into() };
        let _ = v.lifecycle.hosted.add(SID, Started { id: SID[..8].into(), name: "supraman".into(), hand: None, stopped: false });
        let tab = v.tab_mut(id).expect("the claude tab");
        tab.title = OWN.into();
        tab.hand = true;
        tab.cwd = Some(std::env::temp_dir());
        tab.claude = Some(SID.into());
        tab.session_name = Some("supraman".into());
    });
    (view, id, terminal, cx)
}

/// The tab's label once its program sent the OSC title `title`.
fn sent(view: &Entity<FleetView>, id: u64, terminal: &Entity<Terminal>, title: &str, cx: &mut VisualTestContext) -> String {
    view.update(cx, |v, cx| {
        terminal.update(cx, |t, _| t.breadcrumb_text = title.into());
        v.on_terminal_event(id, terminal, &TerminalEvent::BreadcrumbsChanged, cx);
        v.tab(id).expect("the tab").label()
    })
}

fn saved(view: &Entity<FleetView>, cx: &mut VisualTestContext) -> SavedTabs {
    view.read_with(cx, |v, cx| v.saved_tabs(cx))
}

fn restart(view: &Entity<FleetView>, cx: &mut VisualTestContext) -> u64 {
    restart_listing(view, "supraman", cx)
}

/// The tabs saved to a file, closed, and reopened from it with the host listing the session as `name`: the claude tab.
fn restart_listing(view: &Entity<FleetView>, name: &str, cx: &mut VisualTestContext) -> u64 {
    let home = tempfile::tempdir().unwrap();
    saved_tabs::save(home.path(), &saved(view, cx)).unwrap();
    let (tabs, notice) = saved_tabs::load(home.path());
    assert_eq!(notice, None);
    let sessions = [session(name)];
    let world = World { sessions: &sessions, now: 0, targets: &[], resume_on_click: false, is_dir: &|_| true, is_file: &|_| true, has_transcript: &|_, _| false };
    let plans: Vec<_> = tabs.tabs.iter().map(|t| (t.title().to_string(), saved_tabs::plan_hosted(t, &world, &|sid| sid == SID))).collect();
    assert!(matches!(&plans[0].1, Ok(Reopen::Attach { .. })), "{plans:?}");
    view.update(cx, |v, cx| {
        v.header_ids().into_iter().for_each(|id| v.close_tab(id, cx));
        v.apply_reopen(Some((plans, tabs.active, None)), cx);
        v.tabs[0].id
    })
}

fn label(view: &Entity<FleetView>, id: u64, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| v.tab(id).expect("the tab").label())
}

#[gpui::test]
fn a_reattached_claude_tab_shows_the_title_it_showed_until_its_program_sends_one(cx: &mut TestAppContext) {
    let (view, id, terminal, cx) = hosting(cx);
    assert_eq!(sent(&view, id, &terminal, "\u{2733} supraman", cx), "\u{2733} supraman");
    let before = saved(&view, cx);

    let id = restart(&view, cx);
    assert_eq!(label(&view, id, cx), "\u{2733} supraman");
    assert_eq!(sent(&view, id, &terminal, "", cx), "\u{2733} supraman", "ConPTY's default title, read as none, leaves it");
    assert_eq!(saved(&view, cx), before, "an idle session's title outlives a second restart");
    let id = restart(&view, cx);
    assert_eq!(label(&view, id, cx), "\u{2733} supraman");

    assert_eq!(sent(&view, id, &terminal, "\u{2733} norm-importer", cx), "\u{2733} norm-importer", "a later title replaces it");
    assert_eq!(sent(&view, id, &terminal, "", cx), OWN, "a title cleared after that is the tab's own again");
}

#[gpui::test]
fn a_claude_tab_saved_without_a_program_title_shows_its_sessions_name_until_its_program_sends_one(cx: &mut TestAppContext) {
    let (view, _, terminal, cx) = hosting(cx);
    let before = saved(&view, cx);
    assert_eq!(before.tabs[0].program_title(), None, "as an older file");
    let id = restart(&view, cx);
    assert_eq!(label(&view, id, cx), "supraman");
    assert_eq!(saved(&view, cx), before, "the name is not saved as a title: a renamed session shows its new one");
    let id = restart_listing(&view, "renamed", cx);
    assert_eq!(sent(&view, id, &terminal, "", cx), "renamed", "ConPTY's default title leaves it");
    assert_eq!(sent(&view, id, &terminal, "\u{2733} norm-importer", cx), "\u{2733} norm-importer");
}

#[gpui::test]
fn a_claude_tab_of_an_unnamed_session_without_a_program_title_reopens_with_its_own(cx: &mut TestAppContext) {
    let (view, _, _, cx) = hosting(cx);
    let id = restart_listing(&view, "", cx);
    assert_eq!(label(&view, id, cx), OWN);
}

#[gpui::test]
fn a_placeholder_without_a_program_title_shows_its_saved_name_and_hands_it_on(cx: &mut TestAppContext) {
    let (view, first, _, cx) = hosting(cx);
    let parked = SavedTab::Claude { title: OWN.into(), cwd: std::env::temp_dir(), session_id: Some(SID.into()), name: "supraman".into() };
    let labels = view.update(cx, |v, cx| {
        v.close_tab(first, cx);
        let id = v.open_reopened(Reopen::Placeholder(parked), cx);
        let placeholder = v.tab(id).expect("the placeholder").label();
        v.resume_saved(id, cx);
        (placeholder, v.tabs[0].label())
    });
    assert_eq!(labels, ("supraman".to_string(), "supraman".to_string()));
}

#[gpui::test]
fn a_working_claudes_turning_mark_does_not_change_the_saved_tabs(cx: &mut TestAppContext) {
    let (view, id, terminal, cx) = hosting(cx);
    let mut at = |title: &str| {
        assert_eq!(sent(&view, id, &terminal, title, cx), title);
        saved(&view, cx)
    };
    let idle = at("\u{2733} supraman");
    assert_eq!((at("\u{25D0} supraman"), at("\u{25D1} supraman")), (idle.clone(), idle));
}

#[gpui::test]
fn a_placeholder_shows_the_title_and_hands_it_to_the_tab_its_resume_opens(cx: &mut TestAppContext) {
    let (view, first, _, cx) = hosting(cx);
    let parked = SavedTab::Claude { title: Titles::new(OWN.into(), Some("\u{2733} supraman")), cwd: std::env::temp_dir(), session_id: Some(SID.into()), name: "supraman".into() };
    let labels = view.update(cx, |v, cx| {
        v.close_tab(first, cx);
        let id = v.open_reopened(Reopen::Placeholder(parked), cx);
        let placeholder = v.tab(id).expect("the placeholder").label();
        v.resume_saved(id, cx);
        assert!(v.tab(id).is_none(), "resumed in its place");
        (placeholder, v.tabs[0].label())
    });
    assert_eq!(labels, ("\u{2733} supraman".to_string(), "\u{2733} supraman".to_string()));
}

#[gpui::test]
fn an_attached_sessions_tab_is_saved_with_the_title_it_shows(cx: &mut TestAppContext) {
    let (view, id, terminal, cx) = hosting(cx);
    view.update(cx, |v, _| v.tab_mut(id).expect("the tab").kind = TabKind::Attach { session_id: SID[..8].into() });
    sent(&view, id, &terminal, "\u{2733} worker", cx);
    let tabs = saved(&view, cx).tabs;
    assert!(matches!(tabs[0], SavedTab::Attach { .. }));
    assert_eq!((tabs[0].title(), tabs[0].program_title()), (OWN, Some("\u{2733} worker")));
}
