use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::paths::path_key;

use super::{Entries, FolderEntry};

/// The direct child folders of each showing folder at any depth, by that folder's [`path_key`].
pub type Shown = BTreeMap<String, Vec<PathBuf>>;

/// Build output and tool folders never worth a row, matched case-insensitively.
pub const SKIPPED: &[&str] = &["node_modules", "target", "bin", "obj", "__pycache__", "venv"];

/// `path`'s direct child folders, sorted by name: no file, no dot or hidden folder, none of [`SKIPPED`];
/// nothing when it cannot be read. Blocking.
pub fn subfolders(path: &Path) -> Vec<PathBuf> {
    read_subfolders(path).unwrap_or_default()
}

/// [`subfolders`], `None` when `path` cannot be read. Blocking.
pub fn read_subfolders(path: &Path) -> Option<Vec<PathBuf>> {
    let read = fs::read_dir(path).ok()?;
    let mut out: Vec<(String, PathBuf)> = read
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) || e.path().is_dir())
        .filter(|e| !crate::platform::fs::hidden(e))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let skipped = name.starts_with('.') || SKIPPED.iter().any(|s| s.eq_ignore_ascii_case(&name));
            (!skipped).then(|| (name.to_lowercase(), e.path()))
        })
        .collect();
    out.sort();
    Some(out.into_iter().map(|(_, p)| p).collect())
}

/// Each showing folder at any depth that could be read ([`Entries::showing`]); blocking.
pub fn shown(entries: &Entries) -> Shown {
    entries.showing().into_iter().filter_map(|p| Some((path_key(&p), read_subfolders(&p)?))).collect()
}

pub(super) fn lists(list: &[PathBuf], path: &Path) -> bool {
    let key = path_key(path);
    list.iter().any(|p| path_key(p) == key)
}

impl FolderEntry {
    /// Whether this folder leaves `path`, a folder in its tree, out.
    pub fn excludes(&self, path: &Path) -> bool {
        lists(&self.excluded, path)
    }

    /// Whether `path` shows its sub folders: this folder's own flag, else a nested folder's.
    pub fn shows(&self, path: &Path) -> bool {
        match path_key(path) == path_key(&self.path) {
            true => self.show_subfolders,
            false => lists(&self.shown, path),
        }
    }

    /// Whether `path` is a folder of its tree, whatever the flags: a child of it, or of a folder in its tree that
    /// is in `shown` and not excluded.
    pub fn in_tree(&self, path: &Path) -> bool {
        let Some(parent) = path.parent() else { return false };
        path_key(parent) == path_key(&self.path) || (lists(&self.shown, parent) && !self.excludes(parent) && self.in_tree(parent))
    }

    /// Whether `path` has a row under it now: in its tree, not excluded, while it shows its sub folders.
    pub fn reaches(&self, path: &Path) -> bool {
        self.show_subfolders && self.in_tree(path) && !self.excludes(path)
    }

    /// The folders of its tree whose sub folders show now, itself first.
    pub fn showing_folders(&self) -> impl Iterator<Item = &Path> {
        let own = self.show_subfolders.then_some(self.path.as_path());
        own.into_iter().chain(self.shown.iter().map(PathBuf::as_path).filter(|p| self.reaches(p)))
    }

    /// Its own shown children, excluded ones too; none while it does not show them.
    pub fn read_children<'a>(&self, shown: &'a Shown) -> &'a [PathBuf] {
        self.read_children_of(&self.path, shown)
    }

    /// `folder`'s shown children, excluded ones too; none unless `folder` is this one or in its tree, showing now.
    pub fn read_children_of<'a>(&self, folder: &Path, shown: &'a Shown) -> &'a [PathBuf] {
        let own = path_key(folder) == path_key(&self.path);
        match self.shows(folder) && (own || self.reaches(folder)) {
            true => shown.get(&path_key(folder)).map_or(&[], Vec::as_slice),
            false => &[],
        }
    }

    /// Its own shown children but the excluded.
    pub fn children<'a>(&'a self, shown: &'a Shown) -> impl Iterator<Item = &'a Path> {
        self.read_children(shown).iter().map(PathBuf::as_path).filter(|c| !self.excludes(c))
    }

    /// Every folder with a row in its tree now, at any depth, each before its own children: the ones that hold sessions.
    pub fn tree<'a>(&'a self, shown: &'a Shown) -> Vec<&'a Path> {
        let mut out = Vec::new();
        self.walk(&self.path, shown, &mut out);
        out
    }

    fn walk<'a>(&'a self, at: &Path, shown: &'a Shown, out: &mut Vec<&'a Path>) {
        for child in self.read_children_of(at, shown).iter().filter(|c| !self.excludes(c)) {
            out.push(child);
            if self.shows(child) {
                self.walk(child, shown, out);
            }
        }
    }
}

impl Entries {
    /// Every folder placement weighs: the listed ones, then each one's tree ([`FolderEntry::tree`]).
    pub fn placed<'a>(&'a self, shown: &'a Shown) -> impl Iterator<Item = &'a Path> {
        self.folders().map(|f| f.path.as_path()).chain(self.folders().flat_map(move |f| f.tree(shown)))
    }

    /// The folders at any depth whose sub folders show now, each once.
    pub fn showing(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for p in self.folders().flat_map(FolderEntry::showing_folders) {
            if !lists(&out, p) {
                out.push(p.to_path_buf());
            }
        }
        out
    }
}
