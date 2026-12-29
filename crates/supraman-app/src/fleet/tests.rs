use super::*;
use supraman_claude::parse;

const NOW: i64 = 1_800_000_000_000;

fn group(name: &str, paths: &[&str]) -> Entry {
    Entry::Group { name: name.into(), folders: paths.iter().map(|p| FolderEntry::new(*p)).collect() }
}

fn top(path: &str) -> Entry {
    Entry::Folder(FolderEntry::new(path))
}

#[test]
fn shell_cwd_is_the_deepest_listed_folder_then_the_first_then_home() {
    let entries = Entries::new(vec![top("P:/Projects/A"), group("b", &[r"P:\Projects\B", r"P:\Projects\B\inner"])]);
    let home = Some(PathBuf::from(r"C:\Users\me"));
    let cwd = |active: Option<&str>, entries: &Entries| shell_cwd(active.map(Path::new), entries, &Shown::new(), home.clone());
    let p = |s: &str| Some(PathBuf::from(s));
    assert_eq!(cwd(Some(r"p:\projects\b\repo\src"), &entries), p(r"P:\Projects\B"), "another drive-letter case");
    assert_eq!(cwd(Some(r"P:\Projects\A\x"), &entries), p("P:/Projects/A"), "forward-slash path");
    assert_eq!(cwd(Some(r"P:\Projects\B\inner\r"), &entries), p(r"P:\Projects\B\inner"), "innermost folder");
    assert_eq!(cwd(Some(r"P:\Projects\Bee"), &entries), p("P:/Projects/A"), "a sibling with a common prefix is not inside");
    assert_eq!(cwd(None, &entries), p("P:/Projects/A"), "no active tab: the first folder");
    assert_eq!(cwd(Some(r"D:\elsewhere"), &Entries::default()), home, "no folder: home");
}

fn entries() -> Entries {
    Entries::new(vec![group("demo", &[r"C:\demo\Alpha", r"C:\demo\Beta"])])
}

fn sessions() -> Vec<Session> {
    let old = NOW - 3_600_000;
    parse(&format!(
        r#"[
  {{"id":"aaaa0001","sessionId":"aaaa0001-x","name":"busy","cwd":"C:\\demo\\Alpha","kind":"background","startedAt":{old},"state":"working","status":"busy","pid":1}},
  {{"id":"aaaa0002","sessionId":"aaaa0002-x","name":"parked","cwd":"C:\\demo\\Alpha\\src","kind":"background","startedAt":{old},"state":"blocked","waitingFor":"permission prompt","pid":2}},
  {{"id":"aaaa0003","sessionId":"aaaa0003-x","name":"gone","cwd":"C:\\demo\\Beta","kind":"background","startedAt":{old},"state":"blocked"}},
  {{"id":"aaaa0004","sessionId":"aaaa0004-x","name":"done","cwd":"C:\\demo\\Beta","kind":"background","startedAt":{old},"state":"stopped"}},
  {{"sessionId":"bbbb0005-x","name":"term","cwd":"C:\\demo\\Beta","kind":"interactive","startedAt":{old},"status":"idle","pid":5}},
  {{"id":"aaaa0006","sessionId":"aaaa0006-x","name":"elsewhere","cwd":"C:\\other","kind":"background","startedAt":{old},"state":"working","status":"idle","pid":6}}
]"#
    ))
    .unwrap()
}

fn names(folder: &FolderNode) -> Vec<&str> {
    folder.sessions.iter().map(|r| r.session.name.as_str()).collect()
}

fn demo(tree: &Tree) -> &EntryNode {
    &tree.entries[0]
}

#[test]
fn a_polls_main_repos_table_places_worktree_sessions_without_touching_the_disk() {
    // C:\other has no .git, so only the table can say it is a worktree of Beta
    let known = HashMap::from([(PathBuf::from(r"C:\other"), Some(PathBuf::from("C:/demo/Beta")))]);
    let sup = TreeInputs { main_repos: Some(&known), ..TreeInputs::default() };
    let tree = build(&entries(), &sessions(), NOW, false, &sup);
    assert!(names(&demo(&tree).folders[1]).contains(&"elsewhere"));
    let tree = build(&entries(), &sessions(), NOW, false, &TreeInputs::default());
    assert!(!names(&demo(&tree).folders[1]).contains(&"elsewhere"));
}

#[test]
fn groups_folders_blocked_first_and_hides_stopped() {
    let tree = build(&entries(), &sessions(), NOW, false, &TreeInputs::default());
    let d = demo(&tree);
    assert!(d.group);
    let keys: Vec<_> = d.folders.iter().map(|r| (r.key.as_str(), r.name.as_str())).collect();
    assert_eq!(keys, [("demo/Alpha", "Alpha"), ("demo/Beta", "Beta")]);
    assert_eq!(names(&d.folders[0]), ["parked", "busy"]);
    assert_eq!(names(&d.folders[1]), ["term", "gone"]);
    assert_eq!(tree.hidden_stopped, 1);
    assert_eq!(d.session_count(), 4);
}

#[test]
fn a_folders_kind_and_branch_come_from_the_polls_table() {
    let disk = Disk { kinds: HashMap::from([(path_key(Path::new(r"C:\demo\Alpha")), OnDisk { kind: FolderKind::Git, branch: Some("main".into()) })]), ..Disk::default() };
    let tree = build(&entries(), &[], NOW, false, &TreeInputs { disk: Some(&disk), ..TreeInputs::default() });
    let (alpha, beta) = (&demo(&tree).folders[0], &demo(&tree).folders[1]);
    assert_eq!((alpha.kind, alpha.branch.as_deref()), (FolderKind::Git, Some("main")));
    assert_eq!((beta.kind, beta.branch.as_deref()), (FolderKind::Plain, None), "not read yet");
}

#[test]
fn show_stopped_keeps_them_last() {
    let tree = build(&entries(), &sessions(), NOW, true, &TreeInputs::default());
    assert_eq!(names(&demo(&tree).folders[1]), ["term", "gone", "done"]);
    assert_eq!(tree.hidden_stopped, 0);
}

