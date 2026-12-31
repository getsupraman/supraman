//! The prompt tab of New task… and New scheduled task…; Send turns it into a [+] session tab.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{AnyElement, AppContext as _, ClickEvent, Context, Entity, FontWeight, ScrollHandle, SharedString, Subscription, Window, div, prelude::*};
use supraman_core::paths::path_key;
use supraman_ui::surfaces::banner;
use supraman_ui::controls::button;
use supraman_ui::patterns::details::{self, Section};
use supraman_ui::hit::hit_target;
use supraman_ui::text::input::{InputEvent, TextInput};
use theme::ActiveTheme as _;

use super::hand_tab::{FirstPrompt, HandLaunch};
use super::schedules::At;
use super::{FleetView, Tab, TabKind};
use crate::fleet::{EntryNode, SessionRow};
use crate::schedules;

/// claude's `--permission-mode` values the page offers; never `bypassPermissions`.
pub const MODES: [&str; 4] = ["default", "acceptEdits", "auto", "plan"];

pub const DEFAULT_MODE: &str = "auto";

pub const SCHEDULE_ASK: &str = "Set this up as a Supraman schedule (supraman-scheduler skill); ask me what is open, then add it and show the dry run:";

const RECENT: usize = 8;

pub struct StartPage {
    /// A group's name or a top-level folder's key.
    pub entry: String,
    pub scheduled: bool,
    pub folder: PathBuf,
    pub mode: &'static str,
    pub input: Entity<TextInput>,
    pub error: Option<String>,
    /// Send's PATH lookup and prompt file are being made; a second Send waits for them.
    pub sending: bool,
    pub scroll: ScrollHandle,
    _events: Subscription,
}

/// A scheduled task's tab: the first pending schedule of its folder created at or after `since` is the one it asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsksSchedule {
    /// The folder's [`supraman_core::schedule::folder_key`].
    pub folder_key: String,
    pub since: i64,
    pub found: Option<(String, String)>,
}

/// A prompt's first non-blank line, cut at 80 characters: its tab's title.
fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    match line.char_indices().nth(80) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_string(),
    }
}

pub fn first_prompt(text: &str, scheduled: bool) -> String {
    if scheduled { format!("{SCHEDULE_ASK}\n{text}") } else { text.to_string() }
}

/// The entry's listed folders, and `chosen` when it is one of its shown children, each once in the tree's order.
pub fn folders(entry: &EntryNode, chosen: Option<&Path>) -> Vec<(String, PathBuf)> {
    let chosen = chosen.map(path_key);
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for f in entry.folders.iter().filter(|f| f.listed() || chosen.as_ref() == Some(&path_key(&f.path))) {
        if !out.iter().any(|(_, p)| path_key(p) == path_key(&f.path)) {
            out.push((f.name.clone(), f.path.clone()));
        }
    }
    out
}

/// The prompt file a Send launches with, or why it does not: `claude` resolved on PATH and the file written whole.
fn prompt_file(claude: &str, home: Option<&Path>, prompt: &str) -> Result<PathBuf, String> {
    let (path, pathext, _) = supraman_core::platform::shell::process_env();
    if let Some(why) = super::shells::cmd_refusal(super::shells::launched_file(claude, &path, &pathext).as_deref(), prompt) {
        return Err(why);
    }
    write_prompt(home, prompt).map_err(|e| format!("Not sent: cannot write the prompt to the home ({e})."))
}

/// Written whole before the launch; the launch script deletes it once read.
fn write_prompt(home: Option<&Path>, text: &str) -> std::io::Result<PathBuf> {
    let dir = home.map_or_else(|| std::env::temp_dir().join("supraman-prompts"), supraman_core::home::prompts_dir);
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{}-{}.txt", supraman_core::time::now_ms(), supraman_core::time::hex6()));
    supraman_core::fs::write_atomic(&file, text.as_bytes())?;
    Ok(file)
}

