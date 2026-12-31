use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
use supraman_claude::fake_host::{self, Trusting};
use supraman_claude::{Claude, Trust};
use supraman_core::folders::{Entries, Entry, FolderEntry};
use supraman_core::paths::on_disk;
use supraman_core::testing::{eventually, polled, wait_until};
use supraman_term::Terminal;

use super::{KEY, trust_item};
use crate::view::FleetView;
use crate::view::dock::tests::{WITHIN, draw, keys, window};
use crate::view::hand_tab::HandLaunch;
use crate::view::menu::MenuAction;

const REPO: &str = r"C:\demo\Repo";

fn click(view: &Entity<FleetView>, key: &str, button: MouseButton, cx: &mut VisualTestContext) {
    let at = view.read_with(cx, |v, _| v.hits.borrow().get(key).map(|h| h.bounds.center())).unwrap_or_else(|| panic!("{key} paints"));
    cx.simulate_mouse_down(at, button, Modifiers::none());
    cx.simulate_mouse_up(at, button, Modifiers::none());
    draw(view, cx);
}

/// `supraman.exe` as the fake host's claude (`selftest_host::dispatch`), asking for trust, beside the checkout `Repo` with its folder `Src`; its sessions end with it.
struct Asking {
    dir: tempfile::TempDir,
}

impl Asking {
    fn new(how: Trusting, view: &Entity<FleetView>, cx: &mut VisualTestContext) -> Self {
        let exe = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
        let built = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().to_path_buf();
        // a hard link stays on its drive
        let dir = tempfile::tempdir_in(&built).unwrap();
        for made in [fake_host::HOST_DIR, "plugin", "Repo/.git", "Repo/Src"] {
            std::fs::create_dir_all(dir.path().join(made)).unwrap();
        }
        std::fs::hard_link(built.join(exe("supraman")), dir.path().join(exe("claude"))).unwrap();
        let asking = Self { dir };
        fake_host::ask_trust(&asking.host(), how).unwrap();
        view.update(cx, |v, _| {
            v.lifecycle.claude = Claude::new(asking.dir.path().join(exe("claude")));
            v.plugin_dir = Some(asking.dir.path().join("plugin"));
            v.shell_args = vec!["-NoLogo".into(), "-NoProfile".into()];
        });
        asking
    }

    fn host(&self) -> PathBuf {
        self.dir.path().join(fake_host::HOST_DIR)
    }

    fn at(&self, name: &str) -> PathBuf {
        on_disk(&self.dir.path().join(name)).unwrap()
    }

    /// The first argument of each call the host saw but its listings.
    fn calls(&self) -> Vec<String> {
        fake_host::calls(&self.host()).into_iter().map(|c| c.args[0].clone()).filter(|a| a != "agents").collect()
    }

    /// A [+] tab in `Repo/Src`, its question up.
    fn refused(&self, view: &Entity<FleetView>, cx: &mut VisualTestContext) -> u64 {
        let launch = HandLaunch::new(self.at("Repo/Src"), "Src".into(), "supraman-test-has-no-claude".into());
        let tab = view.update(cx, |v, cx| {
            let tab = v.hand_claude_in(None, launch, cx);
            v.activate_tab(tab, cx);
            tab
        });
        painted(view, &format!("trust-yes-{tab}"), cx);
        tab
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        let host = self.host();
        let sessions = fake_host::records(&host);
        sessions.iter().for_each(|r| fake_host::retire(&host, &r.id));
        wait_until(WITHIN, polled(Duration::from_millis(20)), || sessions.iter().all(|r| fake_host::worker(&host, &r.id).is_none()));
    }
}

fn painted(view: &Entity<FleetView>, key: &str, cx: &mut VisualTestContext) {
    eventually(WITHIN, key, polled(Duration::from_millis(20)), || {
        draw(view, cx);
        keys(view, cx).contains(&key.to_string()).then_some(())
    });
}

fn terminal(view: &Entity<FleetView>, tab: u64, cx: &mut VisualTestContext) -> Option<Entity<Terminal>> {
    view.read_with(cx, |v, _| v.tab(tab).and_then(|t| t.terminal.clone()))
}

