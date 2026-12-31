//! `--selftest-shots`: the README's screenshots, from fixture sessions only (no `claude agents` listing).

use std::{
    path::{Path, PathBuf},
    sync::{OnceLock, atomic::Ordering},
    time::Duration,
};

use anyhow::{Context as _, anyhow, bail};
use supraman_core::folders::{Entries, Entry, FolderEntry, Place};
use supraman_workman::fake::{Answer, FakeWorkman};
use gpui::{AsyncWindowContext, Entity, MouseButton};
use serde_json::{Value, json};

use crate::{
    selftest::{home, remove_dir_retrying, sleep},
    view::{FleetView, MenuTarget, TabKind},
};

mod capture;
mod gallery;
mod git;

pub(crate) use capture::capture;

pub const GROUP: &str = "demo";
/// On the selftest home's drive, so the shots show a short path and none of this machine's folders.
fn shots_dir() -> PathBuf {
    let home = home();
    home.ancestors().last().unwrap_or(&home).join("supraman-shots")
}

/// The fixture's folders: a `.git` each with its branch, no repo.
fn root() -> PathBuf {
    shots_dir().join("demo")
}
const FOLDERS: [(&str, &str); 4] = [("api", "main"), ("web", "feature/login"), ("docs", "main"), ("infra", "main")];

const PROJECT: &str = "de000000-0000-4000-8000-000000000001";
const RUN: &str = "de000000-0000-4000-8000-0000000000a1";
/// The fixture folders' `origin`; the fake's project is bound to it.
const REMOTE: &str = "https://github.com/demo/shop.git";
const AS_OF: &str = "2026-11-02T10:00:00+00:00";
const SELECTED: &str = "de000000-0000-4000-8000-000000000202";

static FAKE: OnceLock<FakeWorkman> = OnceLock::new();
static OAUTH: OnceLock<std::sync::Arc<supraman_workman::fake::FakeAuth>> = OnceLock::new();

/// `SUPRAMAN_SHOTS`: where a run that takes screenshots writes them.
pub(crate) fn dir() -> Option<PathBuf> {
    std::env::var_os("SUPRAMAN_SHOTS").map(PathBuf::from)
}

const LIGHT_FILE: &str = "selftest-light.json";

/// `supraman_ui::themes::selftest_light::LIGHT` planted in `home`'s themes and painting every window; false when it cannot be planted.
pub(crate) fn light_theme(home: &Path, cx: &mut AsyncWindowContext) -> bool {
    let dir = supraman_ui::themes::themes_dir(home);
    if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join(LIGHT_FILE), supraman_ui::themes::selftest_light::LIGHT)).is_err() {
        return false;
    }
    apply_theme(Some("Selftest Light"), home, cx);
    true
}

/// The default theme painting every window again, the planted light one gone.
pub(crate) fn default_theme(home: &Path, cx: &mut AsyncWindowContext) {
    apply_theme(None, home, cx);
    std::fs::remove_file(supraman_ui::themes::themes_dir(home).join(LIGHT_FILE)).ok();
}

fn apply_theme(name: Option<&str>, home: &Path, cx: &mut AsyncWindowContext) {
    cx.update(|_, cx| {
        supraman_ui::themes::apply(cx, name, supraman_ui::themes::TerminalColors::Theme, Some(home));
    })
    .ok();
}

fn out_dir() -> anyhow::Result<PathBuf> {
    dir().ok_or_else(|| anyhow!("--selftest-shots writes to SUPRAMAN_SHOTS, which is unset"))
}

pub fn prepare() -> anyhow::Result<()> {
    std::fs::create_dir_all(out_dir()?)?;
    crate::selftest_seams::FIXTURES_ONLY.store(true, Ordering::SeqCst);
    crate::selftest::install_guards(crate::Mode::SelftestShots);
    let home = home();
    remove_dir_retrying(&home).with_context(|| format!("cannot clear {}", home.display()))?;
    std::fs::create_dir_all(&home)?;
    unsafe { std::env::set_var(supraman_core::HOME_VAR, &home) };
    let shots = shots_dir();
    if shots.exists() {
        bail!("{} exists already; --selftest-shots makes and removes it, so move it away first", shots.display());
    }
    *crate::selftest::lock() = Some(crate::selftest::Scratch { dirs: vec![shots], session_name: None, kill: Vec::new(), transcripts: Vec::new() });
    let root = root();
    for (name, branch) in FOLDERS {
        let git = root.join(name).join(".git");
        std::fs::create_dir_all(&git)?;
        std::fs::write(git.join("HEAD"), format!("ref: refs/heads/{branch}\n"))?;
    }
    let (grouped, alone) = FOLDERS.split_at(FOLDERS.len() - 1);
    let group = Entry::Group { name: GROUP.into(), folders: grouped.iter().map(|(name, _)| FolderEntry::new(root.join(name))).collect() };
    let entries = vec![group, Entry::Folder(FolderEntry::new(root.join(alone[0].0)))];
    supraman_core::folders::edit(&home, |e| {
        *e = Entries::new(entries);
        Ok(())
    })?;
    let fake = workman();
    OAUTH.set(fake.enable_oauth()).map_err(|_| anyhow!("the fake OAuth server was started twice"))?;
    crate::selftest::set_workman(fake.base())?;
    crate::signin::sign_in(&home, fake.base(), None).map_err(|e| anyhow!("signing in to the fake Workman: {e}"))?;
    println!(
        "shots: SUPRAMAN_HOME={} ; group {GROUP} and a top-level folder under {}; fake Workman at {}",
        home.display(),
        root.display(),
        fake.base()
    );
    FAKE.set(fake).map_err(|_| anyhow!("the fake Workman was started twice"))
}

fn item(id: &str, qref: &str, kind: &str, title: &str, status: &str) -> Value {
    let ref_ = qref.rsplit('/').next().unwrap_or(qref);
    let full = if kind == "project" { qref.to_string() } else { format!("{GROUP}/{qref}") };
    json!({ "id": id, "ref": ref_, "qualifiedRef": qref, "fullRef": full, "kind": kind, "title": title, "status": status })
}

/// A fixture folder's repo: every one is the demo shop's checkout.
fn fixture_repo(dir: &Path) -> Option<supraman_supervisor::MintRepo> {
    let root = root();
    dir.starts_with(&root).then(|| supraman_supervisor::MintRepo { root: root.display().to_string(), remote: Some(REMOTE.to_string()) })
}

/// The fixture's "now": its overview's `asOf`.
fn fixture_now() -> i64 {
    supraman_core::time::rfc3339_ms(AS_OF).unwrap_or_default()
}