#[test]
fn attach_only_for_live_background_sessions() {
    let tree = build(&entries(), &sessions(), NOW, true, &TreeInputs::default());
    let flags: Vec<(&str, bool)> = tree.rows().map(|r| (r.session.name.as_str(), r.attachable)).collect();
    assert_eq!(flags, [("parked", true), ("busy", true), ("term", false), ("gone", false), ("done", false), ("elsewhere", true)]);
}

#[test]
fn a_rows_one_open_action_follows_tab_then_attach_then_resume_and_refuses_the_rest() {
    let tree = build(&entries(), &sessions(), NOW, true, &TreeInputs::default());
    let row = |name: &str| tree.rows().find(|r| r.session.name == name).unwrap().clone();
    let (busy, term, done, gone) = (row("busy"), row("term"), row("done"), row("gone"));
    assert_eq!(Open::of(&busy, None, None, false), Open::Attach);
    assert_eq!(Open::of(&busy, Some(3), Some(1), false), Open::Tab(3), "open in a tab beats attach");
    assert_eq!(Open::of(&busy, Some(3), Some(3), false), Open::Shown);
    assert_eq!(Open::of(&done, None, None, true), Open::Resume);
    assert_eq!(Open::of(&gone, None, None, true), Open::Resume, "interrupted resumes");
    assert_eq!(Open::of(&done, None, None, false), Open::Nothing);
    assert_eq!(Open::of(&term, None, None, false), Open::Elsewhere, "live interactive outside a tab");
    assert_eq!(Open::of(&term, Some(2), None, false), Open::Tab(2));

    let mut foreign = busy.clone();
    foreign.foreign = true;
    assert_eq!(Open::of(&foreign, None, None, true), Open::Foreign);
    assert_eq!(Open::of(&foreign, Some(3), None, true), Open::Foreign, "nothing for another Supraman's, even in a tab");
    assert_eq!(Open::Foreign.hint(), "another Supraman session");
    let runs: Vec<bool> = [Open::Tab(1), Open::Attach, Open::Resume, Open::Shown, Open::Foreign, Open::Elsewhere, Open::Unlisted, Open::Nothing].map(Open::runs).into();
    assert_eq!(runs, [true, true, true, false, false, false, false, false], "only a tab, an attach or a resume opens");
}

#[test]
fn labels() {
    let tree = build(&entries(), &sessions(), NOW, true, &TreeInputs::default());
    let beta = &demo(&tree).folders[1];
    assert_eq!(State::of_row(&beta.sessions[1]).word(), "interrupted");
    let alpha = &demo(&tree).folders[0];
    assert_eq!(State::of_row(&alpha.sessions[0]).word(), "waiting");
    assert_eq!(alpha.sessions[0].health, Health::Blocked { waiting_for: Some("permission prompt".into()) });
    assert_eq!(short_id(&beta.sessions[0].session), "bbbb0005");
}

#[test]
fn supraman_session_waiting_on_a_peer_is_idle_a_parked_one_blocked() {
    let old = NOW - 3_600_000;
    let rows = parse(&format!(
        r#"[
  {{"id":"aaaa0011","sessionId":"aaaa0011-x","name":"fm-demo-alpha","cwd":"C:\\demo\\Alpha","kind":"background","startedAt":{old},"state":"blocked","pid":11}},
  {{"id":"aaaa0012","sessionId":"aaaa0012-x","name":"fm-demo-beta","cwd":"C:\\demo\\Beta","kind":"background","startedAt":{old},"state":"blocked","status":"waiting","waitingFor":"permission prompt","pid":12}},
  {{"id":"aaaa0013","sessionId":"aaaa0013-x","name":"mine","cwd":"C:\\demo\\Beta","kind":"background","startedAt":{old},"state":"blocked","pid":13}}
]"#
    ))
    .unwrap();
    let own = ["demo".to_string()];
    let tree = build(&entries(), &rows, NOW, false, &TreeInputs { own_names: &own, ..TreeInputs::default() });
    let health: Vec<(&str, &Health)> = tree.rows().map(|r| (r.session.name.as_str(), &r.health)).collect();
    let parked = Health::Blocked { waiting_for: Some("permission prompt".into()) };
    let asks = Health::Blocked { waiting_for: None };
    assert_eq!(health, [("fm-demo-alpha", &Health::Idle), ("fm-demo-beta", &parked), ("mine", &asks)]);

    let mut hooks = HashMap::new();
    let mut prompt = event("Notification", Some("permission_prompt"), NOW);
    prompt.session_id = "aaaa0011-x".into();
    HookSignal::record(&mut hooks, prompt);
    let sup = TreeInputs { hooks: Some(&hooks), polled_at: NOW - 1_000, own_names: &own, ..TreeInputs::default() };
    let tree = build(&entries(), &rows, NOW, false, &sup);
    assert_eq!(demo(&tree).folders[0].sessions[0].health, parked, "the hook's permission prompt still blocks it");
}