/// Closes `tab`'s terminal and waits for its shell's end: a running one holds the fixture's folder.
fn close(view: &Entity<FleetView>, tab: u64, cx: &mut VisualTestContext) {
    let terminal = eventually(WITHIN, "the tab's terminal", polled(Duration::from_millis(20)), || {
        draw(view, cx);
        terminal(view, tab, cx)
    });
    let shell = terminal.read_with(cx, |t, _| t.pid().map(|p| p.as_u32()));
    view.update(cx, |v, cx| v.remove_tab(tab, cx));
    wait_until(WITHIN, polled(Duration::from_millis(20)), || shell.is_none_or(|pid| !supraman_core::process::alive(pid)));
}

fn toast(view: &Entity<FleetView>, cx: &mut VisualTestContext) -> String {
    eventually(WITHIN, "the toast", polled(Duration::from_millis(20)), || {
        cx.run_until_parked();
        view.read_with(cx, |v, _| v.toast.text().map(str::to_string))
    })
}

/// The menu item's question, up for `Repo`.
fn asked(asking: &Asking, view: &Entity<FleetView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| {
        v.dialogs.trust = Some(asking.at("Repo"));
        cx.notify();
    });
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

#[gpui::test]
fn an_untrusted_folders_tab_asks_in_place_of_claude_and_cancel_closes_it(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let asking = Asking::new(Trusting::Recorded, &view, cx);
    let tab = asking.refused(&view, cx);
    for part in ["path", "covers", "cancel"] {
        assert!(keys(&view, cx).contains(&format!("trust-{part}-{tab}")), "{part}");
    }
    assert!(terminal(&view, tab, cx).is_none(), "no claude and no shell of its own");
    assert_eq!(asking.calls(), ["--bg"], "the refused launch and nothing after it");
    assert!(view.read_with(cx, |v, _| v.hand_notices.is_empty() && v.action_error.is_none()), "nothing in the sidebar");

    click(&view, &format!("trust-path-{tab}"), MouseButton::Left, cx);
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    let copied = cx.update(|_, cx| supraman_ui::clipboard::text(cx));
    assert_eq!(copied.as_deref(), Some(asking.at("Repo").to_string_lossy().as_ref()), "the repository's root as the disk spells it");

    click(&view, &format!("trust-cancel-{tab}"), MouseButton::Left, cx);
    assert!(view.read_with(cx, |v, _| v.tab(tab).is_none()));
    assert!(fake_host::handshakes(&asking.host()).is_empty(), "claude was told nothing");
}

#[gpui::test]
fn enter_trusts_the_folder_and_starts_claude_in_the_host_in_the_same_tab(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let asking = Asking::new(Trusting::Recorded, &view, cx);
    let tab = asking.refused(&view, cx);
    cx.simulate_keystrokes("enter");
    let hosted = eventually(WITHIN, "the tab's session in the host", polled(Duration::from_millis(20)), || {
        draw(&view, cx);
        view.read_with(cx, |v, _| v.tab(tab).and_then(|t| t.hosted.clone()))
    });
    let [session] = &fake_host::records(&asking.host())[..] else { panic!("one session") };
    assert_eq!((&session.id, &session.cwd), (&hosted, &asking.at("Repo/Src")), "in the folder the tab was opened in");
    assert_eq!(fake_host::handshakes(&asking.host()).len(), 1);
    assert_eq!(view.read_with(cx, |v, _| (v.tabs.len(), v.tab(tab).is_some_and(|t| t.trust.is_some()))), (1, false));
    close(&view, tab, cx);
}