fn workman() -> FakeWorkman {
    let project = item(PROJECT, GROUP, "project", "Demo shop", "in_progress");
    let run = item(RUN, "checkout", "run", "Checkout flow", "in_progress");
    let task = |n: &str, title: &str, status: &str| item(&format!("de000000-0000-4000-8000-00000000020{n}"), &format!("checkout/{n}"), "task", title, status);
    let row = |n: &str, title: &str, status: &str, criteria: (u32, u32)| {
        json!({ "item": task(n, title, status), "depth": 1, "hasChildren": false, "criteria": { "checked": criteria.0, "total": criteria.1 }, "blockedBy": [], "flags": [] })
    };
    let mut verified = row("1", "Payment provider adapter", "done", (3, 3));
    verified["verification"] = json!({ "passed": true, "runBy": "orchestrator", "at": "2026-11-02T08:00:00+00:00" });
    let board = json!({
        "asOf": "2026-11-02T10:00:00+00:00", "seq": 10, "run": run, "project": project,
        "rows": [verified, row("2", "Login form validation", "blocked", (1, 4)), row("3", "Order summary page", "in_progress", (0, 2)),
                 row("4", "Receipt email", "open", (0, 0)), row("5", "Refunds from the admin view", "open", (0, 0))]
    });
    let claim = json!({ "item": task("3", "Order summary page", "in_progress"), "run": run, "role": "worker", "agent": "demo-web", "tree": r"C:\src\demo\web",
                        "session": { "id": "s1", "name": "demo-web", "role": "worker", "claudeSessionId": "d0000003-0000-4000-8000-00000000de00", "firstSeenAt": "x", "lastSeenAt": "x" },
                        "acquiredAt": "2026-11-02T09:30:00+00:00", "heartbeatAt": "2026-11-02T09:55:00+00:00", "expiresAt": "2026-11-02T10:26:00+00:00", "expired": false });
    let overview = json!({
        "asOf": "2026-11-02T10:00:00+00:00", "seq": 10, "workingNow": [claim],
        "honesty": { "doneUnverified": 0, "forced": 1, "ungated": 0, "followupsOpen": 3 },
        "projects": [{ "item": project, "rollup": { "total": 5, "done": 1, "inProgress": 1, "blocked": 1, "open": 2 }, "repos": [{ "kind": "remote", "key": "github.com/demo/shop" }],
                       "runs": [{ "item": run, "rollup": { "total": 5, "done": 1, "inProgress": 1, "blocked": 1, "open": 2 } }] }]
    });
    let selected = json!({
        "asOf": "2026-11-02T10:00:00+00:00", "seq": 10, "item": task("2", "Login form validation", "blocked"), "path": [project, run],
        "intent": "The login form says what is wrong with an entry before it is sent.", "verifyCmd": "npm test -- login",
        "openedAt": "2026-11-01T09:00:00+00:00",
        "criteria": [{ "id": "c1", "text": "an empty field is named", "checked": true, "evidence": "login.test.ts: 4 cases" },
                     { "id": "c2", "text": "a wrong password keeps the name typed", "checked": false },
                     { "id": "c3", "text": "the session API answers the check", "checked": false },
                     { "id": "c4", "text": "screen reader announces the error", "checked": false }],
        "notes": [{ "id": "n1", "kind": "question", "body": "Waits for the session API.", "createdAt": "2026-11-02T09:10:00+00:00" }]
    });
    let prompts = |scope: Value, list: Value| json!({ "asOf": "2026-11-02T10:00:00+00:00", "seq": 10, "scope": scope, "prompts": list }).to_string();
    let rows = vec![
        json!({ "key": "question:t1", "kind": "question", "item": task("1", "Payment provider adapter", "in_progress"), "run": run,
                "what": "Card or invoice first?", "since": "2026-11-02T09:40:00+00:00", "call": "" }),
        json!({ "key": "blocked:t2", "kind": "blocked", "item": task("2", "Login form validation", "blocked"), "run": run,
                "what": "Blocked: waits for the session API", "since": "2026-11-02T09:10:00+00:00", "call": "" }),
    ];
    let inbox = json!({ "asOf": "2026-11-02T10:00:00+00:00", "seq": 10, "rows": rows }).to_string();
    let event = |seq: i64, at: &str, n: &str, title: &str, status: &str, kind: &str, summary: &str| {
        json!({ "seq": seq, "at": at, "item": task(n, title, status), "run": run, "actor": "demo-web", "role": "worker", "kind": kind, "summary": summary })
    };
    let journal = json!({ "asOf": "2026-11-02T10:00:00+00:00", "seq": 10, "cursor": 10, "hasMore": false, "events": [
        event(5, "2026-11-01T16:20:00+00:00", "1", "Payment provider adapter", "done", "verification", "checkout/1 green by orchestrator: 12 passed"),
        event(6, "2026-11-01T16:21:00+00:00", "1", "Payment provider adapter", "done", "transition", "checkout/1 review → done"),
        event(7, "2026-11-02T09:10:00+00:00", "2", "Login form validation", "blocked", "transition", "checkout/2 in_progress → blocked"),
        event(8, "2026-11-02T09:30:00+00:00", "3", "Order summary page", "in_progress", "claim", "checkout/3 claimed by demo-web for 30m"),
        event(9, "2026-11-02T09:40:00+00:00", "1", "Payment provider adapter", "in_progress", "note", "question: card or invoice first?")
    ] }).to_string();
    FakeWorkman::start(vec![
        ("/health".into(), Answer::text("Healthy")),
        (format!("/api/v1/inbox?project={PROJECT}"), Answer::json(inbox)),
        (format!("/api/v1/journal?scope={PROJECT}&limit=150"), Answer::json(journal)),
        (format!("/api/v1/prompts?scope={PROJECT}"), Answer::json(prompts(project.clone(), json!([{ "key": "continue", "label": "Continue", "count": null, "text": "Continue project `demo`." },
                                                                                                   { "key": "cleanup", "label": "Clean up", "count": 2, "text": "Clean up project `demo`." }])))),
        ("/api/v1/overview".into(), Answer::json(overview.to_string())),
        (format!("/api/v1/runs/{RUN}/board"), Answer::json(board.to_string())),
        (format!("/api/v1/items/{SELECTED}"), Answer::json(selected.to_string())),
        (
            format!("/api/v1/prompts?scope={RUN}"),
            Answer::json(prompts(run.clone(), json!([{ "key": "resume", "label": "Resume", "count": null, "text": "Resume run `checkout`." },
                                                      { "key": "finalize", "label": "Finalize run", "count": 1, "text": "Finalize run `checkout`." }]))),
        ),
        (format!("/api/v1/prompts?scope={SELECTED}"), Answer::json(prompts(task("2", "Login form validation", "blocked"), json!([{ "key": "unblock", "label": "Unblock", "count": 1, "text": "Unblock `checkout/2`." }])))),
    ])
}