#[test]
fn another_homes_fm_rows_are_foreign_shown_and_never_ranked_blocked() {
    let own = ["demo".to_string()];
    let foreign = |name: &str| is_foreign(name, &own, None);
    assert!(foreign("fm-selftest-abc123-park"), "a selftest's session");
    assert!(foreign("fm-other-sched-nightly-20261113-0900"), "another home's run");
    assert!(!foreign("fm-demo-sched-nightly-20261113-0900"), "named after a workspace of this home's schedules");
    let run = |name: &str| is_foreign(name, &own, Some("fm-selftest-abc123"));
    assert!(!run("fm-selftest-abc123") && !run("fm-selftest-abc123-park"), "this selftest run's own");
    assert!(run("fm-selftest-def456-park"), "another selftest run's");
    assert!(run("fm-selftest-abc1234"), "a longer hex is another run");
    assert!(!foreign("mine"), "the user's own session");

    let old = NOW - 3_600_000;
    let rows = parse(&format!(
        r#"[
  {{"id":"aaaa0021","sessionId":"aaaa0021-x","name":"fm-selftest-abc123-park","cwd":"C:\\demo\\Alpha","kind":"background","startedAt":{old},"state":"blocked","status":"waiting","waitingFor":"permission prompt","pid":21}},
  {{"id":"aaaa0022","sessionId":"aaaa0022-x","name":"mine","cwd":"C:\\demo\\Alpha","kind":"background","startedAt":{},"state":"working","status":"busy","pid":22}},
  {{"id":"aaaa0023","sessionId":"aaaa0023-x","name":"fm-demo-alpha","cwd":"C:\\demo\\Alpha","kind":"background","startedAt":{old},"state":"blocked","status":"waiting","waitingFor":"permission prompt","pid":23}}
]"#,
        NOW - 1_000
    ))
    .unwrap();
    let tree = build(&entries(), &rows, NOW, false, &TreeInputs { own_names: &own, ..TreeInputs::default() });
    let alpha: Vec<(&str, bool)> = demo(&tree).folders[0].sessions.iter().map(|r| (r.session.name.as_str(), r.foreign)).collect();
    assert_eq!(alpha, [("fm-demo-alpha", false), ("mine", false), ("fm-selftest-abc123-park", true)], "own blocked first, the foreign one as running");
    let park = &demo(&tree).folders[0].sessions[2];
    assert_eq!(park.health, Health::Blocked { waiting_for: Some("permission prompt".into()) }, "its health is still shown");
}

fn closed(id: &str, name: &str, cwd: &str, age_ms: i64) -> Session {
    supraman_claude::Transcript { session_id: id.into(), cwd: Some(cwd.into()), custom_title: Some(name.into()), modified_ms: NOW - age_ms, ..Default::default() }.to_session()
}

#[test]
fn a_continued_session_shows_as_one_row_its_newest() {
    const OLD: &str = "0a000000-0000-4000-8000-00000000000a";
    const NEW: &str = "0b000000-0000-4000-8000-00000000000b";
    const LOST: &str = "0c000000-0000-4000-8000-00000000000c";
    let continued = HashMap::from([(OLD.to_string(), NEW.to_string()), (LOST.to_string(), "0d000000-0000-4000-8000-00000000000d".to_string())]);
    let rows = vec![closed(OLD, "workman", r"C:\demo\alpha", 0), closed(LOST, "other", r"C:\demo\alpha", 0)];
    let live = Session { kind: Kind::Background, state: Some(supraman_claude::SessionState::Blocked), ..closed(NEW, "workman", r"C:\demo\alpha", 0) };
    let shown: Vec<String> = without_continued(rows.clone(), &continued, std::slice::from_ref(&live)).into_iter().map(|s| s.session_id).collect();
    assert_eq!(shown, [LOST], "the old row goes while its continuation is listed; a chain to no known session keeps its row");
    assert_eq!(without_continued(rows.clone(), &continued, &[]).len(), 2, "its continuation not listed: the row stays");
    let both = vec![rows[0].clone(), closed(NEW, "workman", r"C:\demo\alpha", 0)];
    assert_eq!(without_continued(both, &continued, &[]).iter().map(|s| s.session_id.as_str()).collect::<Vec<_>>(), [NEW], "both closed: the newest");
}

#[test]
fn closed_sessions_show_with_stopped_newest_first_capped_and_starred_ones_always() {
    const DAY: i64 = 24 * 3_600_000;
    let mut gone = vec![
        closed("cccc0001-x", "yesterday", r"C:\demo\Beta", DAY),
        closed("bbbb0005-x", "term again", r"C:\demo\Beta", DAY),
        closed("cccc0002-x", "old", r"C:\demo\Beta", 20 * DAY),
        closed("cccc0003-x", "fm-selftest-abc123", r"C:\demo\Beta", DAY),
    ];
    gone.extend((0..7).map(|i| closed(&format!("dddd000{i}-x"), &format!("alpha{i}"), r"C:\demo\Alpha", (i + 1) * 3_600_000)));
    let sup = |starred, expanded| TreeInputs { closed: &gone, starred, expanded, ..TreeInputs::default() };

    let tree = build(&entries(), &sessions(), NOW, true, &sup(None, None));
    let beta = &demo(&tree).folders[1];
    assert_eq!(names(beta), ["term", "gone", "done", "yesterday"], "listed by claude agents once; not past the window; no fm- transcript");
    assert!(beta.sessions[3].closed && !beta.sessions[0].closed);
    assert_eq!(beta.sessions[3].health, Health::Stopped);
    assert_eq!(beta.sessions[3].session.kind, Kind::Interactive);
    let alpha = &demo(&tree).folders[0];
    assert_eq!(names(alpha), ["parked", "busy", "alpha0", "alpha1", "alpha2", "alpha3", "alpha4"], "newest first, capped");
    assert_eq!(alpha.more, 2);

    let expanded = HashSet::from(["demo/Alpha".to_string()]);
    let tree = build(&entries(), &sessions(), NOW, true, &sup(None, Some(&expanded)));
    assert_eq!(demo(&tree).folders[0].sessions.len(), 9, "more… shows the rest");
    assert_eq!(demo(&tree).folders[0].more, 0);

    let hidden = build(&entries(), &sessions(), NOW, false, &sup(None, None));
    assert_eq!(names(&demo(&hidden).folders[1]), ["term", "gone"]);
    assert_eq!(hidden.hidden_stopped, 1 + 1 + 7, "done, yesterday and Alpha's seven");

    let starred = BTreeSet::from(["cccc0002-x".to_string(), "aaaa0004-x".to_string(), "dddd0006-x".to_string()]);
    let tree = build(&entries(), &sessions(), NOW, false, &sup(Some(&starred), None));
    assert_eq!(names(&demo(&tree).folders[1]), ["term", "gone", "done", "old"], "stopped hidden, yet the starred stopped and 20-day-old ones stay");
    assert!(demo(&tree).folders[1].sessions[2].starred);
    assert_eq!(names(&demo(&tree).folders[0]), ["parked", "busy", "alpha6"]);
    let tree = build(&entries(), &sessions(), NOW, true, &sup(Some(&starred), None));
    let alpha = &demo(&tree).folders[0];
    assert_eq!(names(alpha).len(), 2 + 1 + CLOSED_CAP, "a starred one is not counted in the cap");
    assert_eq!(alpha.more, 1);
}