#[cfg(windows)]
#[gpui::test]
fn a_tab_and_a_schedule_opened_in_another_case_start_claude_in_the_folder_as_the_disk_spells_it(cx: &mut TestAppContext) {
    use supraman_supervisor::BgSession;
    let (view, cx) = window(cx);
    let asking = Asking::new(Trusting::Recorded, &view, cx);
    fake_host::stop_asking_trust(&asking.host());
    let disk = asking.at("Repo/Src").display().to_string();
    let typed = PathBuf::from(disk.to_lowercase());
    let tab = view.update(cx, |v, cx| v.hand_claude_in(None, HandLaunch::new(typed.clone(), "Src".into(), "supraman-test-has-no-claude".into()), cx));
    eventually(WITHIN, "the tab's session in the host", polled(Duration::from_millis(20)), || {
        draw(&view, cx);
        view.read_with(cx, |v, _| v.tab(tab).and_then(|t| t.hosted.clone()))
    });

    let config = crate::upkeep::launch_config(None, None, &supraman_core::Settings::default());
    let run = BgSession { name: "fm-src-sched".into(), role: "schedule".into(), cwd: typed, repo: None, prompt: "go".into(), permission_mode: "default".into(), add_dirs: Vec::new() };
    view.read_with(cx, |v, _| v.lifecycle.claude.clone()).launch(&config.launch_spec(&run, &[])).unwrap();

    let started: Vec<String> = fake_host::calls(&asking.host()).iter().filter(|c| c.args[0] == "--bg").map(|c| c.cwd.display().to_string()).collect();
    assert_eq!(started, [disk.clone(), disk]);
    close(&view, tab, cx);
}

#[gpui::test]
fn a_trust_that_does_not_read_back_offers_retry_and_a_shell_there_with_claude_typed_not_run(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let asking = Asking::new(Trusting::Lost, &view, cx);
    let tab = asking.refused(&view, cx);
    click(&view, &format!("trust-yes-{tab}"), MouseButton::Left, cx);
    painted(&view, &format!("trust-failed-{tab}"), cx);
    assert!(terminal(&view, tab, cx).is_none(), "nothing starts in a folder claude does not trust");

    click(&view, &format!("trust-retry-{tab}"), MouseButton::Left, cx);
    eventually(WITHIN, "the second handshake and its failure", polled(Duration::from_millis(20)), || {
        draw(&view, cx);
        (fake_host::handshakes(&asking.host()).len() == 2 && keys(&view, cx).contains(&format!("trust-retry-{tab}"))).then_some(())
    });

    click(&view, &format!("trust-shell-{tab}"), MouseButton::Left, cx);
    let typed = eventually(WITHIN, "claude typed at the shell's prompt", polled(Duration::from_millis(50)), || {
        cx.executor().advance_clock(Duration::from_millis(100));
        draw(&view, cx);
        let log = terminal(&view, tab, cx)?.update(cx, |t, _| t.take_pty_write_log());
        log.into_iter().find(|w| w.starts_with(b"claude"))
    });
    assert_eq!(typed, b"claude", "no Enter");
    let (cwd, hand) = view.read_with(cx, |v, _| v.tab(tab).map(|t| (t.cwd.clone(), t.hand)).unwrap());
    assert_eq!((cwd, hand), (Some(asking.at("Repo")), false), "a plain shell in the folder to trust");
    assert_eq!(asking.calls().iter().filter(|c| *c == "--bg").count(), 1, "claude was not launched again");
    close(&view, tab, cx);
}

#[gpui::test]
fn the_menu_items_question_is_compact_and_reports_by_toast(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let asking = Asking::new(Trusting::Recorded, &view, cx);
    asked(&asking, &view, cx);
    let shown = keys(&view, cx);
    for part in ["title", "path", "yes", "cancel"] {
        assert!(shown.contains(&format!("{KEY}-{part}")), "{part}: {shown:?}");
    }
    click(&view, "trust-folder-cancel", MouseButton::Left, cx);
    assert!(fake_host::handshakes(&asking.host()).is_empty(), "Cancel trusts nothing");

    asked(&asking, &view, cx);
    click(&view, "trust-folder-yes", MouseButton::Left, cx);
    assert_eq!(toast(&view, cx), "claude trusts Repo.");
    assert_eq!(fake_host::handshakes(&asking.host()).len(), 1);
}

#[gpui::test]
fn a_menu_trust_that_fails_says_what_to_do_by_toast_alone(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let asking = Asking::new(Trusting::Refused, &view, cx);
    asked(&asking, &view, cx);
    click(&view, "trust-folder-yes", MouseButton::Left, cx);
    assert_eq!(toast(&view, cx), format!("Could not record it. Run `claude` in {} and accept the trust prompt.", asking.at("Repo").display()));
    assert_eq!(view.read_with(cx, |v, _| v.action_error.clone()), None);
}