fn rows() -> anyhow::Result<Vec<supraman_claude::Session>> {
    let now = supraman_claude::now_ms();
    let pid = std::process::id();
    let row = |id: &str, name: &str, folder: &str, kind: &str, state: &str, status: &str, waiting: Option<&str>, age_min: i64| {
        let cwd = root().join(folder);
        let mut v = serde_json::json!({
            "id": id,
            "sessionId": format!("{id}-0000-4000-8000-00000000de00"),
            "name": name,
            "cwd": cwd,
            "kind": kind,
            "startedAt": now - age_min * 60_000,
            "state": state,
            "status": status,
            "pid": pid,
        });
        if let Some(w) = waiting {
            v["waitingFor"] = w.into();
        }
        v
    };
    let elsewhere = |id: &str, name: &str, dir: &str, kind: &str, state: &str, status: &str, age_min: i64| {
        let mut v = row(id, name, "", kind, state, status, None, age_min);
        v["cwd"] = serde_json::json!(home().join(dir));
        v
    };
    let json = serde_json::Value::Array(vec![
        row("d0000002", "demo-api", "api", "background", "working", "busy", None, 42),
        row("d0000003", "demo-web", "web", "background", "blocked", "waiting", Some("permission prompt"), 17),
        row("d0000004", "demo-docs", "docs", "background", "working", "idle", None, 63),
        row("d0000005", "refactor-auth", "api", "interactive", "working", "busy", None, 8),
        row("d0000006", "demo-infra", "infra", "background", "stopped", "idle", None, 240),
        elsewhere("d00000a7", "release-notes", "notes", "background", "working", "idle", 12),
        elsewhere("d00000a8", "try-a-crate", "scratch", "interactive", "working", "busy", 95),
    ]);
    Ok(supraman_claude::parse(&json.to_string())?)
}

pub async fn run(view: &Entity<FleetView>, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let out = out_dir()?;
    let fixtures = rows()?;
    let count = fixtures.len();
    view.update(cx, |v, cx| v.work_inbox.update(cx, |inbox, _| inbox.use_repo_of(fixture_repo)));
    view.read_with(cx, |v, _| v.polls.injected.lock().unwrap_or_else(|e| e.into_inner()).extend(fixtures));
    crate::selftest::until(view, cx, Duration::from_secs(20), "the fixture sessions in the tree", |v| {
        let tree = v.tree();
        (tree.rows().count() >= count).then_some(())
    })
    .await?;
    sleep(cx, Duration::from_millis(1500)).await;
    let main = capture(out.join("supraman-main.png"), None, cx).await?;
    println!("shot: {}", main.display());
    let target = MenuTarget::Session {
        entry: GROUP.to_string(),
        place: format!("{GROUP}/api"),
        session_id: "d0000002-0000-4000-8000-00000000de00".to_string(),
    };
    let tab = view.update(cx, |v, cx| v.open_details(target, cx)).ok_or_else(|| anyhow!("no Details tab for demo-api"))?;
    sleep(cx, Duration::from_millis(1500)).await;
    let details = capture(out.join("supraman-details.png"), None, cx).await?;
    println!("shot: {}", details.display());
    view.update(cx, |v, cx| v.close_tab(tab, cx));
    inbox(view, &out, cx).await?;
    schedules(view, &out, cx).await?;
    sidebar_shown(view, &out, cx).await?;
    open_tabs(view, &out, cx).await?;
    trust(view, &out, cx).await?;
    group_dialogs(view, &out, cx).await?;
    subfolders(view, &out, cx).await?;
    other_sessions(view, &out, cx).await?;

    let work = view.update(cx, |v, cx| {
        let tab = v.open_work(crate::work_view::Target::Group(GROUP.into()), cx);
        match v.tab(tab).map(|t| &t.kind) {
            Some(TabKind::Work(work)) => Some(work.clone()),
            _ => None,
        }
    });
    let work = work.ok_or_else(|| anyhow!("no Work tab for {GROUP}"))?;
    work.update(cx, |w, _| w.now = fixture_now);
    crate::selftest::until(view, cx, Duration::from_secs(10), "the Work tab's rows", |v| v.hits.borrow().contains_key("work-row-checkout/2").then_some(())).await?;
    work.update(cx, |w, cx| w.select(SELECTED.to_string(), cx));
    crate::selftest::until(view, cx, Duration::from_secs(10), "the selected item in the detail", |v| v.hits.borrow().contains_key("work-pill-checkout/2=stop").then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-work.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, "work-tab-evidence", cx).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-work-evidence.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, "work-tab-overview", cx).await?;
    work_pages(view, &work, &out, cx).await?;
    git::shot(view, &out, cx).await?;
    git_palette(view, &out, cx).await?;
    tab_overflow(view, &out, cx).await?;
    settings_pages(view, &out, cx).await?;
    gallery::shots(&out, cx).await
}