#[test]
fn no_entries_is_empty() {
    let tree = build(&Entries::default(), &sessions(), NOW, false, &TreeInputs::default());
    assert!(tree.entries.is_empty());
}

fn event(event: &str, detail: Option<&str>, ts: i64) -> Event {
    let mut e = Event::from_payload(event, r#"{"session_id":"aaaa0001-x"}"#, ts).unwrap();
    match event {
        "SessionStart" => e.source = detail.map(Into::into),
        _ => e.notification_type = detail.map(Into::into),
    }
    e
}

fn rows(list: &[(&str, &str, &str)]) -> Vec<Session> {
    let rows: Vec<serde_json::Value> = list
        .iter()
        .map(|(id, name, cwd)| {
            serde_json::json!({"id": id, "sessionId": format!("{id}-x"), "name": name, "cwd": cwd, "kind": "background",
                "startedAt": NOW - 1_000, "state": "working", "status": "idle", "pid": 1})
        })
        .collect();
    parse(&serde_json::Value::Array(rows).to_string()).unwrap()
}

#[test]
fn a_scheduled_runs_session_sits_under_its_schedule_in_the_folder_of_its_key() {
    let (gaia, skills) = (supraman_core::schedule::folder_key(Path::new(r"P:\L\Gaia")), supraman_core::schedule::folder_key(Path::new(r"P:\L\Skills")));
    let names = [format!("fm-{gaia}-sched-nightly-20261102-090000"), format!("fm-{gaia}-sched-nightly-20261101-090000"), format!("fm-{skills}-sched-weekly-fix-20261102-090000-2")];
    let mut list = rows(&[
        ("eeee0001", names[0].as_str(), r"P:\L\Gaia\.claude\worktrees\fm-sched-nightly-20261102-090000"),
        ("eeee0002", names[1].as_str(), r"P:\L\Gaia"),
        ("eeee0003", names[2].as_str(), r"P:\L\Elsewhere"),
        ("eeee0004", "mine", r"P:\L\Gaia"),
        ("eeee0005", "fm-other-1a2b3c4d-sched-x-20261102-090000", r"P:\L\Gaia"),
    ]);
    list[1].state = Some(supraman_claude::SessionState::Stopped);
    list[1].pid = None;
    let entries = Entries::new(vec![group("larchsys", &[r"P:\L\Gaia", r"P:\L\Skills"])]);
    let tree = build(&entries, &list, NOW, false, &TreeInputs::default());
    let w = demo(&tree);
    let ids = |f: &FolderNode| f.scheduled.iter().map(|(id, r)| (id.clone(), r.iter().map(|r| r.session.id.clone()).collect::<Vec<_>>())).collect::<Vec<_>>();
    assert_eq!(ids(&w.folders[0]), [("nightly".to_string(), vec!["eeee0001".to_string()])], "the stopped run is hidden with stopped rows");
    assert_eq!(ids(&w.folders[1]), [("weekly-fix".to_string(), vec!["eeee0003".to_string()])], "by its key, wherever its cwd");
    assert_eq!(tree.hidden_stopped, 1);
    let plain: Vec<&str> = w.folders[0].sessions.iter().map(|s| s.session.id.as_str()).collect();
    assert_eq!(plain, ["eeee0004", "eeee0005"], "another home's run sits by its cwd");
    assert_eq!(w.session_count(), 4);
    let shown = build(&entries, &list, NOW, true, &TreeInputs::default());
    assert_eq!(demo(&shown).folders[0].scheduled["nightly"].len(), 2);
}

#[test]
fn hook_signal_labels_and_early_block() {
    let mut hooks = HashMap::new();
    HookSignal::record(&mut hooks, event("SessionStart", Some("startup"), NOW - 300_000));
    HookSignal::record(&mut hooks, event("SessionStart", Some("compact"), NOW - 120_000));
    HookSignal::record(&mut hooks, event("Stop", None, NOW - 5_000));
    let h = &hooks["aaaa0001-x"];
    assert_eq!(h.label(NOW), "turn ended 5 s ago · compacted 2 min ago");
    let polled_at = NOW - 1_000;
    assert_eq!(with_hook(Health::Running, Some(h), polled_at), Health::Running);

    HookSignal::record(&mut hooks, event("Notification", Some("permission_prompt"), NOW));
    let h = &hooks["aaaa0001-x"];
    assert_eq!(h.label(NOW + 61_000), "permission prompt 1 min ago · compacted 3 min ago");
    let blocked = Health::Blocked { waiting_for: Some("permission prompt".into()) };
    assert_eq!(with_hook(Health::Running, Some(h), polled_at), blocked, "newer than the poll");
    assert_eq!(with_hook(Health::Running, Some(h), NOW + 1), Health::Running, "the poll is newer: trust it");
    assert_eq!(with_hook(Health::Stopped, Some(h), polled_at), Health::Stopped);

    let sup = TreeInputs { hooks: Some(&hooks), polled_at, ..TreeInputs::default() };
    let tree = build(&entries(), &sessions(), NOW, false, &sup);
    let busy = tree.rows().find(|r| r.session.name == "busy").unwrap();
    assert_eq!(busy.health, blocked);
    assert!(busy.hook.is_some());
}

#[test]
fn live_sessions_show_the_sidebars_state() {
    let list = sessions();
    let activity_of = |hooks: &HashMap<String, HookSignal>, polled_at: i64| live_sessions(&list, NOW, hooks, polled_at, None).into_iter().find(|s| s.name == "busy").unwrap().activity;
    let health_of = |hooks: &HashMap<String, HookSignal>, polled_at: i64| {
        let sup = TreeInputs { hooks: Some(hooks), polled_at, ..TreeInputs::default() };
        let tree = build(&entries(), &list, NOW, false, &sup);
        tree.rows().find(|r| r.session.name == "busy").unwrap().health.clone()
    };
    let mut hooks = HashMap::new();
    HookSignal::record(&mut hooks, event("Notification", Some("permission_prompt"), NOW - 500));

    let blocked = Health::Blocked { waiting_for: Some("permission prompt".into()) };
    assert_eq!(activity_of(&hooks, NOW - 1_000), Activity::Waiting, "a prompt newer than the poll");
    assert_eq!(health_of(&hooks, NOW - 1_000), blocked);
    assert_eq!(activity_of(&hooks, NOW), Activity::Working, "the poll is newer: trust it");
    assert_eq!(health_of(&hooks, NOW), Health::Running);
}

#[test]
fn a_hosted_session_idle_at_the_prompt_shows_idle_and_one_waiting_on_the_human_waiting() {
    let list = parse(
        r#"[
  {"id":"aaaa0031","sessionId":"aaaa0031-x","name":"at-prompt","cwd":"C:\\demo\\Alpha","kind":"background","state":"blocked","status":"idle","pid":31},
  {"id":"aaaa0032","sessionId":"aaaa0032-x","name":"parked","cwd":"C:\\demo\\Alpha","kind":"background","state":"blocked","status":"idle","waitingFor":"permission prompt","pid":32},
  {"id":"aaaa0033","sessionId":"aaaa0033-x","name":"waits","cwd":"C:\\demo\\Alpha","kind":"background","state":"blocked","status":"waiting","pid":33},
  {"id":"aaaa0034","sessionId":"aaaa0034-x","name":"not-hosted","cwd":"C:\\demo\\Alpha","kind":"background","state":"blocked","status":"idle","pid":34}
]"#,
    )
    .unwrap();
    let mut hosted = Hosted::default();
    for s in &list[..3] {
        let _ = hosted.add(&s.session_id, crate::hosted::Started { id: s.id.clone(), name: s.name.clone(), hand: None, stopped: false });
    }
    let polled_at = NOW - 1_000;
    let shown = |hooks: &HashMap<String, HookSignal>| {
        let sup = TreeInputs { hooks: Some(hooks), polled_at, hosted: Some(&hosted), ..TreeInputs::default() };
        let tree = build(&entries(), &list, NOW, false, &sup);
        let live = live_sessions(&list, NOW, hooks, polled_at, Some(&hosted));
        list.iter()
            .map(|s| {
                let row = activity(&tree.rows().find(|r| r.session.name == s.name).unwrap().health).unwrap();
                assert_eq!(live.iter().find(|l| l.name == s.name).unwrap().activity, row, "the agent rows' state is the sidebar's: {}", s.name);
                row
            })
            .collect::<Vec<_>>()
    };
    let states = [Activity::Idle, Activity::Waiting, Activity::Waiting, Activity::Waiting];
    assert_eq!(shown(&HashMap::new()), states);

    let hook = |name: &str, kind: Option<&str>| {
        let mut e = event(name, kind, NOW);
        e.session_id = "aaaa0031-x".into();
        let mut hooks = HashMap::new();
        HookSignal::record(&mut hooks, e);
        hooks
    };
    assert_eq!(shown(&hook("Stop", None)), states);
    assert_eq!(shown(&hook("Notification", Some("idle_prompt"))), states, "claude's idle notice is no prompt");
    assert_eq!(shown(&hook("Notification", Some("permission_prompt")))[0], Activity::Waiting, "a prompt newer than the poll");
}

