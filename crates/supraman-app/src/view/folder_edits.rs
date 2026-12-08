//! The sidebar's edits of folders.toml: Add Folder, Add Group, Rename, Remove Folder, Remove Group, a folder dropped
//! or group dropped elsewhere, Show/Hide sub folders and Exclude/Include a shown sub folder, each written off the UI thread.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use gpui::{Context, Window};
use supraman_core::folders::{self, Entries, Place, Pos};
use supraman_core::paths::{folder_name, path_key};
use supraman_core::schedule::Registrar;
use supraman_core::{CoreError, text};

use super::FleetView;
use super::left::{PendingReveal, fold};
use super::listed;
use super::menu::{Confirm, Confirmed, MenuAction};
use super::schedules::{drop_schedule, sync_now};

mod drop;
mod group_name;
mod leaving;

pub use drop::{DraggedFolder, DraggedGroup, Target, group_landing, landing};
pub use group_name::{FIELD, GroupName, GroupNameEvent};
pub use leaving::{KEY as REMOVE_KEY, Leaving, RemoveQuestion, orphans};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderEdit {
    /// At the end of the top level, or of the group named.
    AddFolder { path: PathBuf, group: Option<String> },
    AddGroup(String),
    RenameGroup { from: String, to: String },
    /// The folder at `pos`, while it is still `path` there.
    RemoveFolder { pos: Pos, path: PathBuf },
    RemoveGroup { name: String, with_folders: bool },
    /// The folder at `from`, while it is still `path` there, moved to `to` ([`landing`]).
    MoveFolder { from: Pos, path: PathBuf, to: Place },
    /// `path`, the entry at `pos` or a folder of its tree at any depth while that entry still holds it, showing its
    /// direct child folders or not.
    ShowSubfolders { pos: Pos, path: PathBuf, show: bool },
    /// The group moved to `to` among the top-level entries ([`group_landing`]).
    MoveGroup { name: String, to: usize },
    /// The shown sub folder `path`, at any depth, left out by the entry at `pos` while that entry still holds it.
    ExcludeFolder { pos: Pos, path: PathBuf },
    IncludeFolder { pos: Pos, path: PathBuf },
}

impl FolderEdit {
    /// `entries` changed, and the words that say what was done.
    pub fn apply(&self, entries: &mut Entries) -> supraman_core::Result<String> {
        match self {
            FolderEdit::AddFolder { path, group } => {
                let name = folder_name(path);
                match group {
                    Some(g) => {
                        entries.add_folder(path, &Place::Group { name: g.clone(), index: usize::MAX })?;
                        Ok(format!("Added {name} to {g}."))
                    }
                    None => {
                        entries.add_folder(path, &Place::Top(usize::MAX))?;
                        Ok(format!("Added {name}."))
                    }
                }
            }
            FolderEdit::AddGroup(name) => {
                entries.add_group(name, usize::MAX)?;
                Ok(format!("Added group {name}."))
            }
            FolderEdit::RenameGroup { from, to } => {
                entries.rename_group(from, to)?;
                Ok(format!("Renamed group {from} to {to}."))
            }
            FolderEdit::RemoveFolder { pos, path } => {
                still_at(entries, *pos, path)?;
                entries.remove_folder(*pos)?;
                Ok(format!("Removed {} from the list; its files and sessions stay.", folder_name(path)))
            }
            FolderEdit::RemoveGroup { name, with_folders } => {
                let held = entries.groups().find(|(n, _)| n == name).map_or(0, |(_, f)| f.len());
                entries.remove_group(name, *with_folders)?;
                Ok(match with_folders {
                    true => format!("Removed group {name} and its {}.", text::count(held, "folder", "folders")),
                    false => format!("Removed group {name}; its folders are at the top level."),
                })
            }
            FolderEdit::MoveFolder { from, path, to } => {
                still_at(entries, *from, path)?;
                entries.move_folder(*from, to)?;
                Ok(match to {
                    Place::Group { name, .. } => format!("Moved {} into {name}.", folder_name(path)),
                    Place::Top(_) => format!("Moved {} to the top level.", folder_name(path)),
                })
            }
            FolderEdit::ShowSubfolders { pos, path, show } => {
                still_holds(entries, *pos, path)?;
                entries.set_show_subfolders(*pos, path, *show)?;
                Ok(match show {
                    true => format!("Showing the sub folders of {}.", folder_name(path)),
                    false => format!("Hid the sub folders of {}.", folder_name(path)),
                })
            }
            FolderEdit::MoveGroup { name, to } => {
                entries.move_group(name, *to)?;
                Ok(format!("Moved group {name}."))
            }
            FolderEdit::ExcludeFolder { pos, path } => {
                still_holds(entries, *pos, path)?;
                entries.set_excluded(*pos, path, true)?;
                Ok(format!("Excluded {}.", folder_name(path)))
            }
            FolderEdit::IncludeFolder { pos, path } => {
                still_holds(entries, *pos, path)?;
                entries.set_excluded(*pos, path, false)?;
                Ok(format!("Included {}.", folder_name(path)))
            }
        }
    }

