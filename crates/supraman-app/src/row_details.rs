use std::path::{Path, PathBuf};

use supraman_claude::{Health, Kind, Status};
use supraman_ui::patterns::details::Section;

use crate::fleet::{self, SessionRow, State};
use supraman_core::text::capitalised;
use supraman_ui::marks::Activity;
use supraman_core::time::{ago, date_words};

/// Who launched a session, as far as this window can tell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartedBy {
    /// An `fm-` session that is no scheduled run of this home's folders.
    Supraman,
    /// A run of the schedule with this id.
    Schedule(String),
    Hand,
    Outside,
}

/// What a session's page reads from disk; refreshed with the poll, never while painting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OnDisk {
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub transcript: Option<PathBuf>,
    pub transcript_ms: Option<i64>,
}

impl OnDisk {
    /// `known`: the transcript found before, looked up again only once it is gone.
    pub fn read(cwd: &Path, session_id: &str, claude_dir: Option<&Path>, known: Option<&Path>) -> Self {
        let transcript = known
            .filter(|p| p.is_file())
            .map(Path::to_path_buf)
            .or_else(|| claude_dir.and_then(|d| supraman_claude::find_transcript(d, session_id, Some(cwd))));
        let transcript_ms = transcript.as_deref().and_then(|p| std::fs::metadata(p).ok()).map(|m| supraman_core::time::modified_ms(&m));
        Self { branch: supraman_core::branch_at(cwd), worktree: worktree(cwd), transcript, transcript_ms }
    }
}

pub struct SessionFacts<'a> {
    pub row: &'a SessionRow,
    /// The group of the folder it shows under.
    pub group: Option<&'a str>,
    /// The listed folder it shows under.
    pub folder: Option<(&'a str, &'a Path)>,
    pub started_by: StartedBy,
    /// `None` while no Work tab is open, which is where claims are read.
    pub claimed: Option<Option<String>>,
    /// The Workman sign-in of the [+] tab running it.
    pub sign_in: Option<String>,
    /// Why its menu has no Adopt ([`fleet::Adoption::No`]).
    pub disk: &'a OnDisk,
    /// In the last poll's tree; else the page shows the session as it was last seen.
    pub listed: bool,
}

pub fn session_title(row: &SessionRow) -> String {
    fleet::display_name(&row.session).to_string()
}

/// The pill's words: the state's, or that the last poll no longer lists it.
pub fn session_pill(row: &SessionRow, listed: bool) -> String {
    if listed { capitalised(State::of_row(row).word()) } else { "Not listed".to_string() }
}

fn state_words(row: &SessionRow) -> String {
    let state = State::of_row(row);
    match (&row.health, state) {
        (_, State::Closed | State::Live(Activity::Working)) => state.word().to_string(),
        (Health::Blocked { waiting_for: Some(w) }, _) => format!("waiting for {w}"),
        (Health::Orphaned { last_state }, State::Interrupted) => format!("ended while {}", last_state.as_str()),
        _ => state.word().to_string(),
    }
}