fn folders(tree: &Tree) -> Vec<(String, Vec<String>)> {
    tree.folders().map(|(_, f)| (f.key.clone(), f.sessions.iter().map(|r| format!("{}{}", r.session.name, r.scope)).collect())).collect()
}

fn f(key: &str, sessions: &[&str]) -> (String, Vec<String>) {
    (key.to_string(), sessions.iter().map(|s| s.to_string()).collect())
}

#[test]
fn a_session_shows_under_the_deepest_listed_folder_never_its_parent() {
    let entries = Entries::new(vec![group("larchsys", &[r"P:\L"]), group("gaia", &[r"P:\L\gaia", r"P:\L\gaia\api"])]);
    let list = rows(&[("aaaa0101", "ui", r"P:\L\gaia\src"), ("aaaa0102", "api", r"P:\L\gaia\api\x"), ("aaaa0103", "loose", r"P:\L\Other")]);
    let tree = build(&entries, &list, NOW, false, &TreeInputs::default());
    assert_eq!(folders(&tree), [f("larchsys/L", &["loose"]), f("gaia/gaia", &["ui"]), f("gaia/api", &["api"])]);
}

#[test]
fn a_path_listed_twice_shows_its_sessions_in_both_rows_with_no_tag() {
    let entries = Entries::new(vec![top(r"P:\L\gaia"), group("larchsys", &[r"P:\L", r"P:\L\gaia"]), top(r"Q:\x\gaia")]);
    let list = rows(&[("aaaa0201", "ui", r"P:\L\gaia\src")]);
    let tree = build(&entries, &list, NOW, false, &TreeInputs::default());
    assert_eq!(folders(&tree), [f("gaia", &["ui"]), f("larchsys/L", &[]), f("larchsys/gaia", &["ui@larchsys/gaia"]), f("gaia-2", &[])], "the later row's keys are scoped; a second top-level gaia is gaia-2");
    assert_eq!((tree.entries[0].name.as_str(), tree.entries[0].group), ("gaia", false), "a top-level folder is its own entry");
    assert_eq!(tree.rows().count(), 2);
}