    /// What a refusal of it starts with.
    fn refused(&self) -> String {
        match self {
            FolderEdit::AddFolder { path, .. } => format!("Cannot add {}", folder_name(path)),
            FolderEdit::AddGroup(name) => format!("Cannot add group {name}"),
            FolderEdit::RenameGroup { from, .. } => format!("Cannot rename group {from}"),
            FolderEdit::RemoveFolder { path, .. } => format!("Cannot remove {}", folder_name(path)),
            FolderEdit::RemoveGroup { name, .. } => format!("Cannot remove group {name}"),
            FolderEdit::MoveFolder { path, .. } => format!("Cannot move {}", folder_name(path)),
            FolderEdit::ShowSubfolders { path, show, .. } => format!("Cannot {} the sub folders of {}", if *show { "show" } else { "hide" }, folder_name(path)),
            FolderEdit::MoveGroup { name, .. } => format!("Cannot move group {name}"),
            FolderEdit::ExcludeFolder { path, .. } => format!("Cannot exclude {}", folder_name(path)),
            FolderEdit::IncludeFolder { path, .. } => format!("Cannot include {}", folder_name(path)),
        }
    }

    /// The tree row it makes, scrolled into view once read back.
    fn row(&self) -> Option<String> {
        match self {
            FolderEdit::AddFolder { path, group: None } => Some(fold::folder(&folder_name(path))),
            FolderEdit::AddFolder { path, group: Some(g) } => Some(fold::folder(&format!("{g}/{}", folder_name(path)))),
            FolderEdit::AddGroup(name) | FolderEdit::RenameGroup { to: name, .. } | FolderEdit::MoveGroup { name, .. } => Some(fold::group(name)),
            FolderEdit::MoveFolder { path, to: Place::Top(_), .. } => Some(fold::folder(&folder_name(path))),
            FolderEdit::MoveFolder { path, to: Place::Group { name, .. }, .. } => Some(fold::folder(&format!("{name}/{}", folder_name(path)))),
            FolderEdit::RemoveFolder { .. } | FolderEdit::RemoveGroup { .. } | FolderEdit::ShowSubfolders { .. } | FolderEdit::ExcludeFolder { .. } | FolderEdit::IncludeFolder { .. } => None,
        }
    }
}

/// Refused unless the entry at `pos` is still `path` or holds it in its tree: the list changed since the row was shown.
fn still_holds(entries: &Entries, pos: Pos, path: &Path) -> supraman_core::Result<()> {
    match entries.folder_at(pos) {
        Some(f) if path_key(&f.path) == path_key(path) || f.in_tree(path) => Ok(()),
        _ => Err(CoreError::NoEntry(path.display().to_string())),
    }
}

