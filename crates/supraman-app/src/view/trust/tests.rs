use std::path::{Path, PathBuf};

use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
use supraman_claude::Trust;
use supraman_core::folders::{Entries, Entry, FolderEntry};
use supraman_ui::surfaces::confirm::Answer;

use super::{KEY, question, trust_item};
use crate::hosted::Refused;
use crate::view::FleetView;
use crate::view::dock::tests::{draw, keys, window};
use crate::view::menu::{Confirmed, MenuAction};

const REPO: &str = r"C:\demo\Repo";

fn click(view: &Entity<FleetView>, key: &str, button: MouseButton, cx: &mut VisualTestContext) {
    let at = view.read_with(cx, |v, _| v.hits.borrow().get(key).map(|h| h.bounds.center())).unwrap_or_else(|| panic!("{key} paints"));
    cx.simulate_mouse_down(at, button, Modifiers::none());
    cx.simulate_mouse_up(at, button, Modifiers::none());
    draw(view, cx);
}

/// What the window says of trust: its failure's notice, and whether a question is up.
fn said(view: &Entity<FleetView>, cx: &mut VisualTestContext) -> (Option<String>, bool) {
    view.read_with(cx, |v, _| (v.action_error.clone(), v.dialogs.confirm.is_some()))
}

fn refuse(view: &Entity<FleetView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| v.host_refused(Refused { why: "not trusted".into(), untrusted: Some(REPO.into()) }, Path::new(r"C:\demo\Repo\src"), cx));
    draw(view, cx);
}

#[test]
fn the_item_asks_for_the_root_and_is_dimmed_with_why_while_unknown_or_trusted() {
    let folder = Path::new(r"C:\demo\Repo\src");
    let root = PathBuf::from(REPO);
    let ready = trust_item(folder, Some(Ok(Trust { root: root.clone(), trusted: false })));
    assert_eq!((ready.dimmed, ready.action), (None, MenuAction::TrustFolder(root.clone())), "the repository's root, never the subfolder");
    let why = |state| trust_item(folder, state).dimmed.unwrap().to_string();
    assert!(why(None).starts_with("Asking claude"));
    assert_eq!(why(Some(Ok(Trust { root, trusted: true }))), r"claude already trusts C:\demo\Repo");
    assert_eq!(why(Some(Err("no claude".into()))), "Cannot tell whether claude trusts it: no claude");
}

#[test]
fn the_question_names_the_root_and_what_trusting_allows_and_only_its_yes_trusts() {
    let asked = question(Path::new(REPO));
    for word in [REPO, "settings", "hooks", "MCP servers"] {
        assert!(asked.text.contains(word), "{word}: {}", asked.text);
    }
    assert_eq!(asked.clone().take(Answer::Yes), Some(Confirmed::TrustFolder(REPO.into())));
    assert_eq!(asked.take(Answer::No), None);
}

#[gpui::test]
fn the_notices_button_asks_first_and_a_failed_trust_shows_the_manual_step(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    refuse(&view, cx);
    refuse(&view, cx);
    assert!(!keys(&view, cx).contains(&"trust-notice-1".to_string()), "one notice per folder");

    click(&view, "trust-notice-0", MouseButton::Left, cx);
    assert_eq!(said(&view, cx), (None, true), "asked, nothing run");
    click(&view, "confirm-cancel", MouseButton::Left, cx);
    assert_eq!(said(&view, cx), (None, false), "Cancel runs nothing");

    click(&view, "trust-notice-0", MouseButton::Left, cx);
    click(&view, "confirm-yes", MouseButton::Left, cx);
    let (error, _) = said(&view, cx);
    let error = error.expect("the failure's notice");
    assert!(error.contains(&format!("run `claude` in {REPO} and accept the trust prompt")), "{error}");
    assert!(keys(&view, cx).contains(&"trust-notice-0".to_string()), "still to be trusted");
}

#[gpui::test]
fn a_trusted_folders_notice_says_the_next_tab_starts_in_the_host(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    refuse(&view, cx);
    view.update(cx, |v, cx| v.lifecycle.untrusted.update(cx, |u, _| u.trusted(Path::new(REPO))));
    draw(&view, cx);
    assert!(!keys(&view, cx).contains(&"trust-notice-0".to_string()), "nothing left to trust");
    assert!(super::notice_words(Path::new(REPO), true).contains("the next [+] tab there starts in claude's background host"));
    click(&view, "trust-dismiss-0", MouseButton::Left, cx);
    assert!(!keys(&view, cx).contains(&"trust-dismiss-0".to_string()));
}

#[gpui::test]
fn a_folder_rows_menu_reads_its_trust_and_a_read_that_fails_dims_it_with_why(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("alpha");
    std::fs::create_dir(&folder).unwrap();
    view.update(cx, |v, _| {
        v.listed.entries = Entries::new(vec![Entry::Folder(FolderEntry::new(&folder))]);
        v.invalidate_tree();
    });
    draw(&view, cx);
    click(&view, "repo-row-alpha", MouseButton::Right, cx);
    let why = view.read_with(cx, |v, _| v.dialogs.menu.as_ref().and_then(|m| m.items.iter().find(|i| i.key == KEY)?.dimmed.clone()));
    assert_eq!(why.as_deref(), Some("Cannot tell whether claude trusts it: the `claude` CLI is not on PATH"), "a test has no claude");
}