impl FleetView {
    /// A new prompt tab, one per opening; `folder` preselects one of the entry's.
    pub fn open_start(&mut self, entry: &str, folder: Option<PathBuf>, scheduled: bool, window: &mut Window, cx: &mut Context<Self>) -> Option<u64> {
        self.dialogs.menu = None;
        let choices = folders(self.tree().entry(entry)?, folder.as_deref());
        let folder = folder
            .filter(|f| choices.iter().any(|(_, p)| path_key(p) == path_key(f)))
            .or_else(|| choices.first().map(|(_, p)| p.clone()))?;
        let placeholder = if scheduled { "What should run, and when? Enter sends, Shift+Enter adds a line." } else { "What should claude do? Enter sends, Shift+Enter adds a line." };
        let input = cx.new(|cx| TextInput::new(placeholder, None, window, cx).enter_confirms());
        let tab = self.next_tab_id;
        self.next_tab_id += 1;
        let events = cx.subscribe_in(&input, window, move |this: &mut Self, _, event: &InputEvent, _, cx| match event {
            InputEvent::Confirm => this.send_start(tab, cx),
            InputEvent::Edited => {
                if let Some(page) = this.start_page_mut(tab) {
                    page.error = None;
                }
                cx.notify();
            }
            InputEvent::ConfirmBack | InputEvent::Cancel | InputEvent::Refused(_) | InputEvent::Submit | InputEvent::Pressed => {}
        });
        let title = if scheduled { format!("New scheduled task · {entry}") } else { format!("New task · {entry}") };
        let page = StartPage { entry: entry.to_string(), scheduled, folder: folder.clone(), mode: DEFAULT_MODE, input: input.clone(), error: None, sending: false, scroll: ScrollHandle::new(), _events: events };
        self.tabs.push(Tab::new(tab, title, TabKind::Start(page), Some(folder)));
        self.active = Some(tab);
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
        Some(tab)
    }

    pub fn start_page(&self, tab: u64) -> Option<&StartPage> {
        match &self.tab(tab)?.kind {
            TabKind::Start(page) => Some(page),
            _ => None,
        }
    }

    fn start_page_mut(&mut self, tab: u64) -> Option<&mut StartPage> {
        match &mut self.tabs.iter_mut().find(|t| t.id == tab)?.kind {
            TabKind::Start(page) => Some(page),
            _ => None,
        }
    }

    /// The prompt box keeps the focus, so typing goes on after a pick.
    pub fn set_start_choice(&mut self, tab: u64, folder: Option<PathBuf>, mode: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.start_page_mut(tab) {
            let input = page.input.clone();
            input.update(cx, |input, cx| input.focus(window, cx));
            if let Some(folder) = folder {
                page.folder = folder;
            }
            if let Some(mode) = mode {
                page.mode = mode;
            }
            cx.notify();
        }
    }

    /// The tab becomes a [+] session tab in the chosen folder, titled by the text's first line.
    pub fn send_start(&mut self, tab: u64, cx: &mut Context<Self>) {
        let Some(page) = self.start_page(tab).filter(|p| !p.sending) else { return };
        let text = page.input.read(cx).text().trim().to_string();
        let (scheduled, folder, mode) = (page.scheduled, page.folder.clone(), page.mode);
        let folder_key = supraman_core::schedule::folder_key(&folder);
        if text.is_empty() {
            if let Some(page) = self.start_page_mut(tab) {
                page.error = Some("Nothing to send.".into());
            }
            cx.notify();
            return;
        }
        let prompt = first_prompt(&text, scheduled);
        let since = supraman_core::time::now_ms();
        let claude = self.claude_command.clone();
        let (home, command) = (self.home.clone(), claude.clone());
        if let Some(page) = self.start_page_mut(tab) {
            page.sending = true;
        }
        let ready = cx.background_executor().spawn(async move { prompt_file(&command, home.as_deref(), &prompt) });
        cx.spawn(async move |this, cx| {
            let ready = ready.await;
            let orphan = this.update(cx, |this, cx| {
                let Some(page) = this.start_page_mut(tab) else {
                    return ready.ok();
                };
                page.sending = false;
                match ready {
                    Ok(file) => {
                        let first = FirstPrompt { file, mode };
                        this.hand_claude_in(Some(tab), HandLaunch { first: Some(first), ..HandLaunch::new(folder, first_line(&text), claude) }, cx);
                        this.activate_tab(tab, cx);
                        if scheduled && let Some(t) = this.tab_mut(tab) {
                            t.asks_schedule = Some(AsksSchedule { folder_key, since, found: None });
                        }
                    }
                    Err(why) => page.error = Some(why),
                }
                cx.notify();
                None
            });
            if let Ok(Some(file)) = orphan {
                cx.background_spawn(async move { std::fs::remove_file(file) }).await.ok();
            }
        })
        .detach();
        cx.notify();
    }