#[test]
fn a_linked_worktrees_session_shows_under_its_main_checkout() {
    let entries = Entries::new(vec![top(r"P:\L"), top(r"P:\L\AutoWork")]);
    let list = rows(&[("aaaa0301", "unit", r"P:\L\AutoWork.worktrees\unit")]);
    let known = HashMap::from([(PathBuf::from(r"P:\L\AutoWork.worktrees\unit"), Some(PathBuf::from(r"P:\L\AutoWork")))]);
    let tree = build(&entries, &list, NOW, false, &TreeInputs { main_repos: Some(&known), ..TreeInputs::default() });
    assert_eq!(folders(&tree), [f("L", &[]), f("AutoWork", &["unit"])]);
}

#[test]
fn a_shown_child_is_a_row_after_its_parent_and_takes_the_sessions_below_it() {
    let mut larch = FolderEntry::new(r"P:\L");
    larch.show_subfolders = true;
    let entries = Entries::new(vec![group("work", &[r"P:\W"]), Entry::Folder(larch), top(r"P:\L\gaia")]);
    let shown = Shown::from([(path_key(Path::new(r"P:\L")), vec![PathBuf::from(r"P:\L\gaia"), PathBuf::from(r"P:\L\zed")])]);
    let disk = Disk { shown, ..Disk::default() };
    let list = rows(&[("aaaa0401", "ui", r"P:\L\gaia\src"), ("aaaa0402", "top", r"P:\L\x.txt"), ("aaaa0403", "ed", r"P:\L\zed\src")]);
    let tree = build(&entries, &list, NOW, false, &TreeInputs { disk: Some(&disk), ..TreeInputs::default() });
    assert_eq!(folders(&tree), [f("work/W", &[]), f("L", &["top"]), f("L/gaia", &["ui"]), f("L/zed", &["ed"]), f("gaia", &["ui@gaia"])], "gaia/src under the shown gaia, also listed at the top level; zed/src under the shown zed alone");
    let l = &tree.entries[1].folders;
    assert_eq!((l[0].pos, l[0].shows_subfolders, l[0].parent.as_deref()), (Some(Pos::top(1)), true, None));
    assert_eq!((l[1].pos, l[1].parent.as_deref()), (None, Some("L")), "a shown child is no entry of folders.toml");
    assert_eq!(tree.entries[0].folders[0].pos, Some(Pos::member(0, 0)));
    let hidden = Entries::new(vec![top(r"P:\L")]);
    let tree = build(&hidden, &list, NOW, false, &TreeInputs { disk: Some(&disk), ..TreeInputs::default() });
    assert_eq!(folders(&tree), [f("L", &["ui", "top", "ed"])], "a parent that does not show them keeps them");
}

#[test]
fn a_three_level_tree_builds_each_row_before_its_own_with_its_parent_and_depth() {
    let mut magic = FolderEntry::new(r"P:\M");
    magic.show_subfolders = true;
    magic.shown = vec![PathBuf::from(r"P:\M\nomos"), PathBuf::from(r"P:\M\nomos\core")];
    let entries = Entries::new(vec![Entry::Folder(magic)]);
    let read = |p: &str, kids: &[&str]| (path_key(Path::new(p)), kids.iter().map(PathBuf::from).collect::<Vec<_>>());
    let shown = Shown::from([read(r"P:\M", &[r"P:\M\nomos", r"P:\M\zed"]), read(r"P:\M\nomos", &[r"P:\M\nomos\core", r"P:\M\nomos\web"]), read(r"P:\M\nomos\core", &[r"P:\M\nomos\core\db"])]);
    let disk = Disk { shown, ..Disk::default() };
    let list = rows(&[("aaaa0461", "deep", r"P:\M\nomos\core\db\src"), ("aaaa0462", "core", r"P:\M\nomos\core"), ("aaaa0463", "web", r"P:\M\nomos\web\x")]);
    let tree = build(&entries, &list, NOW, false, &TreeInputs { disk: Some(&disk), ..TreeInputs::default() });
    assert_eq!(
        folders(&tree),
        [f("M", &[]), f("M/nomos", &[]), f("M/nomos/core", &["core"]), f("M/nomos/core/db", &["deep"]), f("M/nomos/web", &["web"]), f("M/zed", &[])],
        "the grandchild's session under the grandchild's row"
    );
    let e = &tree.entries[0];
    let parents: Vec<_> = e.folders.iter().map(|f| (f.parent.as_deref(), e.depth(f), f.shows_subfolders)).collect();
    assert_eq!(parents, [(None, 0, true), (Some("M"), 1, true), (Some("M/nomos"), 2, true), (Some("M/nomos/core"), 3, false), (Some("M/nomos"), 2, false), (Some("M"), 1, false)]);
    assert!(e.folders.iter().skip(1).all(|f| f.pos.is_none()));
}

#[test]
fn an_excluded_child_has_a_row_only_with_the_stopped_sessions_shown_and_never_sessions() {
    let mut larch = FolderEntry::new(r"P:\L");
    larch.show_subfolders = true;
    larch.excluded = vec![PathBuf::from(r"P:\L\gaia")];
    let entries = Entries::new(vec![Entry::Folder(larch)]);
    let shown = Shown::from([(path_key(Path::new(r"P:\L")), vec![PathBuf::from(r"P:\L\gaia"), PathBuf::from(r"P:\L\zed")])]);
    let disk = Disk { shown, ..Disk::default() };
    let list = rows(&[("aaaa0451", "ui", r"P:\L\gaia\src"), ("aaaa0452", "ed", r"P:\L\zed")]);
    let tree = build(&entries, &list, NOW, false, &TreeInputs { disk: Some(&disk), ..TreeInputs::default() });
    assert_eq!(folders(&tree), [f("L", &["ui"]), f("L/zed", &["ed"])], "no row for the excluded gaia; its session under L");
    let tree = build(&entries, &list, NOW, true, &TreeInputs { disk: Some(&disk), ..TreeInputs::default() });
    assert_eq!(folders(&tree), [f("L", &["ui"]), f("L/gaia", &[]), f("L/zed", &["ed"])], "with the stopped sessions shown: its row, empty");
    let gaia = &tree.entries[0].folders[1];
    assert!(gaia.excluded && gaia.parent.as_deref() == Some("L") && gaia.pos.is_none());
    assert!(!tree.entries[0].folders[2].excluded);
}

