use std::path::{Path, PathBuf};

use crate::Result;
use crate::paths::{normalize, spelled};

use super::{Entries, Entry, FolderEntry};

/// `path` as the disk spells it, when that differs from it in case.
fn respelled(path: &Path) -> Option<PathBuf> {
    let disk = spelled(path);
    (normalize(&disk) != normalize(path)).then_some(disk)
}

fn paths(f: &FolderEntry) -> impl Iterator<Item = &PathBuf> {
    std::iter::once(&f.path).chain(&f.shown).chain(&f.excluded)
}

/// Every listed, shown and excluded path of the file that differs from the disk's spelling in case rewritten to it;
/// no lock taken when `entries`, the file as read, holds none. The count rewritten. Blocking.
pub fn spell_as_on_disk(home: &Path, entries: &Entries) -> Result<usize> {
    if !entries.folders().flat_map(paths).any(|p| respelled(p).is_some()) {
        return Ok(0);
    }
    let (_, count) = super::edit_when(home, |entries| {
        let mut count = 0;
        for f in entries.list.iter_mut().flat_map(Entry::folders_mut) {
            for p in std::iter::once(&mut f.path).chain(&mut f.shown).chain(&mut f.excluded) {
                if let Some(disk) = respelled(p) {
                    *p = disk;
                    count += 1;
                }
            }
        }
        Ok((count, count > 0))
    })?;
    Ok(count)
}