fn reported(row: &SessionRow) -> Option<String> {
    let s = &row.session;
    let status = s.status.as_ref().map(|st| match st {
        Status::Busy => "busy",
        Status::Waiting => "waiting",
        Status::Idle => "idle",
        Status::Other(o) => o.as_str(),
    });
    let parts: Vec<String> = [s.state.as_ref().map(|st| format!("state {}", st.as_str())), status.map(|st| format!("status {st}"))].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn when(ms: i64, now_ms: i64) -> String {
    format!("{} ({})", ago(now_ms - ms), date_words(ms))
}

pub fn session(f: &SessionFacts, now_ms: i64) -> Vec<Section> {
    let (row, s) = (f.row, &f.row.session);
    let mut session = Section::new("session", "Session");
    if !f.listed {
        session = session.text("The last poll no longer lists it; this is the session as it was last seen.");
    }
    session = session.row("Name", fleet::display_name(s)).row(
        "Kind",
        match &s.kind {
            _ if row.hosted => "interactive".to_string(),
            Kind::Background => "background".to_string(),
            Kind::Interactive => "interactive".to_string(),
            Kind::Other(o) => o.clone(),
        },
    );
    session = session.row("State", state_words(row));
    if let Some(r) = reported(row) {
        session = session.row("claude reports", r);
    }
    if !row.closed
        && let Some(at) = s.started_at
    {
        session = session.row("Started", when(at, now_ms));
    }
    match (&row.hook, f.disk.transcript_ms) {
        (Some(h), _) => session = session.row("Last activity", h.label(now_ms)),
        (None, Some(ms)) => session = session.row("Last activity", format!("transcript written {}", when(ms, now_ms))),
        (None, None) => {}
    }
    session = match &f.started_by {
        StartedBy::Supraman => session.row("Started by", "Supraman"),
        StartedBy::Schedule(id) => session.link("Started by", format!("a run of schedule {id}"), id.clone()),
        StartedBy::Hand => session.row("Started by", "a [+] tab in this window"),
        StartedBy::Outside => session.row("Started by", "outside Supraman"),
    };
    let id = if s.id.is_empty() { &s.session_id } else { &s.id };
    session = session.row("Id", id.clone());
    if !s.session_id.is_empty() && s.session_id != *id {
        session = session.row("UUID", s.session_id.clone());
    }

    let mut place = Section::new("where", "Where");
    if let Some(group) = f.group {
        place = place.row("Group", group.to_string());
    }
    place = match f.folder {
        Some((_, path)) => place.path("Folder", path),
        None => place.row("Folder", "under no listed folder"),
    };
    place = place.path("Working directory", &s.cwd);
    if let Some(b) = &f.disk.branch {
        place = place.row("Branch", b.clone());
    }
    if let Some(w) = &f.disk.worktree {
        place = place.row("Worktree", w.clone());
    }

    let mut workman = Section::new("workman", "Workman");
    workman = match &f.claimed {
        Some(Some(item)) => workman.row("Claimed item", item.clone()).row("Its session", s.name.clone()),
        Some(None) => workman.text("Claims no item on the open Work tab's board."),
        None => workman.text("Open the Work tab to see what it claims."),
    };
    if let Some(sign_in) = &f.sign_in {
        workman = workman.row("Sign-in", sign_in.clone());
    }

    let transcript = match &f.disk.transcript {
        Some(p) => Section::new("transcript", "Transcript").long(p.display().to_string()),
        None => Section::new("transcript", "Transcript").text("No transcript found under claude's projects folder."),
    };
    vec![session, place, workman, transcript]
}

/// A group's or a top-level folder's facts.
#[derive(Clone, Debug, Default)]
pub struct EntryFacts {
    pub name: String,
    pub group: bool,
    /// Name, path.
    pub folders: Vec<(String, PathBuf)>,
    pub sessions: usize,
    pub project: Option<String>,
}

pub fn entry(facts: &EntryFacts) -> Vec<Section> {
    let (key, title) = if facts.group { ("group", "Group") } else { ("folder", "Folder") };
    let mut head = Section::new(key, title).row("Name", facts.name.clone());
    if !facts.group && let Some((_, path)) = facts.folders.first() {
        head = head.path("Path", path);
    }
    head = head.row("Sessions", match facts.sessions {
        1 => "1 in the tree".to_string(),
        n => format!("{n} in the tree"),
    });
    if let Some(p) = &facts.project {
        head = head.row("Workman project", p.clone());
    }
    if !facts.group {
        return vec![head];
    }
    let mut folders = Section::new("folders", "Folders");
    if facts.folders.is_empty() {
        folders = folders.text("None yet.");
    }
    for (name, path) in &facts.folders {
        folders = folders.row(name.clone(), path.display().to_string());
    }
    vec![head, folders]
}

/// `<worktree folder> of <main checkout>` when `cwd` lies in a linked worktree.
fn worktree(cwd: &Path) -> Option<String> {
    let git = supraman_core::paths::git_at(cwd)?;
    if !git.is_file() {
        return None;
    }
    let top = git.parent()?;
    let main = supraman_core::paths::main_checkout(cwd)?;
    let name = top.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| top.display().to_string());
    Some(format!("{name} of {}", main.display()))
}

