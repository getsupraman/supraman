use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::Result;
use crate::paths::{key_within, path_key};

use super::{Entries, FolderEntry, Shown, read_subfolders};

/// The parents read so far: from `shown` for a showing folder, else from the disk; `None` for one that cannot be read.
struct Reads<'a> {
    shown: Option<&'a Shown>,
    read: HashMap<String, Option<HashSet<String>>>,
}

impl<'a> Reads<'a> {
    fn new(shown: Option<&'a Shown>) -> Self {
        Self { shown, read: HashMap::new() }
    }

    /// Whether `parent` holds `child`; `None` when `parent` cannot be read.
    fn holds(&mut self, parent: &Path, child: &Path) -> Option<bool> {
        let key = path_key(parent);
        let shown = self.shown.and_then(|s| s.get(&key).cloned());
        let children = self.read.entry(key).or_insert_with(|| shown.or_else(|| read_subfolders(parent)).map(|c| c.iter().map(|c| path_key(c)).collect()));
        children.as_ref().map(|c| c.contains(&path_key(child)))
    }

    /// `f`'s excluded and nested shown paths whose parent was read without them, or whose parent inside `f`'s tree
    /// cannot be read and is gone the same way.
    fn gone_in(&mut self, f: &FolderEntry) -> Vec<PathBuf> {
        let root = path_key(&f.path);
        let below = |p: &Path| path_key(p) != root && key_within(&path_key(p), &root);
        f.excluded.iter().chain(&f.shown).filter(|p| below(p) && self.lost(p, &below)).cloned().collect()
    }

    fn lost(&mut self, path: &Path, below: &impl Fn(&Path) -> bool) -> bool {
        let Some(parent) = path.parent() else { return false };
        match self.holds(parent, path) {
            Some(holds) => !holds,
            None => below(parent) && self.lost(parent, below),
        }
    }
}

/// The excluded and nested shown paths at any depth whose parent was read without them, or whose parent in the tree
/// cannot be read and is gone the same way: from `shown` for a showing parent, else read now. Blocking.
pub fn gone_excluded(entries: &Entries, shown: &Shown) -> Vec<PathBuf> {
    let mut reads = Reads::new(Some(shown));
    let mut out: Vec<PathBuf> = Vec::new();
    for p in entries.folders().flat_map(|f| reads.gone_in(f)) {
        if !out.iter().any(|o| path_key(o) == path_key(&p)) {
            out.push(p);
        }
    }
    out
}

/// `gone` dropped from every folder's `excluded` and `shown` where the disk, read again under the lock, still says
/// it is gone; nothing is written when none is dropped. The count dropped.
pub fn prune_excluded(home: &Path, gone: &[PathBuf]) -> Result<usize> {
    if gone.is_empty() {
        return Ok(0);
    }
    let gone: HashSet<String> = gone.iter().map(|p| path_key(p)).collect();
    let (_, dropped) = super::edit_when(home, |entries| {
        let mut reads = Reads::new(None);
        let mut dropped = 0;
        for f in entries.list.iter_mut().flat_map(super::Entry::folders_mut) {
            let now: HashSet<String> = reads.gone_in(f).iter().map(|p| path_key(p)).filter(|k| gone.contains(k)).collect();
            let before = f.excluded.len() + f.shown.len();
            f.excluded.retain(|p| !now.contains(&path_key(p)));
            f.shown.retain(|p| !now.contains(&path_key(p)));
            dropped += before - f.excluded.len() - f.shown.len();
        }
        Ok((dropped, dropped > 0))
    })?;
    Ok(dropped)
}