    /// After each schedule poll: a scheduled task's tab finds the pending schedule its session added.
    pub(super) fn find_asked_schedules(&mut self) {
        for tab in &mut self.tabs {
            let Some(ask) = tab.asks_schedule.as_mut().filter(|a| a.found.is_none()) else { continue };
            let rows = self.scheduling.schedules.get(&ask.folder_key).map(Vec::as_slice).unwrap_or_default();
            ask.found = rows
                .iter()
                .filter(|r| r.status == supraman_core::schedule::Status::Pending && r.schedule.created_at >= ask.since)
                .min_by_key(|r| r.schedule.created_at)
                .map(|r| (r.schedule.id.clone(), r.title().to_string()));
        }
    }

    pub(super) fn render_schedule_ask(&self, tab: u64, hits: &supraman_ui::hit::HitTargets, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.tab(tab)?.asks_schedule.as_ref()?;
        let (id, name) = ask.found.clone()?;
        let status = cx.theme().status().clone();
        let folder_key = ask.folder_key.clone();
        Some(
            banner::tinted(status.warning)
                .flex()
                .items_center()
                .gap_2()
                .m_2()
                .child(div().flex_1().min_w_0().child(SharedString::from(format!("Schedule {name} waits for your approval"))))
                .child(button::Button::new(hits, format!("start-schedule-open-{tab}")).label("Open").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_schedule(&folder_key, &id, At::Top, cx);
                })))
                .into_any_element(),
        )
    }

    fn start_sections(&self, entry: &str) -> Vec<Section> {
        let mut out = Vec::new();
        let tree = self.tree();
        let keys: Vec<String> = tree.entry(entry).map(|e| folders(e, None)).unwrap_or_default().iter().map(|(_, p)| supraman_core::schedule::folder_key(p)).collect();
        let rows: Vec<&crate::schedules::ScheduleRow> = keys.iter().flat_map(|k| self.scheduling.schedules.get(k).into_iter().flatten()).collect();
        if !rows.is_empty() {
            let mut s = Section::new("schedules", "Schedules");
            for r in rows {
                s = s.link(schedules::status_words(r).0, r.title(), format!("schedule:{}", super::schedules::key(&r.key, &r.schedule.id)));
            }
            out.push(s);
        }
        let mut recent: Vec<(&str, &SessionRow)> = tree.entry(entry).into_iter().flat_map(|n| n.folders.iter().flat_map(|r| r.sessions.iter().map(move |s| (r.key.as_str(), s)))).collect();
        recent.sort_by_key(|(_, r)| std::cmp::Reverse(r.session.started_at.unwrap_or_default()));
        if !recent.is_empty() {
            let mut s = Section::new("recent", "Recent sessions");
            for (repo, r) in recent.into_iter().take(RECENT) {
                s = s.link(repo.rsplit('/').next().unwrap_or(repo), crate::fleet::display_name(&r.session), format!("session:{repo}\u{0}{}", r.session.session_id));
            }
            out.push(s);
        }
        out
    }

    fn open_start_link(&mut self, target: &str, cx: &mut Context<Self>) {
        if let Some((folder_key, id)) = target.strip_prefix("schedule:").and_then(|t| t.split_once('/')) {
            self.open_schedule(folder_key, id, At::Top, cx);
        } else if let Some((place, session_id)) = target.strip_prefix("session:").and_then(|t| t.split_once('\u{0}')) {
            let row = self.tree().rows().find(|r| r.session.session_id == session_id).cloned();
            if let Some(row) = row {
                self.open_row(&place.replace('/', " · "), &row, cx);
            }
        }
    }

    pub(super) fn render_start_page(&self, tab: u64, page: &StartPage, hits: &supraman_ui::hit::HitTargets, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tree = self.tree();
        let ws = tree.entry(&page.entry)?;
        let colors = cx.theme().colors().clone();
        let status = cx.theme().status().clone();
        let label = |text: &'static str| div().flex_none().w(supraman_ui::surfaces::form::LABEL_WIDTH).text_xs().text_color(colors.text_muted).child(text);
        let line = |name: &'static str| div().flex().flex_wrap().items_center().gap_2().min_w_0().child(label(name));
        let mut folder_line = line("Folder");
        for (i, (name, path)) in folders(ws, Some(&page.folder)).into_iter().enumerate() {
            let key = format!("start-folder-{i}");
            let selected = path_key(&path) == path_key(&page.folder);
            folder_line = folder_line.child(button::choice(hits, key, SharedString::from(name), selected, cx).on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| this.set_start_choice(tab, Some(path.clone()), None, window, cx),
            )));
        }
        let mut mode_line = line("Mode");
        for mode in MODES {
            let key = format!("start-mode-{mode}");
            mode_line = mode_line.child(button::choice(hits, key, mode, page.mode == mode, cx).on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| this.set_start_choice(tab, None, Some(mode), window, cx),
            )));
        }
        let form = div()
            .flex()
            .flex_col()
            .gap_3()
            .pb_4()
            .child(
                div()
                    .id("start-prompt")
                    .relative()
                    .child(page.input.clone())
                    .child(hit_target(hits, "start-prompt".into())),
            )
            .when(page.scheduled, |d| {
                d.child(div().text_xs().text_color(colors.text_muted).child(SharedString::from(format!("Sent after the line: {SCHEDULE_ASK}"))))
            })
            .child(folder_line)
            .child(mode_line)
            .children(page.error.clone().map(|e| banner::tinted(status.error).relative().child(SharedString::from(e)).child(hit_target(hits, "start-error".into()))));
        let actions = vec![
            button::Button::new(hits, "start-send").label("Send")
                .font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.send_start(tab, cx);
                }))
                .into_any_element(),
            button::Button::new(hits, "start-cancel").label("Cancel").fill(button::Fill::Outline)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.close_tab(tab, cx);
                }))
                .into_any_element(),
        ];
        let sections = self.start_sections(&page.entry);
        let on_link: details::OnLink<Self> = Rc::new(move |this: &mut Self, target: &str, _, cx| this.open_start_link(target, cx));
        let title = if page.scheduled { format!("New scheduled task in {}", page.entry) } else { format!("New task in {}", page.entry) };
        let key = format!("start-{tab}");
        let page = details::Page { key: &key, title, pill: None, sections: &sections, actions, scroll: &page.scroll, on_link: Some(on_link), top: Some(form.into_any_element()), over: None, bar: None };
        Some(details::render(page, hits, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_line_is_the_first_non_blank_one_cut_at_80() {
        assert_eq!(first_line("
  use postgres  
because"), "use postgres");
        assert_eq!(first_line(""), "");
        let long = "x".repeat(100);
        assert_eq!(first_line(&long), format!("{}…", "x".repeat(80)));
    }

    #[test]
    fn a_scheduled_task_asks_for_a_schedule_on_its_own_first_line() {
        assert_eq!(first_prompt("fix \"it\"\nnow", false), "fix \"it\"\nnow");
        let asked = first_prompt("every monday at 7: replay failures", true);
        assert_eq!(asked.lines().collect::<Vec<_>>(), [SCHEDULE_ASK, "every monday at 7: replay failures"]);
    }

    #[test]
    fn a_page_starts_in_auto() {
        assert_eq!(DEFAULT_MODE, "auto");
        assert!(MODES.contains(&DEFAULT_MODE));
    }

    #[test]
    fn the_folders_are_the_entrys_each_once() {
        let folder = |key: &str, path: &str| crate::fleet::FolderNode { key: key.into(), name: key.rsplit('/').next().unwrap().into(), path: path.into(), kind: supraman_core::FolderKind::Git, branch: None, sessions: vec![], more: 0, scheduled: Default::default(), pos: Some(supraman_core::folders::Pos::member(0, 0)), parent: None, shows_subfolders: false, excluded: false };
        let child = crate::fleet::FolderNode { pos: None, parent: Some("demo/Alpha".into()), ..folder("demo/Alpha/web", "C:/demo/Alpha/web") };
        let entry = EntryNode { name: "demo".into(), group: true, folders: vec![folder("demo/Alpha", "C:/demo/Alpha"), child, folder("demo/Same", "c:/DEMO/alpha")] };
        let names = |chosen: Option<&str>| folders(&entry, chosen.map(std::path::Path::new)).into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        assert_eq!(names(None), ["Alpha"], "a shown child is no folder of the entry");
        assert_eq!(names(Some("C:/demo/Alpha/web")), ["Alpha", "web"], "unless it is the one preselected");
        assert!(!MODES.contains(&"bypassPermissions"));
    }

    #[test]
    fn the_prompt_file_holds_the_text_byte_for_byte() {
        let home = tempfile::tempdir().unwrap();
        let text = "say \"hi\" to $env:USERNAME\n'quoted' `tick` % é 中\r\nend";
        let file = write_prompt(Some(home.path()), text).unwrap();
        assert!(file.starts_with(home.path().join("prompts")));
        assert_eq!(std::fs::read(&file).unwrap(), text.as_bytes());
    }
}