#[test]
fn a_session_in_a_shown_child_holds_the_child_as_its_folder_and_its_parents_entry() {
    let mut infra = FolderEntry::new(r"P:\ops\infra");
    infra.show_subfolders = true;
    let entries = Entries::new(vec![Entry::Group { name: "ops".into(), folders: vec![infra] }, top(r"P:\web")]);
    let shown = Shown::from([(path_key(Path::new(r"P:\ops\infra")), vec![PathBuf::from(r"P:\ops\infra\terraform")])]);
    let disk = Disk { shown: shown.clone(), ..Disk::default() };
    let tree = build(&entries, &[], NOW, false, &TreeInputs { disk: Some(&disk), ..TreeInputs::default() });
    let at = |cwd: &str| tree.holding(&entries, &shown, Path::new(cwd));
    let terraform = Some(("ops".to_string(), PathBuf::from(r"P:\ops\infra\terraform")));
    assert_eq!(at(r"P:\ops\infra\terraform\modules"), terraform, "the child, in the group its parent sits in");
    assert_eq!(at(r"P:\ops\infra\docs"), Some(("ops".to_string(), PathBuf::from(r"P:\ops\infra"))));
    assert_eq!(at(r"P:\web\src"), Some(("web".to_string(), PathBuf::from(r"P:\web"))));
    assert_eq!(at(r"P:\elsewhere"), None);
    assert_eq!(shell_cwd(Some(Path::new(r"P:\ops\infra\terraform\modules")), &entries, &shown, None).as_deref(), Some(Path::new(r"P:\ops\infra\terraform")), "a new shell starts in the child");

    let (entry, folder) = at(r"P:\ops\infra\terraform").unwrap();
    let ops = tree.entry(&entry).unwrap();
    let names = |chosen: Option<&Path>| crate::view::start::folders(ops, chosen).into_iter().map(|(n, _)| n).collect::<Vec<_>>();
    assert_eq!(names(Some(&folder)), ["infra", "terraform"], "the Start page offers the preselected child");
    assert_eq!(names(None), ["infra"], "and only the listed folders otherwise");
    let (group, name) = crate::tab_card::place(Path::new(r"P:\ops\infra\terraform\modules"), &entries, &shown);
    assert_eq!((group.as_deref(), name.as_deref()), (Some("ops"), Some("terraform")), "the tab's card names the child");
}

fn unlisted(tree: &Tree) -> Option<Vec<String>> {
    let node = tree.unlisted.as_ref()?;
    assert!(node.unlisted() && !node.group && node.folders.len() == 1, "one flat folder");
    Some(node.folders[0].sessions.iter().map(|r| r.session.name.clone()).collect())
}

#[test]
fn a_session_outside_every_listed_or_shown_folder_shows_under_other_sessions_only() {
    let mut larch = FolderEntry::new(r"P:\L");
    larch.show_subfolders = true;
    let entries = Entries::new(vec![Entry::Folder(larch), top(r"Q:\gaia")]);
    let shown = Shown::from([(path_key(Path::new(r"P:\L")), vec![PathBuf::from(r"P:\L\zed")])]);
    let disk = Disk { shown, ..Disk::default() };
    let list = rows(&[("aaaa0501", "listed", r"Q:\gaia\src"), ("aaaa0502", "child", r"P:\L\zed\src"), ("aaaa0503", "loose", r"D:\scratch"), ("aaaa0504", "beside", r"Q:\gaiax")]);
    let tree = build(&entries, &list, NOW, false, &TreeInputs { disk: Some(&disk), ..TreeInputs::default() });
    assert_eq!(unlisted(&tree), Some(vec!["loose".to_string(), "beside".to_string()]), "a sibling with a common prefix is outside too");
    let once = |name: &str| tree.rows().filter(|r| r.session.name == name).count();
    assert_eq!((once("listed"), once("child")), (1, 1), "a listed or shown folder's session shows once, in its folder");
    assert_eq!(tree.node(tree.entries.len()).name, UNLISTED, "the node after the entries");
    assert!(tree.folders().all(|(_, f)| f.key != UNLISTED), "no folder row of the tree's");

    let inside = rows(&[("aaaa0601", "listed", r"Q:\gaia")]);
    assert!(build(&entries, &inside, NOW, false, &TreeInputs { disk: Some(&disk), ..TreeInputs::default() }).unlisted.is_none(), "absent with none");
}

#[test]
fn other_sessions_hides_stopped_and_caps_closed_as_a_folder_does() {
    let mut list = rows(&[("aaaa0701", "live", r"D:\x"), ("aaaa0702", "halted", r"D:\y")]);
    list[1].state = Some(supraman_claude::SessionState::Stopped);
    list[1].pid = None;
    let gone: Vec<Session> = (0..7).map(|i| closed(&format!("eeee000{i}-x"), &format!("old{i}"), r"D:\z", (i + 1) * 3_600_000)).collect();
    let entries = Entries::new(vec![top(r"Q:\gaia")]);
    let sup = |expanded| TreeInputs { closed: &gone, expanded, ..TreeInputs::default() };

    let hidden = build(&entries, &list, NOW, false, &sup(None));
    assert_eq!(unlisted(&hidden), Some(vec!["live".to_string()]));
    assert_eq!(hidden.hidden_stopped, 1 + 7);
    let shown = build(&entries, &list, NOW, true, &sup(None));
    assert_eq!(unlisted(&shown).unwrap(), ["live", "halted", "old0", "old1", "old2", "old3", "old4"]);
    assert_eq!(shown.unlisted.as_ref().unwrap().folders[0].more, 2);
    let all = HashSet::from([UNLISTED.to_string()]);
    assert_eq!(unlisted(&build(&entries, &list, NOW, true, &sup(Some(&all)))).unwrap().len(), 2 + 7, "its More shows the rest");

    assert!(build(&entries, &list[1..], NOW, false, &TreeInputs::default()).unlisted.is_none(), "hidden while none of it shows");
}