#[cfg(test)]
mod tests {
    use supraman_claude::{Health, parse};
    use supraman_ui::patterns::details::text;

    use super::*;
    use crate::fleet::{HookSignal, SessionRow};

    const NOW: i64 = 1_800_000_000_000;

    fn row(health: Health) -> SessionRow {
        let json = r#"[{"id":"77aa88bb","sessionId":"77aa88bb-x","name":"fm-demo-tab","cwd":"C:\\nowhere\\demo","kind":"background","startedAt":1,"state":"working","status":"busy","pid":1}]"#;
        SessionRow::new(parse(json).unwrap().remove(0), health)
    }

    fn facts<'a>(row: &'a SessionRow, disk: &'a OnDisk) -> SessionFacts<'a> {
        SessionFacts {
            row,
            group: Some("demo"),
            folder: Some(("Alpha", Path::new(r"C:\nowhere\demo"))),
            started_by: StartedBy::Supraman,
            claimed: Some(Some("m5/59".into())),
            sign_in: None,
            disk,
            listed: true,
        }
    }

    #[test]
    fn a_sessions_page_reads_its_facts_in_words_under_session_where_workman_and_transcript() {
        let mut r = row(Health::Running);
        r.session.started_at = Some(NOW - 120_000);
        let disk = OnDisk { branch: Some("main".into()), transcript: Some(PathBuf::from(r"C:\claude\projects\x\77aa88bb-x.jsonl")), transcript_ms: Some(NOW - 5_000), ..Default::default() };
        let page = text(&session_title(&r), &session(&facts(&r, &disk), NOW));
        let started = format!("Started  2 min ago ({})", date_words(NOW - 120_000));
        let written = format!("Last activity  transcript written 5 s ago ({})", date_words(NOW - 5_000));
        assert_eq!(
            page,
            [
                "fm-demo-tab",
                "",
                "Session",
                "Name  fm-demo-tab",
                "Kind  background",
                "State  working",
                "claude reports  state working, status busy",
                &started,
                &written,
                "Started by  Supraman",
                "Id  77aa88bb",
                "UUID  77aa88bb-x",
                "",
                "Where",
                "Group  demo",
                "Folder  C:/nowhere/demo",
                "Working directory  C:/nowhere/demo",
                "Branch  main",
                "",
                "Workman",
                "Claimed item  m5/59",
                "Its session  fm-demo-tab",
                "",
                "Transcript",
                r"C:\claude\projects\x\77aa88bb-x.jsonl",
            ]
            .join("\n")
        );
    }

    #[test]
    fn a_sessions_page_has_no_open_fact_and_says_its_kind_and_state_in_one_word() {
        let mut r = row(Health::Idle);
        r.session.kind = Kind::Interactive;
        let disk = OnDisk::default();
        let sections = session(&facts(&r, &disk), NOW);
        let lines: Vec<String> = text("x", &sections).lines().map(str::to_string).collect();
        assert!(!lines.iter().any(|l| l.starts_with("Open  ")), "the page's Open button carries the hint: {lines:?}");
        assert!(lines.contains(&"Kind  interactive".to_string()) && lines.contains(&"State  idle".to_string()), "{lines:?}");
    }

    #[test]
    fn a_session_supraman_started_for_a_tab_is_interactive_and_asleep_once_the_host_runs_it_no_more() {
        let lines = |r: &SessionRow| -> Vec<String> { text("x", &session(&facts(r, &OnDisk::default()), NOW)).lines().map(str::to_string).collect() };
        let mut tab = row(Health::Running);
        tab.hosted = true;
        assert!(lines(&tab).contains(&"Kind  interactive".to_string()), "claude says background: {:?}", lines(&tab));
        assert!(lines(&row(Health::Running)).contains(&"Kind  background".to_string()), "any other background session");
        tab.health = Health::Stopped;
        assert!(lines(&tab).contains(&"State  asleep".to_string()), "{:?}", lines(&tab));
        tab.stopped_here = true;
        assert!(lines(&tab).contains(&"State  stopped".to_string()), "Supraman stopped it: {:?}", lines(&tab));
    }

