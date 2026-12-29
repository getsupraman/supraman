use std::path::{Path, PathBuf};

use supraman_claude::{Kind, Session, is_session_id};
use supraman_core::FM_PREFIX;
use supraman_core::fs::{load_json_or_notice, write_atomic};
use serde::{Deserialize, Serialize};
use supraman_ui::dock::layout::Layout;

use crate::fleet;
use crate::work_view::Target;

/// A claude tab's own title, and the one its program last set, which shows until the reopened program sets one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Titles {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_title: Option<String>,
}

impl Titles {
    pub fn new(title: String, program_title: Option<&str>) -> Self {
        Self { title, program_title: program_title.map(at_rest) }
    }
}

impl<T: Into<String>> From<T> for Titles {
    fn from(title: T) -> Self {
        Self::new(title.into(), None)
    }
}

/// claude's title with its idle mark: the working one turns every second, and each turn would write the file.
fn at_rest(title: &str) -> String {
    let mut chars = title.chars();
    match (chars.next(), chars.next()) {
        (Some(mark), Some(' ')) if !mark.is_alphanumeric() => format!("\u{2733} {}", chars.as_str()),
        _ => title.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedTab {
    /// `shell` is what the tab ran; without it the tab reopens with the default shell.
    Shell {
        title: String,
        cwd: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shell: Option<SavedShell>,
    },
    /// A hand tab; `session_id` is the full uuid of the claude it runs.
    Claude {
        #[serde(flatten)]
        title: Titles,
        cwd: PathBuf,
        session_id: Option<String>,
        name: String,
    },
    Attach {
        #[serde(flatten)]
        title: Titles,
        cwd: PathBuf,
        id: String,
        session_id: Option<String>,
        name: String,
    },
    Work { title: String, target: Target },
    Git { title: String, folder: PathBuf },
    /// A tab of two or more panels, its own first; `layout` and `focused` index `panels`.
    Dock { panels: Vec<SavedTab>, layout: Layout<usize>, focused: usize },
}

impl SavedTab {
    /// A hand tab's session as the newest of its `continued-in` chain (`newest`), where a resume or attach finds it.
    pub fn followed(self, newest: impl Fn(&str) -> String) -> Self {
        self.follow(&newest)
    }

    fn follow(self, newest: &dyn Fn(&str) -> String) -> Self {
        match self {
            SavedTab::Claude { title, cwd, session_id: Some(sid), name } if is_session_id(&sid) => {
                SavedTab::Claude { title, cwd, session_id: Some(newest(&sid)), name }
            }
            SavedTab::Dock { panels, layout, focused } => SavedTab::Dock { panels: panels.into_iter().map(|p| p.follow(newest)).collect(), layout, focused },
            other => other,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            SavedTab::Shell { title, .. } | SavedTab::Work { title, .. } | SavedTab::Git { title, .. } => title,
            SavedTab::Claude { title, .. } | SavedTab::Attach { title, .. } => &title.title,
            SavedTab::Dock { panels, .. } => panels.first().map_or("", SavedTab::title),
        }
    }

    pub fn program_title(&self) -> Option<&str> {
        match self {
            SavedTab::Claude { title, .. } | SavedTab::Attach { title, .. } => title.program_title.as_deref(),
            SavedTab::Shell { .. } | SavedTab::Work { .. } | SavedTab::Git { .. } | SavedTab::Dock { .. } => None,
        }
    }

    pub fn cwd(&self) -> Option<&Path> {
        match self {
            SavedTab::Shell { cwd, .. } | SavedTab::Claude { cwd, .. } | SavedTab::Attach { cwd, .. } | SavedTab::Git { folder: cwd, .. } => Some(cwd),
            SavedTab::Work { .. } | SavedTab::Dock { .. } => None,
        }
    }

    /// The session a Resume click resumes: by its full uuid, `claude --bg --resume` for an attached one.
    pub fn session(&self) -> Option<Session> {
        let (id, session_id, name, cwd, kind) = match self {
            SavedTab::Claude { session_id: Some(sid), name, cwd, .. } => (sid.get(..8)?.to_string(), sid, name, cwd, Kind::Interactive),
            SavedTab::Attach { id, session_id: Some(sid), name, cwd, .. } => (id.clone(), sid, name, cwd, Kind::Background),
            _ => return None,
        };
        is_session_id(session_id).then(|| Session {
            id,
            session_id: session_id.clone(),
            name: name.clone(),
            cwd: cwd.clone(),
            kind,
            state: None,
            status: None,
            waiting_for: None,
            pid: None,
            started_at: None,
        })
    }
}

/// A plain tab's program and the arguments it was started with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedShell {
    pub program: PathBuf,
    pub args: Vec<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedTabs {
    pub tabs: Vec<SavedTab>,
    /// Index into `tabs`.
    pub active: Option<usize>,
}

pub fn path(home: &Path) -> PathBuf {
    home.join("tabs.json")
}

pub fn load(home: &Path) -> (SavedTabs, Option<String>) {
    load_json_or_notice(&path(home), "no tabs are reopened")
}

pub fn save(home: &Path, tabs: &SavedTabs) -> Result<(), String> {
    let path = path(home);
    let text = serde_json::to_string_pretty(tabs).map_err(|e| e.to_string())?;
    write_atomic(&path, text).map_err(|e| format!("Cannot save the open tabs to {}: {e}", path.display()))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reopen {
    Shell { title: String, cwd: PathBuf, shell: Option<SavedShell> },
    Attach { title: Titles, session: Session },
    Resume { title: Titles, session: Session },
    /// A tab with a Resume button; nothing runs until it is clicked.
    Placeholder(SavedTab),
    Work { target: Target },
    Git { title: String, folder: PathBuf },
    /// Each panel's own plan with its title, laid out as saved.
    Dock { panels: Vec<(String, Result<Reopen, String>)>, layout: Layout<usize>, focused: usize },
}

pub struct World<'a> {
    pub sessions: &'a [Session],
    pub now: i64,
    /// Every group and folder row a Work tab may be on.
    pub targets: &'a [Target],
    pub resume_on_click: bool,
    pub is_dir: &'a dyn Fn(&Path) -> bool,
    pub is_file: &'a dyn Fn(&Path) -> bool,
    pub has_transcript: &'a dyn Fn(&str, &Path) -> bool,
}

/// How `saved` comes back, or why it does not.
#[cfg(test)]
pub fn plan(saved: &SavedTab, world: &World) -> Result<Reopen, String> {
    plan_hosted(saved, world, &|_| false)
}

/// [`plan`], where a claude tab whose session `hosted` names ([`crate::hosted`]) and the host lists comes back attached,
/// awake or asleep.
pub fn plan_hosted(saved: &SavedTab, world: &World, hosted: &dyn Fn(&str) -> bool) -> Result<Reopen, String> {
    if let Some(cwd) = saved.cwd()
        && !(world.is_dir)(cwd)
    {
        return Err(format!("its folder {} is gone", cwd.display()));
    }
    let resumable = |session: Option<Session>| {
        session.filter(|s| (world.has_transcript)(&s.session_id, &s.cwd)).ok_or_else(|| "it has no conversation to resume".to_string())
    };
    match saved {
        SavedTab::Shell { title, cwd, shell } => Ok(Reopen::Shell { title: title.clone(), cwd: cwd.clone(), shell: shell.clone().filter(|s| (world.is_file)(&s.program)) }),
        SavedTab::Work { target, .. } if world.targets.contains(target) => Ok(Reopen::Work { target: target.clone() }),
        SavedTab::Work { target, .. } => Err(format!("{} is no longer listed", target.name())),
        SavedTab::Git { title, folder } => Ok(Reopen::Git { title: title.clone(), folder: folder.clone() }),
        SavedTab::Dock { panels, layout, focused } => {
            let planned = |p: &SavedTab| match p {
                SavedTab::Dock { .. } => Err("a dock holds no dock".to_string()),
                p => plan_hosted(p, world, hosted),
            };
            Ok(Reopen::Dock { panels: panels.iter().map(|p| (p.title().to_string(), planned(p))).collect(), layout: layout.clone(), focused: *focused })
        }
        SavedTab::Claude { title, .. } => {
            let session = saved.session().ok_or_else(|| "it has no conversation to resume".to_string())?;
            if let Some(listed) = world.sessions.iter().find(|s| s.session_id == session.session_id).filter(|s| hosted(&s.session_id)) {
                return Ok(Reopen::Attach { title: title.clone(), session: listed.clone() });
            }
            let live = world.sessions.iter().find(|s| s.session_id == session.session_id && fleet::is_alive(&s.health(world.now)));
            if let Some(live) = live.filter(|s| s.kind == Kind::Background) {
                return Ok(Reopen::Attach { title: title.clone(), session: live.clone() });
            }
            let session = resumable(Some(session))?;
            if live.is_some() {
                return Err("it runs in another terminal".into());
            }
            Ok(if world.resume_on_click { Reopen::Placeholder(saved.clone()) } else { Reopen::Resume { title: title.clone(), session } })
        }
        SavedTab::Attach { title, id, name, .. } => {
            let listed = world.sessions.iter().find(|s| &s.id == id);
            if let Some(live) = listed.filter(|s| fleet::is_alive(&s.health(world.now))) {
                return Ok(Reopen::Attach { title: title.clone(), session: live.clone() });
            }
            if name.starts_with(FM_PREFIX) {
                return Err("it is stopped and one of Supraman's own sessions".into());
            }
            resumable(saved.session())?;
            Ok(Reopen::Placeholder(saved.clone()))
        }
    }
}

/// `tab`'s dock as one entry, its own panel first: a panel `saved` leaves out closes up, and a dock left with one
/// panel is that panel.
pub fn dock(layout: &Layout<u64>, tab: u64, focused: u64, saved: impl Fn(u64) -> Option<SavedTab>) -> Option<SavedTab> {
    let mut order = layout.panels();
    order.sort_by_key(|p| *p != tab);
    let (mut layout, mut panels, mut kept) = (layout.clone(), Vec::new(), Vec::new());
    for p in order {
        match saved(p) {
            Some(one) => {
                panels.push(one);
                kept.push(p);
            }
            None => layout = layout.remove(p)?,
        }
    }
    if panels.len() < 2 {
        return panels.pop();
    }
    let index = |p: u64| kept.iter().position(|k| *k == p);
    Some(SavedTab::Dock { layout: layout.map(&|p| index(p).unwrap_or_default()), focused: index(focused).unwrap_or_default(), panels })
}

/// A saved dock over the ids its panels reopened as (`None`: not reopened), its own panel at 0: the tab, its layout
/// with the failures closed up, and the focused panel; `None` when fewer than two came back or they do not lay out.
pub fn docked(layout: &Layout<usize>, focused: usize, ids: &[Option<u64>]) -> Option<(u64, Layout<u64>, u64)> {
    let mut indices = layout.panels();
    indices.sort_unstable();
    if !layout.is_valid() || !indices.iter().copied().eq(0..ids.len()) {
        return None;
    }
    let mut layout = layout.clone();
    for (i, _) in ids.iter().enumerate().filter(|(_, id)| id.is_none()) {
        layout = layout.remove(i)?;
    }
    let layout = layout.map(&|i| ids[i].unwrap_or_default());
    if matches!(layout, Layout::Leaf(_)) || !layout.is_valid() {
        return None;
    }
    let tab = ids[0].unwrap_or_else(|| layout.panels()[0]);
    Some((tab, layout, ids.get(focused).copied().flatten().unwrap_or(tab)))
}

#[cfg(test)]
mod tests {
    use supraman_claude::SessionState;

    use super::*;

    const SID: &str = "0a0b0c0d-0000-4000-8000-000000000001";

    fn world<'a>(sessions: &'a [Session], targets: &'a [Target], on_click: bool, has: &'a dyn Fn(&str, &Path) -> bool) -> World<'a> {
        World { sessions, now: 1_000_000, targets, resume_on_click: on_click, is_dir: &|p| !p.ends_with("gone"), is_file: &|p| !p.ends_with("gone.exe"), has_transcript: has }
    }

    #[test]
    fn a_hosted_claude_tab_comes_back_attached_awake_or_asleep_with_no_transcript() {
        let claude = SavedTab::Claude { title: "c".into(), cwd: "C:/demo".into(), session_id: Some(SID.into()), name: "hand".into() };
        let none = |_: &str, _: &Path| false;
        let hosted = |sid: &str| sid == SID;
        for listed in [row(SessionState::Working, Some(7)), row(SessionState::Done, None)] {
            let sessions = [listed.clone()];
            for on_click in [false, true] {
                assert_eq!(
                    plan_hosted(&claude, &world(&sessions, &[], on_click, &none), &hosted),
                    Ok(Reopen::Attach { title: "c".into(), session: listed.clone() }),
                    "{:?}",
                    listed.state
                );
            }
            let docked = SavedTab::Dock { panels: vec![claude.clone()], layout: Layout::Leaf(0), focused: 0 };
            let Ok(Reopen::Dock { panels, .. }) = plan_hosted(&docked, &world(&sessions, &[], false, &none), &hosted) else { panic!() };
            assert!(matches!(&panels[0].1, Ok(Reopen::Attach { .. })), "in a dock too");
        }
        let gone = plan_hosted(&claude, &world(&[], &[], false, &none), &hosted);
        assert_eq!(gone, Err("it has no conversation to resume".into()), "the host lists it no more");
        let not_ours = [row(SessionState::Done, None)];
        assert!(plan_hosted(&claude, &world(&not_ours, &[], false, &none), &|_| false).is_err(), "only Supraman's are woken");
    }

    fn attach(name: &str) -> SavedTab {
        SavedTab::Attach { title: "a".into(), cwd: "C:/demo".into(), id: SID[..8].into(), session_id: Some(SID.into()), name: name.into() }
    }

    fn row(state: SessionState, pid: Option<u32>) -> Session {
        Session {
            id: SID[..8].into(),
            session_id: SID.into(),
            name: "worker".into(),
            cwd: "C:/demo".into(),
            kind: Kind::Background,
            state: Some(state),
            status: None,
            waiting_for: None,
            pid,
            started_at: None,
        }
    }

    fn panel(id: u64) -> SavedTab {
        SavedTab::Git { title: format!("Git · {id}"), folder: format!("C:/r{id}").into() }
    }

    /// Every layout a dock reaches by the menu's add and the edge drops, each split given a ratio of its own.
    fn reachable() -> Vec<Layout<u64>> {
        use supraman_ui::dock::layout::{Dropped, Zone};
        let mut all = vec![Layout::Leaf(1)];
        let mut at = 0;
        while at < all.len() {
            let (from, next) = (all[at].clone(), all[at].len() as u64 + 1);
            let mut grown: Vec<Layout<u64>> = from.add(next).into_iter().collect();
            for target in from.panels() {
                for zone in [Zone::Left, Zone::Right, Zone::Top, Zone::Bottom] {
                    if let Some(Dropped::Layout(l)) = from.drop(target, zone, next) {
                        grown.push(l);
                    }
                }
            }
            for l in grown {
                if !all.contains(&l) {
                    all.push(l);
                }
            }
            at += 1;
        }
        all.into_iter()
            .filter(|l| l.len() > 1)
            .map(|l| [(&[][..], 0.3), (&[0][..], 0.7), (&[1][..], 0.6)].iter().fold(l, |l, (path, r)| l.with_ratio(path, *r).unwrap_or(l)))
            .collect()
    }

    #[test]
    fn a_dock_of_every_reachable_layout_round_trips_with_its_ratios_and_focused_panel() {
        let layouts = reachable();
        assert!(layouts.iter().any(|l| l.len() == 4) && layouts.iter().any(|l| matches!(l, Layout::Split { axis: supraman_ui::dock::layout::Axis::Rows, .. })), "quarters and rows reached");
        let home = tempfile::tempdir().unwrap();
        for layout in layouts {
            let panels = layout.panels();
            let (tab, focused) = (panels[panels.len() - 1], panels[0]);
            let entry = dock(&layout, tab, focused, |p| Some(panel(p))).expect("a dock of saved panels");
            let tabs = SavedTabs { tabs: vec![panel(9), entry], active: Some(1) };
            save(home.path(), &tabs).unwrap();
            let (back, notice) = load(home.path());
            assert_eq!((&back, notice), (&tabs, None), "{layout:?}");
            let SavedTab::Dock { panels: saved, layout: by_index, focused: at } = &back.tabs[1] else { panic!("a dock entry") };
            assert_eq!(saved[0], panel(tab), "the tab's own panel first");
            let ids: Vec<Option<u64>> = saved.iter().map(|p| p.title().strip_prefix("Git · ").and_then(|n| n.parse().ok())).collect();
            assert_eq!(docked(by_index, *at, &ids), Some((tab, layout.clone(), focused)), "the same slots, ratios and focus");
        }
    }

    #[test]
    fn an_old_file_without_docks_reads_and_writes_flat_as_before() {
        let old = r#"{"tabs":[{"kind":"git","title":"Git · repo","folder":"C:/r"},{"kind":"shell","title":"pwsh 1","cwd":"C:/a"}],"active":1}"#;
        let tabs: SavedTabs = serde_json::from_str(old).unwrap();
        assert!(tabs.tabs.iter().all(|t| !matches!(t, SavedTab::Dock { .. })));
        assert_eq!(serde_json::to_string(&tabs).unwrap(), old, "flat tabs keep today's shape");
    }

    #[test]
    fn a_saved_dock_leaves_out_unsaved_panels_and_one_left_is_a_plain_tab() {
        let three = Layout::Leaf(1).add(2).unwrap().add(3).unwrap().with_ratio(&[], 0.25).unwrap();
        let no_details = |p: u64| (p != 2).then(|| panel(p));
        let Some(SavedTab::Dock { panels, layout, focused }) = dock(&three, 1, 3, no_details) else { panic!("two panels are a dock") };
        assert_eq!((panels, focused), (vec![panel(1), panel(3)], 1));
        assert_eq!(layout, Layout::Leaf(1).add(2).unwrap().with_ratio(&[], 0.25).unwrap().map(&|p: u64| p as usize - 1), "closed up, the ratio kept");
        let Some(SavedTab::Dock { panels, .. }) = dock(&three, 2, 2, no_details) else { panic!() };
        assert_eq!(panels[0], panel(1), "the tab's own unsaved: the next panel is the tab");
        assert_eq!(dock(&three, 1, 1, |p| (p == 3).then(|| panel(p))), Some(panel(3)), "one left: a plain tab");
        assert_eq!(dock(&three, 1, 1, |_| None), None);
    }

    #[test]
    fn a_dock_whose_panels_fail_reopens_with_the_rest_closed_up() {
        let three = Layout::Leaf(0usize).add(1).unwrap().add(2).unwrap().with_ratio(&[], 0.3).unwrap();
        let back = |ids: &[Option<u64>], focused| docked(&three, focused, ids);
        assert_eq!(back(&[Some(10), Some(11), Some(12)], 2), Some((10, three.map(&|i| 10 + i as u64), 12)));
        let rest = Layout::Leaf(10).add(12).unwrap().with_ratio(&[], 0.3).unwrap();
        assert_eq!(back(&[Some(10), None, Some(12)], 1), Some((10, rest, 10)), "the failed panel closes up; its focus goes to the tab");
        let Some((tab, layout, focused)) = back(&[None, Some(11), Some(12)], 2) else { panic!("two came back") };
        assert_eq!((tab, layout.panels(), focused), (11, vec![11, 12], 12), "the tab's own failed: the first left is the tab");
        assert_eq!(back(&[None, Some(11), None], 1), None, "one left: a plain tab");
        assert_eq!(back(&[None, None, None], 0), None);
        assert_eq!(back(&[Some(10), Some(10), Some(12)], 0), None, "two panels reopened as one: flat");
        assert_eq!(docked(&three, 0, &[Some(1), Some(2)]), None, "a layout over other indices: flat");
    }

    #[test]
    fn a_dock_plans_each_panel_and_a_dock_inside_one_fails() {
        let has = |_: &str, _: &Path| false;
        let world = world(&[], &[], false, &has);
        let gone = SavedTab::Git { title: "Git · x".into(), folder: "C:/gone".into() };
        let inner = SavedTab::Dock { panels: vec![panel(1), panel(2)], layout: Layout::Leaf(0).add(1).unwrap(), focused: 0 };
        let saved = SavedTab::Dock { panels: vec![panel(1), gone, inner], layout: Layout::Leaf(0).add(1).unwrap().add(2).unwrap(), focused: 1 };
        let Ok(Reopen::Dock { panels, layout, focused }) = plan(&saved, &world) else { panic!("a dock plans") };
        assert_eq!((layout.len(), focused), (3, 1));
        assert_eq!(panels[0], ("Git · 1".into(), Ok(Reopen::Git { title: "Git · 1".into(), folder: "C:/r1".into() })));
        assert!(panels[1].1.as_ref().is_err_and(|e| e.contains("is gone")));
        assert_eq!(panels[2].1, Err("a dock holds no dock".into()));
    }

    #[test]
    fn the_file_round_trips_in_order_with_the_active_tab() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(load(home.path()), (SavedTabs::default(), None), "no file, nothing to reopen and no notice");
        let tabs = SavedTabs {
            tabs: vec![
                SavedTab::Shell { title: "pwsh 1".into(), cwd: "C:/a".into(), shell: None },
                SavedTab::Claude { title: "c".into(), cwd: "C:/b".into(), session_id: Some(SID.into()), name: "hand".into() },
                attach("worker"),
                SavedTab::Work { title: "Work · w".into(), target: Target::Group("w".into()) },
                SavedTab::Work { title: "Work · shop".into(), target: Target::Folder("C:/code/shop".into()) },
            ],
            active: Some(2),
        };
        save(home.path(), &tabs).unwrap();
        assert_eq!(load(home.path()), (tabs, None));
        std::fs::write(path(home.path()), "{").unwrap();
        let (bad, notice) = load(home.path());
        assert_eq!(bad, SavedTabs::default());
        assert!(notice.is_some_and(|n| n.contains("tabs.json") && n.ends_with("no tabs are reopened")));
    }

    #[test]
    fn a_claude_tabs_program_title_is_kept_and_a_file_without_one_loads() {
        let old = format!(
            r#"{{"tabs":[{{"kind":"claude","title":"c","cwd":"C:/b","session_id":"{SID}","name":"hand"}},{{"kind":"attach","title":"a","cwd":"C:/demo","id":"{}","session_id":"{SID}","name":"worker"}}],"active":0}}"#,
            &SID[..8]
        );
        let tabs: SavedTabs = serde_json::from_str(&old).unwrap();
        assert_eq!(tabs.tabs.iter().map(|t| (t.title(), t.program_title())).collect::<Vec<_>>(), [("c", None), ("a", None)]);
        assert_eq!(serde_json::to_string(&tabs).unwrap(), old, "a tab whose program set none keeps today's shape");

        let titled = SavedTab::Claude { title: Titles::new("c".into(), Some("\u{2733} supraman")), cwd: "C:/b".into(), session_id: Some(SID.into()), name: "hand".into() };
        let json = serde_json::to_value(&titled).unwrap();
        assert_eq!((&json["title"], &json["program_title"]), (&"c".into(), &"\u{2733} supraman".into()), "beside the title an earlier version reads");
        assert_eq!(serde_json::from_value::<SavedTab>(json).unwrap(), titled);
    }

    #[test]
    fn a_program_title_is_kept_with_claudes_idle_mark() {
        for (set, kept) in [("\u{25D0} fix tray", "\u{2733} fix tray"), ("\u{2733} fix tray", "\u{2733} fix tray"), ("claude", "claude"), ("a plan", "a plan"), ("\u{2733}", "\u{2733}")] {
            assert_eq!(Titles::new("c".into(), Some(set)).program_title.as_deref(), Some(kept), "{set}");
        }
    }

    #[test]
    fn a_work_tab_comes_back_on_its_folder_or_group() {
        let has = |_: &str, _: &Path| false;
        let (folder, group) = (Target::Folder("C:/code/shop".into()), Target::Group("shop".into()));
        let listed = [folder.clone(), group.clone()];
        let world = world(&[], &listed, false, &has);
        for target in [&folder, &group] {
            let saved = SavedTab::Work { title: "Work · shop".into(), target: target.clone() };
            let back: SavedTab = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
            assert_eq!(plan(&back, &world), Ok(Reopen::Work { target: target.clone() }), "{target:?}");
        }
        let gone = SavedTab::Work { title: "Work · old".into(), target: Target::Folder("C:/code/old".into()) };
        assert_eq!(plan(&gone, &world), Err("old is no longer listed".into()));
    }

    #[test]
    fn a_git_tab_comes_back_with_its_title_and_folder() {
        let folder = PathBuf::from("C:/demo/repo");
        let saved = SavedTab::Git { title: "Git · repo".into(), folder: folder.clone() };
        let home = tempfile::tempdir().unwrap();
        save(home.path(), &SavedTabs { tabs: vec![saved.clone()], active: Some(0) }).unwrap();
        let (back, notice) = load(home.path());
        assert_eq!((back.tabs.as_slice(), notice), (std::slice::from_ref(&saved), None));
        let has = |_: &str, _: &Path| false;
        let world = world(&[], &[], false, &has);
        assert_eq!(plan(&back.tabs[0], &world), Ok(Reopen::Git { title: "Git · repo".into(), folder: folder.clone() }));
        let gone = SavedTab::Git { title: "Git · x".into(), folder: PathBuf::from("C:/demo/gone") };
        assert!(plan(&gone, &world).unwrap_err().contains("is gone"));

        let old = serde_json::json!({ "kind": "git", "title": "Git · repo", "folder": folder, "widths": [200, 90, 300, 130, 70], "panel": 360 });
        assert_eq!(serde_json::from_value::<SavedTab>(old).unwrap(), saved, "a tab saved with its sizes loads without them");
    }

    #[test]
    fn each_kind_comes_back_as_its_setting_and_its_session_say() {
        let has: &dyn Fn(&str, &Path) -> bool = &|sid, _| sid == SID;
        let none: &dyn Fn(&str, &Path) -> bool = &|_, _| false;
        let ws = [Target::Group("w".into())];
        let shell = SavedTab::Shell { title: "s".into(), cwd: "C:/a".into(), shell: None };
        assert_eq!(plan(&shell, &world(&[], &ws, false, has)), Ok(Reopen::Shell { title: "s".into(), cwd: "C:/a".into(), shell: None }));
        let gone = SavedTab::Shell { title: "s".into(), cwd: "C:/gone".into(), shell: None };
        assert!(plan(&gone, &world(&[], &ws, false, has)).unwrap_err().contains("folder"));

        let work = SavedTab::Work { title: "t".into(), target: Target::Group("w".into()) };
        assert_eq!(plan(&work, &world(&[], &ws, false, has)), Ok(Reopen::Work { target: Target::Group("w".into()) }));
        assert_eq!(plan(&work, &world(&[], &[], false, has)), Err("w is no longer listed".into()), "a group gone");

        let claude = SavedTab::Claude { title: "c".into(), cwd: "C:/b".into(), session_id: Some(SID.into()), name: "hand".into() };
        let Ok(Reopen::Resume { session, .. }) = plan(&claude, &world(&[], &ws, false, has)) else { panic!("resumes at once by default") };
        assert_eq!((session.session_id.as_str(), session.name.as_str(), session.kind), (SID, "hand", Kind::Interactive));
        assert_eq!(plan(&claude, &world(&[], &ws, true, has)), Ok(Reopen::Placeholder(claude.clone())));
        assert!(plan(&claude, &world(&[], &ws, false, none)).is_err(), "a transcript deleted since");
        let elsewhere = [Session { kind: Kind::Interactive, ..row(SessionState::Working, Some(9)) }];
        assert!(plan(&claude, &world(&elsewhere, &ws, false, has)).unwrap_err().contains("another terminal"), "never a second process");
        let short = SavedTab::Claude { title: "c".into(), cwd: "C:/b".into(), session_id: Some(SID[..8].into()), name: String::new() };
        assert!(plan(&short, &world(&[], &ws, false, &|_, _| true)).is_err(), "never a short id: it would start a new session");
        let fresh = SavedTab::Claude { title: "c".into(), cwd: "C:/b".into(), session_id: None, name: String::new() };
        assert!(plan(&fresh, &world(&[], &ws, false, has)).is_err());
    }

    #[test]
    fn a_hand_tab_follows_its_sessions_chain_and_attaches_to_a_running_continuation() {
        const NEXT: &str = "0a0b0c0d-0000-4000-8000-000000000002";
        let ws = [Target::Group("w".into())];
        let saved = SavedTab::Claude { title: "c".into(), cwd: "C:/b".into(), session_id: Some(SID.into()), name: "workman".into() };
        let newest = |sid: &str| if sid == SID { NEXT.to_string() } else { sid.to_string() };
        let followed = saved.clone().followed(newest);
        assert_eq!(followed, SavedTab::Claude { title: "c".into(), cwd: "C:/b".into(), session_id: Some(NEXT.into()), name: "workman".into() });
        assert_eq!(followed.clone().followed(newest), followed);
        let shell = SavedTab::Shell { title: "s".into(), cwd: "C:/a".into(), shell: None };
        assert_eq!(shell.clone().followed(|_| NEXT.to_string()), shell, "only a hand tab's session follows");

        let continuation = Session { id: NEXT[..8].into(), session_id: NEXT.into(), ..row(SessionState::Blocked, Some(9)) };
        let none: &dyn Fn(&str, &Path) -> bool = &|_, _| false;
        assert_eq!(
            plan(&followed, &world(std::slice::from_ref(&continuation), &ws, false, none)),
            Ok(Reopen::Attach { title: "c".into(), session: continuation.clone() }),
            "the running background continuation is attached, never resumed a second time"
        );
        let has: &dyn Fn(&str, &Path) -> bool = &|sid, _| sid == NEXT;
        let Ok(Reopen::Resume { session, .. }) = plan(&followed, &world(&[], &ws, false, has)) else { panic!("a stopped continuation resumes") };
        assert_eq!(session.session_id, NEXT);
    }

    #[test]
    fn a_plain_tab_reopens_with_the_shell_it_had_and_an_old_file_with_the_default() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(path(home.path()), r#"{"tabs":[{"kind":"shell","title":"pwsh 1","cwd":"C:/a"}],"active":0}"#).unwrap();
        let (old, notice) = load(home.path());
        assert_eq!((old.tabs.as_slice(), notice), (&[SavedTab::Shell { title: "pwsh 1".into(), cwd: "C:/a".into(), shell: None }][..], None), "a file without the shell loads");
        let ws = [Target::Group("w".into())];
        let has: &dyn Fn(&str, &Path) -> bool = &|_, _| false;
        assert_eq!(plan(&old.tabs[0], &world(&[], &ws, false, has)), Ok(Reopen::Shell { title: "pwsh 1".into(), cwd: "C:/a".into(), shell: None }));

        let cmd = SavedShell { program: r"C:\Windows\System32\cmd.exe".into(), args: vec!["/k".into(), r#""C:\VS 18\VsDevCmd.bat""#.into()] };
        let tabs = SavedTabs { tabs: vec![SavedTab::Shell { title: "cmd 4".into(), cwd: "C:/a".into(), shell: Some(cmd.clone()) }], active: None };
        save(home.path(), &tabs).unwrap();
        let (back, _) = load(home.path());
        assert_eq!(back, tabs);
        assert_eq!(plan(&back.tabs[0], &world(&[], &ws, false, has)), Ok(Reopen::Shell { title: "cmd 4".into(), cwd: "C:/a".into(), shell: Some(cmd) }));
        let uninstalled = SavedTab::Shell { title: "x 5".into(), cwd: "C:/a".into(), shell: Some(SavedShell { program: r"C:\x\gone.exe".into(), args: vec![] }) };
        assert_eq!(plan(&uninstalled, &world(&[], &ws, false, has)), Ok(Reopen::Shell { title: "x 5".into(), cwd: "C:/a".into(), shell: None }), "a shell no longer installed: the default");
    }

    #[test]
    fn an_attached_session_reattaches_only_while_it_runs_and_never_restarts_unasked() {
        let has: &dyn Fn(&str, &Path) -> bool = &|_, _| true;
        let live = [row(SessionState::Working, Some(7))];
        let Ok(Reopen::Attach { session, .. }) = plan(&attach("worker"), &world(&live, &[], false, has)) else { panic!("live: attach") };
        assert_eq!(session.id, &SID[..8]);
        let stopped = [row(SessionState::Stopped, None)];
        for sessions in [&stopped[..], &[]] {
            for on_click in [false, true] {
                assert_eq!(plan(&attach("worker"), &world(sessions, &[], on_click, has)), Ok(Reopen::Placeholder(attach("worker"))));
            }
        }
        let Reopen::Placeholder(saved) = plan(&attach("worker"), &world(&stopped, &[], false, has)).unwrap() else { unreachable!() };
        let session = saved.session().unwrap();
        assert_eq!((session.id.as_str(), session.session_id.as_str(), session.kind), (&SID[..8], SID, Kind::Background));
        assert!(plan(&attach("fm-alpha-tab"), &world(&stopped, &[], false, has)).is_err(), "Supraman's own");
        assert!(plan(&attach("worker"), &world(&[], &[], false, &|_, _| false)).is_err(), "deleted");
    }
}