#[test]
fn a_schedule_shows_under_the_first_row_of_its_folder_at_any_depth_else_under_other_schedules() {
    let showing = |p: &str| FolderEntry { show_subfolders: true, ..FolderEntry::new(p) };
    let entries = Entries::new(vec![
        Entry::Folder(showing(r"P:\T")),
        Entry::Group { name: "g".into(), folders: vec![FolderEntry::new(r"P:\M"), showing(r"P:\G")] },
        top(r"P:\T\c"),
    ]);
    let shown = Shown::from([(path_key(Path::new(r"P:\T")), vec![PathBuf::from(r"P:\T\c")]), (path_key(Path::new(r"P:\G")), vec![PathBuf::from(r"P:\G\d")])]);
    let disk = Disk { shown, ..Disk::default() };
    let key = |p: &str| supraman_core::schedule::folder_key(Path::new(p));
    let folders = [r"P:\T", r"P:\M", r"P:\T\c", r"P:\G\d", r"P:\Gone"];
    let names: Vec<String> = folders.iter().map(|p| format!("fm-{}-sched-nightly-20261102-090000", key(p))).collect();
    let list = rows(&[
        ("eeee0101", &names[0], r"P:\T"),
        ("eeee0102", &names[1], r"P:\M"),
        ("eeee0103", &names[2], r"P:\T\c"),
        ("eeee0104", &names[3], r"P:\G\d"),
        ("eeee0105", &names[4], r"P:\Gone"),
    ]);
    let own = [key(r"P:\Gone")];
    let tree = build(&entries, &list, NOW, false, &TreeInputs { disk: Some(&disk), own_names: &own, ..TreeInputs::default() });
    let row_of = |p: &str| tree.schedule_row(&key(p)).map(|(e, f)| tree.entries[e].folders[f].key.clone());
    assert_eq!(row_of(r"P:\T").as_deref(), Some("T"), "a top-level folder");
    assert_eq!(row_of(r"P:\M").as_deref(), Some("g/M"), "a group member");
    assert_eq!(row_of(r"P:\T\c").as_deref(), Some("T/c"), "a shown child, the first of its path's two rows");
    assert_eq!(row_of(r"P:\G\d").as_deref(), Some("g/G/d"), "a group member's shown child");
    assert_eq!(row_of(r"P:\Gone"), None, "no row: Other schedules");
    let on_rows: Vec<(String, Vec<String>)> = tree
        .folders()
        .filter(|(_, f)| !f.scheduled.is_empty())
        .map(|(_, f)| (f.key.clone(), f.scheduled.values().flatten().map(|r| r.session.id.clone()).collect()))
        .collect();
    let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(on_rows, [("T".into(), ids(&["eeee0101"])), ("T/c".into(), ids(&["eeee0103"])), ("g/M".into(), ids(&["eeee0102"])), ("g/G/d".into(), ids(&["eeee0104"]))]);
    let unrowed: Vec<&str> = tree.unrowed_runs(&key(r"P:\Gone")).unwrap().values().flatten().map(|r| r.session.id.as_str()).collect();
    assert_eq!(unrowed, ["eeee0105"]);
    assert_eq!(tree.unrowed_keys().collect::<Vec<_>>(), [key(r"P:\Gone").as_str()]);
    assert!(tree.folders().all(|(_, f)| f.sessions.iter().all(|r| !r.session.name.contains("-sched-"))), "no run is placed by its cwd too");
    assert_eq!(tree.rows().count(), list.len(), "every run shows once");
}

#[test]
fn a_hosted_session_the_host_runs_no_more_shows_asleep_with_stopped_ones_hidden_and_opens_by_waking() {
    let mut hosted = crate::hosted::Hosted::default();
    let started = |id: &str| crate::hosted::Started { id: id.into(), name: "n".into(), hand: None, stopped: false };
    let _ = hosted.add("aaaa0004-x", started("aaaa0004"));
    let _ = hosted.add("aaaa0003-x", started("aaaa0003"));
    let _ = hosted.set_stopped("aaaa0003-x", true);
    let sup = TreeInputs { hosted: Some(&hosted), ..TreeInputs::default() };
    let tree = build(&entries(), &sessions(), NOW, false, &sup);
    let beta = &demo(&tree).folders[1];
    let done = beta.sessions.iter().find(|r| r.session.name == "done").expect("an asleep session shows with stopped ones hidden");
    assert_eq!(State::of_row(done), State::Asleep);
    assert_eq!(State::Asleep.word(), "asleep");
    assert_eq!(Open::of(done, None, None, true), Open::Wake);
    assert!(Open::Wake.runs() && Open::Wake.hint().contains("asleep"));
    assert_eq!(Open::of(done, Some(7), None, true), Open::Tab(7), "its open tab");
    let gone = beta.sessions.iter().find(|r| r.session.name == "gone");
    assert!(gone.is_none_or(|r| State::of_row(r) != State::Asleep), "one Supraman stopped is not asleep");

    let shown = build(&entries(), &sessions(), NOW, true, &sup);
    let gone = demo(&shown).folders[1].sessions.iter().find(|r| r.session.name == "gone").unwrap();
    assert_eq!(State::of_row(gone), State::Interrupted, "stopped by Supraman: its own state, not asleep");
    let plain = build(&entries(), &sessions(), NOW, true, &TreeInputs::default());
    let done = demo(&plain).folders[1].sessions.iter().find(|r| r.session.name == "done").unwrap();
    assert_eq!(State::of_row(done), State::Stopped, "not Supraman's: stopped");
}