    #[test]
    fn a_hook_is_its_last_activity_and_a_schedules_run_links_its_schedule() {
        let mut r = row(Health::Blocked { waiting_for: Some("permission prompt".into()) });
        r.hook = Some(HookSignal { last: supraman_core::Event::from_payload("Stop", r#"{"session_id":"77aa88bb-x"}"#, NOW - 12_000).unwrap(), compacted_at: None });
        let disk = OnDisk::default();
        let mut f = facts(&r, &disk);
        f.started_by = StartedBy::Schedule("nightly".into());
        f.claimed = None;
        let sections = session(&f, NOW);
        let page = text("x", &sections);
        assert!(page.contains("\nState  waiting for permission prompt\n"), "{page}");
        assert!(page.contains("\nLast activity  turn ended 12 s ago\n"), "{page}");
        assert!(page.contains("\nOpen the Work tab to see what it claims."), "{page}");
        assert!(page.ends_with("\nNo transcript found under claude's projects folder."), "{page}");
        assert!(sections[0].lines.contains(&supraman_ui::patterns::details::Line::Link { label: "Started by".into(), value: "a run of schedule nightly".into(), target: "nightly".into() }));
        assert_eq!(session_pill(&r, true), "Waiting");
    }

    #[test]
    fn a_closed_or_unlisted_session_says_so_and_an_interrupted_one_says_its_process_ended() {
        let disk = OnDisk::default();
        let mut r = row(Health::Stopped);
        r.closed = true;
        r.session.name.clear();
        let mut f = facts(&r, &disk);
        f.listed = false;
        f.started_by = StartedBy::Outside;
        let page = text(&session_title(&r), &session(&f, NOW));
        assert!(page.starts_with("77aa88bb\n\nSession\nThe last poll no longer lists it"), "{page}");
        assert!(page.contains("\nName  77aa88bb\n") && page.contains("\nState  closed\n") && !page.contains("\nStarted  "), "{page}");
        assert!(page.contains("\nStarted by  outside Supraman\n"), "{page}");
        assert_eq!(session_pill(&r, false), "Not listed");
        let gone = row(Health::Orphaned { last_state: supraman_claude::SessionState::Working });
        assert!(text("x", &session(&facts(&gone, &disk), NOW)).contains("\nState  ended while working\n"));
    }


    #[test]
    fn a_groups_page_lists_its_folders_and_a_folders_page_its_path() {
        let facts = EntryFacts {
            name: "demo".into(),
            group: true,
            folders: vec![("Alpha".into(), PathBuf::from("C:/demo/Alpha")), ("Beta".into(), PathBuf::from("C:/demo/Beta"))],
            sessions: 3,
            project: Some("autowork".into()),
        };
        let want = ["demo", "", "Group", "Name  demo", "Sessions  3 in the tree", "Workman project  autowork", "", "Folders", "Alpha  C:/demo/Alpha", "Beta  C:/demo/Beta"];
        assert_eq!(text("demo", &entry(&facts)), want.join("\n"));
        let bare = EntryFacts { name: "gaia".into(), group: true, ..Default::default() };
        assert!(text("gaia", &entry(&bare)).ends_with("\nNone yet."));
        let folder = EntryFacts { name: "Alpha".into(), folders: vec![("Alpha".into(), PathBuf::from("C:/a"))], sessions: 1, ..Default::default() };
        assert_eq!(text("Alpha", &entry(&folder)), ["Alpha", "", "Folder", "Name  Alpha", "Path  C:/a", "Sessions  1 in the tree"].join("\n"));
    }
}
