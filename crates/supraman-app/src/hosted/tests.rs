use super::*;

fn started(id: &str, hand: Option<&str>) -> Started {
    Started { id: id.into(), name: format!("hand-{id}"), hand: hand.map(str::to_string), stopped: false }
}

#[test]
fn the_record_keeps_each_started_session_its_hand_and_whether_supraman_stopped_it_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (mut hosted, notice) = Hosted::load(Some(dir.path()));
    assert!(notice.is_none());
    hosted.add("s1", started("aaaa0001", Some("hand-a-1"))).unwrap().write().unwrap();
    hosted.add("s2", started("aaaa0002", None)).unwrap().write().unwrap();
    assert!(hosted.add("s2", started("aaaa0002", None)).is_none(), "nothing changed");
    hosted.set_stopped("s2", true).unwrap().write().unwrap();
    assert!(hosted.set_stopped("nobody", true).is_none());

    let (again, _) = Hosted::load(Some(dir.path()));
    assert!(again.started("s1") && !again.stopped("s1"));
    assert!(again.stopped("s2"));
    assert!(!again.started("s3"));
    assert_eq!(again.hands(), ["hand-a-1"]);
    assert_eq!(again.get("s1").unwrap().id, "aaaa0001");
}

#[test]
fn a_session_recorded_before_the_file_was_read_joins_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut on_disk, _) = Hosted::load(Some(dir.path()));
    on_disk.add("s1", started("aaaa0001", None)).unwrap().write().unwrap();
    let mut early = Hosted::default();
    let _ = early.add("s2", started("aaaa0002", None));
    let (mut loaded, _) = Hosted::load(Some(dir.path()));
    loaded.absorb(&early).unwrap().write().unwrap();
    let (again, _) = Hosted::load(Some(dir.path()));
    assert!(again.started("s1") && again.started("s2"));
}

#[test]
fn a_tab_shows_its_hosted_session_by_a_bare_attach() {
    let claude = Claude { program: "C:/fake/claude.exe".into() };
    let util::shell::Shell::WithArguments { program, args, .. } = attach_shell(&claude, "abcd1234") else { panic!() };
    assert_eq!(program, "C:/fake/claude.exe");
    assert_eq!(args, ["attach", "abcd1234"], "no other flag");
}