/// Refused unless the folder at `pos` is still `path`: the list changed since the row was shown.
fn still_at(entries: &Entries, pos: Pos, path: &Path) -> supraman_core::Result<()> {
    match entries.folder_at(pos) {
        Some(f) if path_key(&f.path) == path_key(path) => Ok(()),
        _ => Err(CoreError::NoEntry(path.display().to_string())),
    }
}

/// The schedules `leaving` deletes gone, each through the one remove, then one sync; the sync's failure is kept
/// apart since the entries are gone already. Blocking.
fn drop_leaving(home: &Path, registrar: &dyn Registrar, leaving: &Leaving) -> Result<Option<String>, String> {
    if !leaving.delete || leaving.schedules.is_empty() {
        return Ok(None);
    }
    let dropped: Result<Vec<()>, String> = leaving.schedules.iter().map(|(folder, id)| drop_schedule(home, folder, id).map_err(|e| format!("schedule {id}: {e}"))).collect();
    let synced = sync_now(home, registrar).err();
    dropped.map(|_| synced)
}

/// `edit` written under folders.toml's lock, then the list read back; blocking.
pub fn write(home: &Path, edit: &FolderEdit) -> Result<(String, listed::Read), String> {
    let (_, said) = folders::edit(home, |e| edit.apply(e)).map_err(|e| format!("{}: {e}", edit.refused()))?;
    Ok((said, listed::read(Some(home))))
}

/// Remove Group's question: its folders moved to the top level (the default), or removed with it; Cancel.
pub fn remove_group_question(name: &str, folders: usize) -> Confirm {
    let edit = |with_folders| Confirmed::EditFolders(FolderEdit::RemoveGroup { name: name.to_string(), with_folders });
    if folders == 0 {
        return Confirm::ask(format!("Remove the empty group {name}?"), "Remove Group", edit(false)).titled("Remove group");
    }
    Confirm::ask(
        format!("Remove the group {name}? Its {} can move to the top level or go from the list with it; no files or sessions are touched.", text::count(folders, "folder", "folders")),
        "Move its folders to the top level",
        edit(false),
    )
    .or("Remove its folders too", edit(true))
    .titled("Remove group")
}

impl FleetView {
    /// `edit` written off the UI thread; what it did, or why not, is the toast's.
    pub fn edit_folders(&mut self, edit: FolderEdit, cx: &mut Context<Self>) {
        self.edit_folders_leaving(edit, Leaving::default(), cx);
    }

