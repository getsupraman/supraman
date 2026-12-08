use std::collections::HashSet;

use super::{open_tabs, unlisted};
use crate::fleet::{EntryNode, FolderNode, Tree};

/// A group row's key in the sidebar's rows and its `collapsed` set.
pub(in crate::view) fn group(name: &str) -> String {
    format!("group:{name}")
}

/// A folder row's key (by [`crate::fleet::FolderNode::key`]) in the sidebar's rows and its `collapsed` set.
pub(in crate::view) fn folder(key: &str) -> String {
    format!("repo:{key}")
}

/// Whether a folded row above `f` hides its row: its parent's or any further up.
pub(super) fn hidden(entry: &EntryNode, f: &FolderNode, collapsed: &HashSet<String>) -> bool {
    entry.ancestors(f).any(|a| collapsed.contains(&folder(&a.key)))
}

/// What Collapse all folds: every group, every folder row, Other sessions, Open Tabs.
pub(super) fn all(tree: &Tree) -> HashSet<String> {
    let groups = tree.entries.iter().filter(|e| e.group).map(|e| group(&e.name));
    let folders = tree.folders().map(|(_, f)| folder(&f.key));
    groups.chain(folders).chain([unlisted::KEY.to_string(), open_tabs::KEY.to_string()]).collect()
}

/// What Expand all leaves folded: Other sessions, which can be long.
pub(super) fn expanded() -> HashSet<String> {
    unlisted::first_collapsed()
}

#[cfg(feature = "selftest")]
impl crate::view::FleetView {
    /// How many session rows of the entry `name` the sidebar holds, in view or not.
    pub fn session_rows(&self, name: &str) -> usize {
        let (tree, rows, _) = &*self.sidebar.left_rows;
        rows.iter().filter(|r| matches!(r, super::LeftRow::Session(e, ..) if tree.entries.get(*e).is_some_and(|e| e.name == name))).count()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::fleet::{EntryNode, FolderNode};
    use supraman_core::FolderKind;

    fn node(key: &str, parent: Option<&str>) -> FolderNode {
        FolderNode { parent: parent.map(Into::into), ..FolderNode::bare(key.into(), key.into(), PathBuf::from(key), FolderKind::Plain, None) }
    }

    #[test]
    fn collapse_all_folds_groups_folders_shown_children_and_other_sessions() {
        let tree = Tree {
            entries: vec![
                EntryNode { name: "g".into(), group: true, folders: vec![node("g/a", None), node("g/a/c", Some("g/a"))] },
                EntryNode { name: "top".into(), group: false, folders: vec![node("top", None)] },
            ],
            ..Tree::default()
        };
        let all = all(&tree);
        for key in [group("g"), folder("g/a"), folder("g/a/c"), folder("top"), unlisted::KEY.to_string()] {
            assert!(all.contains(&key), "{key} folded");
        }
        assert!(!all.contains(&group("top")), "a top-level folder is no group");
    }

    #[test]
    fn folding_a_grandparent_hides_its_grandchildren() {
        let entry = EntryNode { name: "m".into(), group: false, folders: vec![node("m", None), node("m/n", Some("m")), node("m/n/x", Some("m/n")), node("m/o", Some("m"))] };
        let shown = |collapsed: &[&str]| -> Vec<&str> {
            let collapsed: HashSet<String> = collapsed.iter().map(|k| folder(k)).collect();
            entry.folders.iter().filter(|f| !hidden(&entry, f, &collapsed)).map(|f| f.key.as_str()).collect()
        };
        assert_eq!(shown(&[]), ["m", "m/n", "m/n/x", "m/o"]);
        assert_eq!(shown(&["m"]), ["m"], "the listed row folds its whole tree");
        assert_eq!(shown(&["m/n"]), ["m", "m/n", "m/o"]);
        assert_eq!(entry.depth(&entry.folders[2]), 2);
        assert_eq!(entry.listed_of(&entry.folders[2]).key, "m");
    }

    #[test]
    fn collapse_all_folds_open_tabs_and_expand_all_opens_it() {
        assert!(all(&Tree::default()).contains(open_tabs::KEY));
        assert!(!expanded().contains(open_tabs::KEY));
    }

    #[test]
    fn expand_all_keeps_other_sessions_folded() {
        assert_eq!(expanded(), HashSet::from([unlisted::KEY.to_string()]));
        assert_eq!(unlisted::KEY, folder(crate::fleet::UNLISTED));
    }
}