/// demo-api attached in its tab: its sidebar row in the selected fill with the focus colour's left edge.
async fn sidebar_shown(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let session_id = "d0000002-0000-4000-8000-00000000de00";
    let saved = crate::saved_tabs::SavedTab::Attach {
        title: "demo · api · demo-api".into(),
        cwd: root().join("api"),
        id: "d0000002".into(),
        session_id: Some(session_id.into()),
        name: "demo-api".into(),
    };
    let tab = view.update(cx, |v, cx| v.open_placeholder(saved, cx));
    let marked = format!("marked-{session_id}");
    crate::selftest::until(view, cx, Duration::from_secs(10), "demo-api's row shown", |v| v.hits.borrow().keys().any(|k| k.starts_with(&marked)).then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-sidebar-shown.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    view.update(cx, |v, cx| v.close_tab(tab, cx));
    Ok(())
}

/// A [+] tab asking for its folder's trust, then its failure, and Trust folder for claude…'s dialog.
async fn trust(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    for (failed, key, name) in [(false, "trust-yes", "supraman-trust-tab.png"), (true, "trust-retry", "supraman-trust-tab-failed.png")] {
        let tab = view.update(cx, |v, cx| v.shot_trust_tab(root(), root().join("api"), failed, cx));
        let button = format!("{key}-{tab}");
        crate::selftest::until(view, cx, Duration::from_secs(10), "the tab's trust question", |v| v.shown(&button).then_some(())).await?;
        crate::selftest::drawn(cx).await?;
        println!("shot: {}", capture(out.join(name), None, cx).await?.display());
        view.update(cx, |v, cx| v.close_tab(tab, cx));
    }
    view.update(cx, |v, cx| {
        v.dialogs.trust = Some(root());
        cx.notify();
    });
    crate::selftest::until(view, cx, Duration::from_secs(10), "the menu item's trust question", |v| v.shown("trust-folder-yes").then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    println!("shot: {}", capture(out.join("supraman-trust-dialog.png"), None, cx).await?.display());
    crate::selftest::click(view, "trust-folder-cancel", cx).await
}

/// Open Tabs over the tree: demo-web's tab parked on its permission prompt, a Details tab, and a dock of two shells.
async fn open_tabs(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let shell = |title: &str| crate::saved_tabs::SavedTab::Shell { title: title.into(), cwd: root().join("api"), shell: None };
    let opened = view.update(cx, |v, cx| {
        let web = v.shot_session_tab("demo · web · demo-web".into(), "d0000003-0000-4000-8000-00000000de00", cx);
        let (left, right) = (v.open_placeholder(shell("api · pwsh"), cx), v.open_placeholder(shell("api · cmd"), cx));
        v.add_panel(left, right, cx);
        let details = v.open_details(MenuTarget::Group(GROUP.into()), cx);
        [Some(web), Some(left), details]
    });
    let opened: Vec<u64> = opened.into_iter().flatten().collect();
    let waiting = format!("open-tab-waiting-{}", opened[0]);
    crate::selftest::until(view, cx, Duration::from_secs(10), "Open Tabs with demo-web waiting", |v| v.hits.borrow().contains_key(&waiting).then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-open-tabs.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    sidebar_panels(view, out, cx).await?;
    view.update(cx, |v, cx| opened.into_iter().for_each(|id| v.close_tab(id, cx)));
    Ok(())
}

/// The sidebar's three panels: the Inbox with a schedule's card, Open Tabs folded to its header, then Folders.
async fn sidebar_panels(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    view.update(cx, |v, cx| {
        v.scheduling.sync_errors.insert(format!("{GROUP}/nightly"), "Task Scheduler refused the task: access is denied".to_string());
        cx.notify();
    });
    crate::selftest::until(view, cx, Duration::from_secs(10), "the Inbox panel", |v| v.hits.borrow().contains_key("inbox-row").then_some(())).await?;
    crate::selftest::click(view, "open-tabs-row", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "Open Tabs folded", |v| (!v.hits.borrow().contains_key("open-tabs-area")).then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-sidebar-panels.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, "open-tabs-row", cx).await?;
    view.update(cx, |v, cx| {
        v.scheduling.sync_errors.clear();
        cx.notify();
    });
    crate::selftest::until(view, cx, Duration::from_secs(10), "Open Tabs open again", |v| v.hits.borrow().contains_key("open-tabs-area").then_some(())).await
}

/// Other sessions opened at the tree's bottom: the sessions outside every listed folder, each with its folder's name.
async fn other_sessions(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let row = "session-row-d00000a7-0000-4000-8000-00000000de00";
    crate::selftest::click(view, "unlisted-row", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "Other sessions' rows", |v| v.shown(row).then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-other-sessions.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, "unlisted-row", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "Other sessions folded again", |v| (!v.shown(row)).then_some(())).await
}

/// Rename on a group's row, its name selected in the field in place, then Remove Group's dialog over the dimmed window, each closed again.
async fn group_dialogs(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let run = |action: crate::view::MenuAction, cx: &mut AsyncWindowContext| cx.update(|window, cx| view.update(cx, |v, cx| v.run_action(action, window, cx)));
    run(crate::view::MenuAction::RenameGroup(GROUP.into()), cx)?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "Rename's field on the group's row", |v| v.hits.borrow().contains_key(crate::view::folder_edits::FIELD).then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-rename-group.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::keys::keystroke(cx, "escape", None, gpui::Modifiers::default())?;
    crate::selftest::until_app(view, cx, Duration::from_secs(10), "Rename's field closed", |v, cx| v.group_editing(cx).is_none().then_some(())).await?;
    run(crate::view::MenuAction::RemoveGroup(GROUP.into()), cx)?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "Remove Group's question", |v| v.hits.borrow().contains_key("confirm-alt").then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-remove-group.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    if let Some(home) = view.read_with(cx, |v, _| v.home.clone()) {
        crate::selftest_schedules::themed_shots(&home, "supraman-remove-group", cx).await;
    }
    crate::selftest::click(view, "confirm-cancel", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the question gone", |v| v.dialogs.confirm.is_none().then_some(())).await?;
    Ok(())
}

/// infra showing its sub folders: a repo with its branch, plain folders by name, one holding a session; no dot or build folder.
async fn subfolders(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let infra = root().join("infra");
    for dir in ["terraform", "scripts", "node_modules", ".cache"] {
        std::fs::create_dir_all(infra.join(dir))?;
    }
    let charts = infra.join("charts").join(".git");
    std::fs::create_dir_all(&charts)?;
    std::fs::write(charts.join("HEAD"), "ref: refs/heads/release/1.4
")?;
    let session_id = "d0000007-0000-4000-8000-00000000de00";
    let session = serde_json::json!([{ "id": "d0000007", "sessionId": session_id, "name": "infra-plan", "cwd": infra.join("terraform"), "kind": "background",
                                        "startedAt": supraman_claude::now_ms() - 5 * 60_000, "state": "working", "status": "busy", "pid": std::process::id() }]);
    let injected = supraman_claude::parse(&session.to_string())?;
    view.read_with(cx, |v, _| v.polls.injected.lock().unwrap_or_else(|e| e.into_inner()).extend(injected));
    let pos = view.read_with(cx, |v, _| v.tree().folder("infra").and_then(|f| f.pos)).ok_or_else(|| anyhow!("no listed infra row"))?;
    let run_on = |path: &Path, show: bool, cx: &mut AsyncWindowContext| {
        let action = crate::view::MenuAction::ShowSubfolders { pos, path: path.to_path_buf(), show };
        cx.update(|window, cx| view.update(cx, |v, cx| v.run_action(action, window, cx)))
    };
    let run = |show: bool, cx: &mut AsyncWindowContext| run_on(&infra, show, cx);
    run(true, cx)?;
    view.update(cx, |v, _| v.polls.poll_nudge.wake());
    let row = format!("session-row-{session_id}");
    crate::selftest::until(view, cx, Duration::from_secs(15), "infra's sub folders and infra-plan under terraform", |v| {
        let hits = v.hits.borrow();
        (hits.contains_key("repo-row-infra/charts") && hits.contains_key("repo-row-infra/terraform") && hits.contains_key(&row)).then_some(())
    })
    .await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-subfolders.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    schedules_anywhere(view, &infra, out, cx).await?;
    excluded(view, pos, &infra.join("scripts"), out, cx).await?;
    let terraform = infra.join("terraform");
    std::fs::create_dir_all(terraform.join("modules"))?;
    run_on(&terraform, true, cx)?;
    crate::selftest::until(view, cx, Duration::from_secs(15), "terraform's modules two levels in", |v| v.hits.borrow().contains_key("repo-row-infra/terraform/modules").then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-subfolders-deep.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    run_on(&terraform, false, cx)?;
    run(false, cx)?;
    view.read_with(cx, |v, _| v.polls.injected.lock().unwrap_or_else(|e| e.into_inner()).retain(|s| s.session_id != session_id));
    view.update(cx, |v, _| v.polls.poll_nudge.wake());
    crate::selftest::until(view, cx, Duration::from_secs(15), "infra's sub folders hidden", |v| (!v.hits.borrow().contains_key("repo-row-infra/terraform")).then_some(())).await?;
    Ok(())
}

/// A schedule of infra's shown terraform under its row, and one of a folder below it with no row under Other schedules.
async fn schedules_anywhere(view: &Entity<FleetView>, infra: &Path, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let (terraform, modules) = (infra.join("terraform"), infra.join("terraform").join("modules"));
    let filed = [(&terraform, "plan", "Nightly plan"), (&modules, "lint", "Module lint")];
    for (folder, id, name) in filed {
        let s: supraman_core::schedule::Schedule = serde_json::from_value(json!({
            "id": id, "name": name, "trigger": {"kind": "daily", "at": "07:30"}, "action": {"kind": "session", "prompt": {"text": "Check it."}}
        }))?;
        supraman_core::schedule::edit(&home(), folder, |all| {
            all.push(s);
            Ok(())
        })?;
    }
    let key = |p: &Path| supraman_core::schedule::folder_key(p);
    let (under, apart) = (format!("schedules-row-{}", key(&terraform)), format!("sched-row-{}/lint", key(&modules)));
    crate::selftest::until(view, cx, Duration::from_secs(10), "terraform's Schedules and Other schedules", |v| {
        (v.shown(&under) && v.shown(&format!("sched-row-{}/plan", key(&terraform))) && v.shown("other-schedules-row") && v.shown(&apart) && v.shown(&format!("sched-folder-{}/lint", key(&modules)))).then_some(())
    })
    .await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "Show sub folders' toast gone", |v| v.toast.text().is_none().then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-schedules-anywhere.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    for (folder, ..) in filed {
        std::fs::remove_file(supraman_core::schedule::file_path(&home(), &key(folder))?)?;
    }
    crate::selftest::until(view, cx, Duration::from_secs(10), "the schedules gone", |v| (!v.shown("other-schedules-row")).then_some(())).await
}

/// infra's scripts excluded and the stopped sessions shown: its row translucent among infra's sub folders, hovered; then included.
async fn excluded(view: &Entity<FleetView>, pos: supraman_core::folders::Pos, child: &Path, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let run = |action: crate::view::MenuAction, cx: &mut AsyncWindowContext| cx.update(|window, cx| view.update(cx, |v, cx| v.run_action(action, window, cx)));
    let shown = view.update(cx, |v, cx| {
        cx.notify();
        std::mem::replace(&mut v.show_stopped, true)
    });
    run(crate::view::MenuAction::ExcludeFolder { pos, path: child.to_path_buf() }, cx)?;
    let row = crate::selftest::until(view, cx, Duration::from_secs(15), "infra's scripts translucent", |v| v.hits.borrow().get("excluded-row-infra/scripts").map(|h| h.bounds)).await?;
    mv(row.center(), cx)?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-subfolders-excluded.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    mv(gpui::Point::default(), cx)?;
    run(crate::view::MenuAction::IncludeFolder { pos, path: child.to_path_buf() }, cx)?;
    crate::selftest::until(view, cx, Duration::from_secs(15), "infra's scripts included", |v| v.hits.borrow().contains_key("repo-row-infra/scripts").then_some(())).await?;
    view.update(cx, |v, cx| {
        v.show_stopped = shown;
        cx.notify();
    });
    Ok(())
}

/// The settings window on Appearance: its page list row in the selected fill.
async fn settings_pages(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    use crate::settings_window::page;
    view.update(cx, |v, cx| v.open_settings_at(Some(page::APPEARANCE), cx));
    let handle = crate::selftest::until_with(cx, Duration::from_secs(10), "the settings window on Appearance, its settings read", |cx| {
        let handle = view.read_with(cx, |v, _| v.settings_window)?;
        handle.read_with(cx, |s, _| s.page() == page::APPEARANCE && s.loaded()).ok().filter(|ready| *ready).map(|_| handle)
    })
    .await?;
    crate::selftest_left::shown_and_painted(handle, cx).await?;
    let shot = capture(out.join("supraman-settings-pages.png"), Some("Supraman Settings"), cx).await?;
    println!("shot: {}", shot.display());
    settings_sessions(handle, out, cx).await?;
    view.update(cx, |v, cx| v.close_settings(cx));
    crate::selftest::until_with(cx, Duration::from_secs(10), "the settings window closed", |cx| handle.read_with(cx, |_, _| ()).is_err().then_some(())).await
}

/// The Appearance theme list holding the focus ring, then the Sessions page's Medium buttons, Run as administrator's holding it: the look René judges, which no unit test shows.
async fn settings_sessions(handle: gpui::WindowHandle<crate::settings_window::SettingsView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    use crate::settings_window::page;
    if !handle.update(cx, |s, window, cx| s.focus_control("settings-theme-list", window, cx))? {
        bail!("the Appearance page painted no settings-theme-list");
    }
    crate::selftest::drawn_in(handle.into(), cx).await.map_err(|e| anyhow!("settings window: {e}"))?;
    let shot = capture(out.join("supraman-settings-theme-list.png"), Some("Supraman Settings"), cx).await?;
    println!("shot: {}", shot.display());
    handle.update(cx, |s, _, cx| s.show(page::SESSIONS, cx))?;
    crate::selftest::drawn_in(handle.into(), cx).await.map_err(|e| anyhow!("settings window: {e}"))?;
    let focused = handle.update(cx, |s, window, cx| s.focus_control("settings-run-as-admin", window, cx))?;
    if !focused {
        bail!("the Sessions page painted no settings-run-as-admin");
    }
    crate::selftest::drawn_in(handle.into(), cx).await.map_err(|e| anyhow!("settings window: {e}"))?;
    let shot = capture(out.join("supraman-settings-sessions.png"), Some("Supraman Settings"), cx).await?;
    println!("shot: {}", shot.display());
    Ok(())
}

/// Twenty more tabs than the strip holds: the last one active beside the + ⌄ at the room's right edge, the left edge faded.
async fn tab_overflow(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let cwd = home();
    let opened: Vec<u64> = view.update(cx, |v, cx| {
        (1..=20).map(|n| v.open_placeholder(crate::saved_tabs::SavedTab::Shell { title: format!("shell {n:02}"), cwd: cwd.clone(), shell: None }, cx)).collect()
    });
    let fade = format!("{}-fade-left", supraman_ui::tabs::STRIP);
    view.read_with(cx, |v, _| v.hits.borrow_mut().remove(&fade));
    let last = format!("tab-{}", opened[opened.len() - 1]);
    crate::selftest::until(view, cx, Duration::from_secs(10), "the strip overflowing, its last tab whole in view", |v| {
        let hits = v.hits.borrow();
        (hits.contains_key(&fade) && hits.get(&last)?.fully_visible() && hits.get("new-shell")?.fully_visible()).then_some(())
    })
    .await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-tabs-overflow.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    view.update(cx, |v, cx| opened.into_iter().for_each(|id| v.close_tab(id, cx)));
    Ok(())
}

/// A folder's Schedules under its row: a pending schedule of the api folder, saved as `sm schedule add` saves one.
async fn schedules(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let api = root().join("api");
    let s: supraman_core::schedule::Schedule = serde_json::from_value(json!({
        "id": "nightly", "name": "Nightly gate", "trigger": {"kind": "daily", "at": "09:00"}, "action": {"kind": "session", "prompt": {"text": "Run the gate."}}
    }))?;
    supraman_core::schedule::edit(&home(), &api, |all| {
        all.push(s);
        Ok(())
    })?;
    let key = supraman_core::schedule::folder_key(&api);
    let (group, row) = (format!("schedules-row-{key}"), format!("sched-row-{key}/nightly"));
    crate::selftest::until(view, cx, Duration::from_secs(10), "the api folder's Schedules under its row", |v| (v.shown(&group) && v.shown(&row)).then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-schedules.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    remove_folder_dialog(view, &api, out, cx).await?;
    supraman_core::schedule::edit(&home(), &api, |all| {
        all.clear();
        Ok(())
    })?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the schedule gone", |v| v.schedule_row(&key, "nightly").is_none().then_some(())).await?;
    Ok(())
}

/// Remove Folder on api while its schedule would lose its row: the dialog with its tick box, then ticked; cancelled.
async fn remove_folder_dialog(view: &Entity<FleetView>, api: &Path, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let key = crate::view::folder_edits::REMOVE_KEY;
    let pos = view.read_with(cx, |v, _| v.tree().folders().find(|(_, f)| f.path == api && f.listed()).and_then(|(_, f)| f.pos)).ok_or_else(|| anyhow!("no api row"))?;
    let action = crate::view::MenuAction::RemoveFolder { pos, path: api.to_path_buf() };
    cx.update(|window, cx| view.update(cx, |v, cx| v.run_action(action, window, cx)))?;
    let tick = format!("{key}-tick");
    crate::selftest::until(view, cx, Duration::from_secs(10), "Remove Folder's question", |v| v.shown(&tick).then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-remove-folder.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, &tick, cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the tick box ticked", |v| v.dialogs.remove.as_ref().is_some_and(|q| q.delete).then_some(())).await?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-remove-folder-ticked.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, &format!("{key}-cancel"), cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the question gone", |v| v.dialogs.remove.is_none().then_some(())).await
}

/// The Inbox with a schedule's notice beside Workman's cards: the two owners of `supraman_ui::patterns::inbox_card`.
async fn inbox(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    view.update(cx, |v, cx| {
        v.scheduling.sync_errors.insert(format!("{GROUP}/nightly"), "Task Scheduler refused the task: access is denied".to_string());
        cx.notify();
    });
    let sync = format!("inbox-sync-card-{GROUP}/nightly");
    crate::selftest::until(view, cx, Duration::from_secs(10), "a schedule's Inbox card", |v| v.hits.borrow().contains_key(&sync).then_some(())).await?;
    let shot = capture(out.join("supraman-inbox.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    view.update(cx, |v, cx| {
        v.work_inbox.read(cx).scroll.scroll_to_bottom();
        cx.notify();
    });
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-inbox-end.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    view.update(cx, |v, cx| {
        v.work_inbox.read(cx).scroll.set_offset(gpui::Point::default());
        v.scheduling.sync_errors.clear();
        cx.notify();
    });
    Ok(())
}

/// The Work tab's Overview, Activity and the open Ctrl+P palette.
async fn work_pages(view: &Entity<FleetView>, work: &Entity<crate::work_view::WorkView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    use crate::work_view::Page;
    work.update(cx, |w, cx| w.show_page(Page::Overview, cx));
    crate::selftest::until(view, cx, Duration::from_secs(10), "the Overview's projects and Working now's Open", |v| {
        let hits = v.hits.borrow();
        (hits.contains_key("work-prompt-project-demo-cleanup") && hits.contains_key("work-working-open-checkout/3")).then_some(())
    })
    .await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-work-overview.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    work.update(cx, |w, cx| w.show_page(Page::Activity, cx));
    crate::selftest::until(view, cx, Duration::from_secs(10), "the Activity's events", |v| v.hits.borrow().contains_key("work-activity-9").then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-work-activity.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    cx.update(|window, cx| work.update(cx, |w, cx| w.open_palette(window, cx)))?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the palette's rows", |v| v.hits.borrow().contains_key("work-find-selected").then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-work-palette.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    cx.update(|window, cx| work.update(cx, |w, cx| w.close_palette(window, cx)))?;
    Ok(())
}

/// A Git tab of a fixture repo with its Ctrl+P palette open.
async fn git_palette(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let parent = home().join("git-fixture");
    std::fs::create_dir_all(&parent)?;
    let fixture = cx.background_executor().spawn(async move { supraman_gitman::fixture::Fixture::new_in(&parent) }).await;
    let dir = fixture.dir.clone();
    view.update(cx, |v, cx| v.open_git(dir.clone(), "Git · shop".into(), cx));
    let git = crate::selftest::until_app(view, cx, Duration::from_secs(20), "the Git tab", |v, cx| crate::selftest_git::git_tabs(v, cx, &dir).first().map(|(_, g)| g.clone())).await?;
    crate::selftest::until(view, cx, Duration::from_secs(20), "the graph's rows", |v| v.hits.borrow().contains_key("git-row-0").then_some(())).await?;
    cx.update(|window, cx| git.update(cx, |g, cx| g.open_find(None, window, cx)))?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the Git palette's rows", |v| v.hits.borrow().contains_key("git-find-selected").then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-palette.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    cx.update(|_, cx| git.update(cx, |g, cx| g.close_find(cx)))?;
    git::message(view, &git, fixture.sha("ahead"), out, cx).await?;
    git_wip(view, &git, out, cx).await?;
    git_add_remote(view, out, cx).await?;
    git_add_worktree(view, out, cx).await?;
    git_prompt(view, out, cx).await?;
    git_agent(view, &dir, &fixture.worktree, out, cx).await?;
    git_worktree_tab(view, &dir, &fixture.worktree, out, cx).await?;
    git_pills(view, out, cx).await?;
    git_focus(view, out, cx).await?;
    drop(fixture);
    Ok(())
}

/// A session working in the same tab's worktree: its agent row, its page as the fleet gives it, and the sidebar's menu on a right-click;
/// two in the other worktree: their agent rows stacked on its row. The page and the menu come from `FleetView`, which no unit test builds.
async fn git_agent(view: &Entity<FleetView>, dir: &Path, side: &Path, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let folder = dir.to_path_buf();
    cx.background_executor()
        .spawn(async move { supraman_core::folders::edit(&home(), |e| e.add_folder(&folder, &Place::Group { name: GROUP.into(), index: usize::MAX })) })
        .await
        .context("adding the Git fixture to the demo group")?;
    let session = json!([{
        "id": "d0000007",
        "sessionId": "d0000007-0000-4000-8000-00000000de00",
        "name": "demo-shop",
        "cwd": dir,
        "kind": "background",
        "startedAt": supraman_claude::now_ms() - 5 * 60_000,
        "state": "working",
        "status": "busy",
        "pid": std::process::id(),
    }, {
        "id": "d0000008",
        "sessionId": "d0000008-0000-4000-8000-00000000de00",
        "name": "demo-side",
        "cwd": side,
        "kind": "background",
        "startedAt": supraman_claude::now_ms() - 9 * 60_000,
        "state": "working",
        "status": "busy",
        "pid": std::process::id(),
    }, {
        "id": "d0000009",
        "sessionId": "d0000009-0000-4000-8000-00000000de00",
        "name": "demo-review",
        "cwd": side,
        "kind": "background",
        "startedAt": supraman_claude::now_ms() - 12 * 60_000,
        "state": "working",
        "status": "busy",
        "pid": std::process::id(),
    }]);
    let sessions = supraman_claude::parse(&session.to_string())?;
    view.read_with(cx, |v, _| v.polls.injected.lock().unwrap_or_else(|e| e.into_inner()).extend(sessions));
    crate::selftest::until(view, cx, Duration::from_secs(20), "the session's row in the tree", |v| v.tree().entry(GROUP)?.rows().any(|r| r.session.name == "demo-shop").then_some(())).await?;
    crate::selftest::until(view, cx, Duration::from_secs(20), "the session's agent row", |v| v.hits.borrow().contains_key("git-agent-0").then_some(())).await?;
    crate::selftest::click(view, "git-agent-0", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the agent row's page with its Open", |v| {
        let hits = v.hits.borrow();
        (hits.contains_key("git-agent-section-session") && hits.contains_key("git-agent-open")).then_some(())
    })
    .await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-agent.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    let window = cx.update(|window, _| window.viewport_size())?;
    crate::selftest_git::resize(view, gpui::size(window.width * 1.5, window.height), cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(20), "the other worktree's row with both sessions' agent rows on it", |v| stacked_on_worktree(v, 2)).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-wip-rows.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    let row = crate::selftest::until(view, cx, Duration::from_secs(10), "the other worktree's row", |v| v.hits.borrow().keys().find(|k| k.starts_with("git-worktree-ref-")).cloned()).await?;
    crate::selftest::click(view, &row, cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the worktree panel's header", |v| v.hits.borrow().contains_key("worktree-branch").then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-worktree.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    // the commit panel stacks under the graph below the width it needs beside it, so the graph cuts the row only well below that
    crate::selftest_git::resize(view, gpui::size(window.width * 0.68, window.height), cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the agent row's name cut in the narrower window", |v| {
        (v.hits.borrow().contains_key("git-agent-0") && supraman_ui::clipped::cut_at(&v.hits.key("git-agent-0-name")).is_some()).then_some(())
    })
    .await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-agent-narrow.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest_git::resize(view, window, cx).await?;
    crate::selftest::press(view, "git-agent-0", MouseButton::Right, cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the session's menu over the Git tab", |v| v.dialogs.menu.as_ref().filter(|m| m.title == "demo-shop").map(|_| ())).await?;
    view.update(cx, |v, cx| {
        v.dialogs.menu = None;
        cx.notify();
    });
    Ok(())
}

/// A worktree row with at least `n` agent rows right above it.
fn stacked_on_worktree(v: &FleetView, n: usize) -> Option<()> {
    let hits = v.hits.borrow();
    let row = |k: &String| k.strip_prefix("git-worktree-ref-")?.parse::<usize>().ok();
    hits.keys().filter_map(row).any(|ix| ix >= n && (1..=n).all(|d| hits.contains_key(&format!("git-agent-{}", ix - d)))).then_some(())
}

/// The side worktree's own Git tab: the main checkout's row with its home icon, Open Worktree, and the main checkout's session as an agent row on it, as the main tab stacks its own;
/// one tab's look beside the other's is what René compares, which no unit test shows.
async fn git_worktree_tab(view: &Entity<FleetView>, dir: &Path, side: &Path, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    view.read_with(cx, |v, _| v.hits.borrow_mut().retain(|k, _| !k.starts_with("git-")));
    let window = cx.update(|window, _| window.viewport_size())?;
    crate::selftest_git::resize(view, gpui::size(window.width * 1.5, window.height), cx).await?;
    let tab = view.update(cx, |v, cx| v.open_git(side.to_path_buf(), crate::view::git_tab::title(side), cx));
    crate::selftest::until(view, cx, Duration::from_secs(20), "the main checkout's row with its session's agent row on it", |v| stacked_on_worktree(v, 1)).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-worktree-tab.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest_git::resize(view, window, cx).await?;
    view.update(cx, |v, cx| {
        v.close_tab(tab, cx);
        v.hits.borrow_mut().retain(|k, _| !k.starts_with("git-"));
        v.open_git(dir.to_path_buf(), "Git · shop".into(), cx);
    });
    crate::selftest::until(view, cx, Duration::from_secs(10), "the shop's Git tab again", |v| v.hits.borrow().contains_key("git-agent-0").then_some(())).await?;
    Ok(())
}

/// The REMOTE header hovered, its + in the count's place; then Add Remote, and Edit Remote of `origin` filled in, in the tab's prompt.
async fn git_add_remote(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let header = crate::selftest::until(view, cx, Duration::from_secs(10), "the REMOTE header", |v| v.hits.borrow().get("refpanel-row-remote").map(|h| h.bounds)).await?;
    cx.update(|window, cx| {
        let event = gpui::MouseMoveEvent { position: header.center(), pressed_button: None, modifiers: gpui::Modifiers::default() };
        window.dispatch_event(gpui::PlatformInput::MouseMove(event), cx);
    })?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-remote-add.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, "refpanel-remote-add", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "Add Remote", |v| v.hits.borrow().contains_key("git-add-remote-ok").then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-add-remote.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, "git-add-remote-close", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "Add Remote closed", |v| (!v.hits.borrow().contains_key("git-add-remote-scrim")).then_some(())).await?;
    crate::selftest::press(view, "refpanel-row-remote/origin", MouseButton::Right, cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "origin's menu", |v| v.hits.borrow().contains_key("menu-remote-edit-origin").then_some(())).await?;
    crate::selftest::click(view, "menu-remote-edit-origin", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "Edit Remote", |v| v.hits.borrow().contains_key("git-edit-remote-ok").then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-edit-remote.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, "git-edit-remote-close", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the prompt closed", |v| (!v.hits.borrow().contains_key("git-edit-remote-scrim")).then_some(())).await
}

/// The WORKTREES header hovered, its + in the count's place beside Refresh; then Create Worktree in the tab's prompt, its reference's picker shown, then shut.
async fn git_add_worktree(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let header = crate::selftest::until(view, cx, Duration::from_secs(10), "the WORKTREES header", |v| v.hits.borrow().get("refpanel-row-worktrees").map(|h| h.bounds)).await?;
    cx.update(|window, cx| {
        let event = gpui::MouseMoveEvent { position: header.center(), pressed_button: None, modifiers: gpui::Modifiers::default() };
        window.dispatch_event(gpui::PlatformInput::MouseMove(event), cx);
    })?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-worktree-add.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, "refpanel-worktrees-add", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "Create Worktree", |v| v.hits.borrow().contains_key("git-add-worktree-refs").then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-add-worktree.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    let escape = gpui::Keystroke { modifiers: gpui::Modifiers::default(), key: "escape".into(), key_char: None };
    cx.update(|window, cx| window.dispatch_keystroke(escape, cx))?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the picker shut", |v| (!v.hits.borrow().contains_key("git-add-worktree-refs")).then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-add-worktree-form.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, "git-add-worktree-close", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the prompt closed", |v| (!v.hits.borrow().contains_key("git-add-worktree-scrim")).then_some(())).await
}

/// The worktree's removal asked in the tab's prompt; its look (the scrim over the tab, the panel, the answers and the default's ring) is what René judges, which no unit test shows.
async fn git_prompt(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    crate::selftest::press(view, "refpanel-name-local/side", MouseButton::Right, cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the branch's menu", |v| v.hits.borrow().contains_key("menu-worktree-remove").then_some(())).await?;
    crate::selftest::click(view, "menu-worktree-remove", cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the prompt over the tab", |v| v.hits.borrow().contains_key("git-ref-ask-dialog").then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-prompt.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::click(view, "git-ref-ask-cancel", cx).await
}

/// A click on a commit row gives the graph the keys: its selected row in the active selection fill.
async fn git_focus(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    let row = crate::selftest::until(view, cx, Duration::from_secs(10), "the top pill's commit row", |v| {
        let hits = v.hits.borrow();
        let pill = hits.iter().filter(|(k, _)| k.starts_with("git-pill-")).map(|(_, h)| h.bounds.center().y).min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))?;
        let row = |k: &String| k.strip_prefix("git-row-").is_some_and(|n| n.parse::<usize>().is_ok());
        hits.iter().find(|(k, h)| row(k) && h.fully_visible() && h.bounds.top() <= pill && pill < h.bounds.bottom()).map(|(k, _)| k.clone())
    })
    .await?;
    view.read_with(cx, |v, _| v.hits.borrow_mut().remove("commit-sha"));
    crate::selftest::click(view, &row, cx).await?;
    crate::selftest::until_pane(cx, Duration::from_secs(10), "git-graph").await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the commit read", |v| v.hits.borrow().contains_key("commit-sha").then_some(()))
        .await
        .map_err(|e| {
            let active = cx.update(|window, _| window.is_window_active()).unwrap_or_default();
            e.context(format!("the main window active: {active}"))
        })?;
    crate::selftest::drawn(cx).await?;
    let shot = capture(out.join("supraman-git-focus.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    Ok(())
}

/// The pointer in the window's bottom right corner, over nothing a shot shows hovered.
fn mv_away(cx: &mut AsyncWindowContext) -> anyhow::Result<gpui::DispatchEventResult> {
    let away = cx.update(|window, _| window.viewport_size())?;
    mv(gpui::point(away.width - gpui::px(4.), away.height - gpui::px(4.)), cx)
}

fn mv(position: gpui::Point<gpui::Pixels>, cx: &mut AsyncWindowContext) -> anyhow::Result<gpui::DispatchEventResult> {
    cx.update(|window, cx| window.dispatch_event(gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent { position, pressed_button: None, modifiers: gpui::Modifiers::default() }), cx))
}

/// The graph's pills at the normal width, one hovered, and cut in a narrow Branch / Tag column, which the column's double-click then resets; what René compares with GitKraken by eye.
async fn git_pills(view: &Entity<FleetView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    crate::selftest::drawn(cx).await?;
    let pill = crate::selftest::until(view, cx, Duration::from_secs(10), "the top pill", |v| {
        v.hits.borrow().iter().filter(|(k, _)| k.starts_with("git-pill-")).map(|(_, h)| h.bounds).min_by(|a, b| a.top().partial_cmp(&b.top()).unwrap_or(std::cmp::Ordering::Equal))
    })
    .await?;
    mv_away(cx)?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-pills.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    mv(pill.center(), cx)?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-pill-hover.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    let (divider, column) = crate::selftest::until(view, cx, Duration::from_secs(10), "the Branch / Tag divider", |v| {
        let hits = v.hits.borrow();
        Some((hits.get("git-divider-refs")?.bounds.center(), hits.get("git-col-refs")?.bounds))
    })
    .await?;
    let to = gpui::point(column.left() + gpui::px(80.), divider.y);
    crate::selftest_tabs::drag_between(divider, to, None, cx).await?;
    crate::selftest::until(view, cx, Duration::from_secs(10), "the pills cut in the narrow column", |v| {
        let narrow = v.hits.borrow().get("git-col-refs").is_some_and(|c| c.bounds.size.width < gpui::px(100.));
        (narrow && v.hits.borrow().keys().any(|k| k.starts_with("git-pill-") && supraman_ui::clipped::cut_at(&k.replace("git-pill-", "git-ref-")).is_some())).then_some(())
    })
    .await?;
    mv_away(cx)?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-pills-narrow.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    crate::selftest::double_click(view, "git-divider-refs", cx).await
}

/// The same tab's WIP panel: staged and unstaged files and a typed summary in the commit area, then Discard all hovered.
async fn git_wip(view: &Entity<FleetView>, git: &Entity<crate::git_view::GitView>, out: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    git.update(cx, |g, cx| g.draft_commit("Stage, discard and commit from the WIP panel", cx));
    crate::selftest::until(view, cx, Duration::from_secs(10), "the commit area", |v| v.hits.borrow().contains_key("wip-commit").then_some(())).await?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-wip.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    let trash = crate::selftest::until(view, cx, Duration::from_secs(10), "Discard all", |v| v.hits.borrow().get("wip-discard-all").map(|h| h.bounds.center())).await?;
    mv(trash, cx)?;
    sleep(cx, Duration::from_millis(800)).await;
    let shot = capture(out.join("supraman-git-discard-hover.png"), None, cx).await?;
    println!("shot: {}", shot.display());
    mv_away(cx)?;
    Ok(())
}