    /// [`Self::edit_folders`], the schedules `leaving` deletes gone first; a failed delete writes no edit.
    pub fn edit_folders_leaving(&mut self, edit: FolderEdit, leaving: Leaving, cx: &mut Context<Self>) {
        let Some(home) = self.home.clone() else {
            return self.toast.show_why(format!("{}: no Supraman home", edit.refused()), |v: &mut Self| &mut v.toast, cx);
        };
        let generation = self.polls.folder_writes.fetch_add(1, Ordering::SeqCst) + 1;
        let (row, words) = (edit.row(), leaving.words(&edit));
        let registrar = self.scheduling.registrar.clone();
        let write = cx.background_executor().spawn(async move {
            let synced = drop_leaving(&home, &*registrar, &leaving).map_err(|e| format!("{}: {e}", edit.refused()))?;
            write(&home, &edit).map(|(said, read)| (said, read, synced))
        });
        cx.spawn(async move |this, cx| {
            let done = write.await;
            this.update(cx, |this, cx| {
                match done {
                    Ok((said, read, synced)) => {
                        if let Some(e) = synced {
                            this.scheduling.sync_errors.insert("tasks/sync".into(), e);
                        }
                        let writes = this.polls.folder_writes.load(Ordering::SeqCst);
                        if this.listed.apply(read, generation, writes) {
                            this.listed_changed(cx);
                        }
                        if let Some(row) = row {
                            this.reveal_new(PendingReveal::Row(row));
                        }
                        this.show_toast(words.unwrap_or(said), cx);
                    }
                    Err(why) => this.toast.show_why(why, |v: &mut Self| &mut v.toast, cx),
                }
                this.polls.poll_nudge.wake();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A dragged folder let go on `target`; nothing is written when it would stay where it is.
    pub(super) fn drop_folder(&mut self, dragged: &DraggedFolder, target: &Target, cx: &mut Context<Self>) {
        if let Some(to) = landing(&self.listed.entries, dragged.pos, target) {
            self.edit_folders(FolderEdit::MoveFolder { from: dragged.pos, path: dragged.path.clone(), to }, cx);
        }
    }

    /// A dragged group let go on `target`; nothing is written when it would stay where it is.
    pub(super) fn drop_group(&mut self, dragged: &DraggedGroup, target: &Target, cx: &mut Context<Self>) {
        if let Some(to) = group_landing(&self.listed.entries, &dragged.name, target) {
            self.edit_folders(FolderEdit::MoveGroup { name: dragged.name.clone(), to }, cx);
        }
    }

    /// A folder picked, added at the end of the top level or of `group`.
    pub fn add_folder(&mut self, group: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.dialogs.menu = None;
        if let Some(path) = self.dialogs.pick_folder.take() {
            return self.edit_folders(FolderEdit::AddFolder { path, group }, cx);
        }
        let title = match &group {
            Some(g) => format!("Add a folder to {g}"),
            None => "Add a folder to Supraman".to_string(),
        };
        supraman_ui::folder_picker::pick_folder(&title, window, cx, move |this, path, _, cx| this.edit_folders(FolderEdit::AddFolder { path, group: group.clone() }, cx));
    }

    /// The schedules `edit` would leave without a row, by folder and id.
    fn leaving(&self, edit: &FolderEdit) -> Vec<(PathBuf, String)> {
        let rows: Vec<_> = self.scheduling.schedules.values().flatten().collect();
        let lost = orphans(edit, &self.tree(), rows.iter().map(|r| (r.key.as_str(), r.schedule.id.as_str())));
        rows.iter().filter(|r| lost.iter().any(|(k, id)| *k == r.key && *id == r.schedule.id)).map(|r| (r.folder.clone(), r.schedule.id.clone())).collect()
    }

    /// Asked only while it would leave schedules without a row.
    fn remove_folder(&mut self, edit: FolderEdit, cx: &mut Context<Self>) {
        match self.leaving(&edit) {
            schedules if schedules.is_empty() => self.edit_folders(edit, cx),
            schedules => self.dialogs.remove = Some(RemoveQuestion::folder(edit, schedules, cx.focus_handle())),
        }
    }

    fn ask_remove_group(&mut self, name: String, cx: &mut Context<Self>) {
        let folders = self.listed.entries.groups().find(|(n, _)| *n == name).map_or(0, |(_, f)| f.len());
        match self.leaving(&FolderEdit::RemoveGroup { name: name.clone(), with_folders: true }) {
            schedules if schedules.is_empty() => self.dialogs.confirm = Some(remove_group_question(&name, folders)),
            schedules => self.dialogs.remove = Some(RemoveQuestion::group(&name, folders, schedules, cx.focus_handle())),
        }
    }

    pub(super) fn run_folder_action(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            MenuAction::AddFolder(group) => self.add_folder(group, window, cx),
            MenuAction::AddGroup => self.open_group_name(None, window, cx),
            MenuAction::RenameGroup(name) => self.open_group_name(Some(name), window, cx),
            MenuAction::RemoveFolder { pos, path } => self.remove_folder(FolderEdit::RemoveFolder { pos, path }, cx),
            MenuAction::RemoveGroup(name) => self.ask_remove_group(name, cx),
            MenuAction::ShowSubfolders { pos, path, show } => self.edit_folders(FolderEdit::ShowSubfolders { pos, path, show }, cx),
            MenuAction::ExcludeFolder { pos, path } => self.edit_folders(FolderEdit::ExcludeFolder { pos, path }, cx),
            MenuAction::IncludeFolder { pos, path } => self.edit_folders(FolderEdit::IncludeFolder { pos, path }, cx),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
