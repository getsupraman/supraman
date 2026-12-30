//! A folder's trust through the fake host's handshake and read-back; never a real claude (C784).

use std::path::{Path, PathBuf};

use supraman_claude::fake_host::{self, Trusting};
use supraman_claude::{Claude, ClaudeError, LaunchSpec, trust_root};
use supraman_core::paths::{normalize, on_disk};

struct Asking {
    dir: tempfile::TempDir,
    claude: Claude,
    host: PathBuf,
}

/// A host that asks for trust, beside `Repo` (a main checkout with `Sub`), its linked worktree `Wt` and the plain `Notes`.
fn asking(how: Trusting) -> Asking {
    let examples = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples");
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(examples.join(format!("fake_claude{}", std::env::consts::EXE_SUFFIX)), &exe).unwrap();
    let host = dir.path().join(fake_host::HOST_DIR);
    std::fs::create_dir(&host).unwrap();
    fake_host::ask_trust(&host, how).unwrap();
    for made in ["Repo/.git/worktrees/wt", "Repo/Sub", "Wt/Lib", "Notes"] {
        std::fs::create_dir_all(dir.path().join(made)).unwrap();
    }
    std::fs::write(dir.path().join("Wt/.git"), format!("gitdir: {}\n", normalize(&dir.path().join("Repo/.git/worktrees/wt")))).unwrap();
    Asking { claude: Claude::new(exe), host, dir }
}

impl Asking {
    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn real(&self, name: &str) -> PathBuf {
        on_disk(&self.at(name)).unwrap()
    }
}

/// `path` as a user may have typed it.
fn typed(path: &Path) -> PathBuf {
    if cfg!(windows) { PathBuf::from(path.to_string_lossy().to_lowercase()) } else { path.to_path_buf() }
}

#[test]
fn the_root_is_the_git_root_as_the_disk_spells_it_and_a_worktrees_is_its_main_checkout() {
    let a = asking(Trusting::Recorded);
    for (folder, root) in [("Repo", "Repo"), ("Repo/Sub", "Repo"), ("Wt/Lib", "Repo"), ("Notes", "Notes")] {
        assert_eq!(trust_root(&typed(&a.at(folder))).unwrap(), a.real(root), "{folder}");
    }
    assert!(matches!(trust_root(&a.at("gone")), Err(ClaudeError::NoFolder { .. })));
}

#[test]
fn a_folder_is_trusted_by_the_measured_handshake_and_then_launches() {
    let a = asking(Trusting::Recorded);
    let launch = || a.claude.launch_unchecked(&LaunchSpec::new("ft-a", a.real("Repo/Sub"), "go"));
    assert!(matches!(launch(), Err(ClaudeError::TrustNeeded { .. })), "refused before");
    let before = a.claude.trust_state(&typed(&a.at("Wt"))).unwrap();
    assert_eq!((before.root.clone(), before.trusted), (a.real("Repo"), false));
    assert!(fake_host::handshakes(&a.host).is_empty(), "reading the state asks for nothing");

    a.claude.trust(&before.root).unwrap();
    let call = fake_host::calls(&a.host).into_iter().find(|c| c.args[0] == "-p").unwrap();
    assert_eq!(
        call.args.join(" "),
        "-p --input-format stream-json --output-format stream-json --verbose --setting-sources user --strict-mcp-config --no-session-persistence"
    );
    assert_eq!(call.cwd, a.real("Repo"));
    let want = serde_json::json!({ "type": "control_request", "request_id": "r1", "request": { "subtype": "initialize",
        "workspaceTrust": { "accepted": true, "directory": a.real("Repo").to_string_lossy() } } });
    assert_eq!(fake_host::handshakes(&a.host), [want]);

    assert!(a.claude.trust_state(&a.at("Wt/Lib")).unwrap().trusted);
    let launched = launch();
    fake_host::records(&a.host).iter().for_each(|r| fake_host::retire(&a.host, &r.id));
    assert!(launched.unwrap().starts_with("backgrounded"), "the same launch is taken after");
    a.claude.trust(&a.real("Repo")).unwrap();
    assert_eq!(fake_host::handshakes(&a.host).len(), 1, "a trusted folder is not attested again");
}

#[test]
fn an_answer_or_a_read_back_that_says_no_is_a_failure() {
    for (how, why) in [(Trusting::Refused, "handshake"), (Trusting::Lost, "still reads as not trusted")] {
        let a = asking(how);
        match a.claude.trust(&a.real("Notes")) {
            Err(e @ ClaudeError::TrustNotRecorded { .. }) => assert!(e.to_string().contains(why), "{e}"),
            other => panic!("{how:?}: {other:?}"),
        }
    }
}

#[test]
fn only_the_confirmed_folder_is_trusted() {
    let a = asking(Trusting::Recorded);
    assert!(matches!(a.claude.trust(&a.real("Repo/Sub")), Err(ClaudeError::OtherTrustRoot { .. })), "Sub's trust would be all of Repo's");
    assert!(fake_host::handshakes(&a.host).is_empty());
}
