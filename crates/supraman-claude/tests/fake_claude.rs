//! `Claude` against `examples/fake_claude.rs`: the plumbing (program, cwd, env, argv, exit code,
//! stderr) end to end. Env vars are per test so the tests can run in parallel.

use std::path::{Path, PathBuf};

use supraman_claude::{Claude, ClaudeError, LaunchSpec};

fn fake() -> Claude {
    let deps = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let exe = deps.parent().unwrap().join("examples").join(format!("fake_claude{}", std::env::consts::EXE_SUFFIX));
    assert!(exe.exists(), "{} (built by `cargo test`)", exe.display());
    Claude::new(exe)
}

/// The fake reads its mode from env, which `LaunchSpec::env` sets on the launch process only.
fn spec(dir: &Path, mode: &str) -> LaunchSpec {
    let mut spec = LaunchSpec::new("aw-test-a", dir, "hello there");
    spec.env = vec![
        ("FAKE_CLAUDE_LOG".into(), dir.join("log.txt").display().to_string()),
        ("FAKE_CLAUDE_MODE".into(), mode.into()),
        ("FAKE_SEEN".into(), "fake-value".into()),
    ];
    spec.mcp_config = Some(PathBuf::from("ws.json"));
    spec
}

fn log(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("log.txt")).unwrap().lines().map(str::to_string).collect()
}

/// `launch` lists rows first; the fake's list is empty, so the name is free (NameTaken is the unit test `name_taken`).
#[test]
fn launch_runs_in_cwd_with_env_and_argv() {
    let dir = tempfile::tempdir().unwrap();
    let out = fake().launch(&spec(dir.path(), "")).unwrap();
    assert_eq!(out, "backgrounded · abcd1234 · aw-test-a");
    let log = log(dir.path());
    let cwd = PathBuf::from(log[0].strip_prefix("cwd=").unwrap());
    assert_eq!(cwd.canonicalize().unwrap(), dir.path().canonicalize().unwrap());
    let args: Vec<&str> = log.iter().filter_map(|l| l.strip_prefix("arg=")).collect();
    assert_eq!(
        args,
        ["--bg", "--name", "aw-test-a", "--permission-mode", "auto", "--mcp-config", "ws.json", "--", "hello there"]
    );
    assert!(log.contains(&"FAKE_SEEN=fake-value".to_string()), "{log:?}");
}

/// A launch (a [+] tab's, a schedule's) and a resume, given a folder in another case.
#[cfg(windows)]
#[test]
fn claude_starts_in_the_folder_as_the_disk_spells_it() {
    let (dir, claude, host) = host();
    let folder = dir.path().join("Repo");
    std::fs::create_dir(&folder).unwrap();
    let folder = supraman_core::paths::on_disk(&folder).unwrap();
    let typed = PathBuf::from(folder.to_string_lossy().to_lowercase());
    claude.launch(&LaunchSpec::new("aw-case", &typed, "go")).unwrap();
    claude.resume("abcd1234-uuid", &typed, None).unwrap();
    ended(&host);
    let seen: Vec<String> = supraman_claude::fake_host::calls(&host).iter().filter(|c| c.args[0] == "--bg").map(|c| c.cwd.display().to_string()).collect();
    assert_eq!(seen, [folder.display().to_string(), folder.display().to_string()]);
}

#[test]
fn a_failed_launch_keeps_the_exit_code_and_stderr_and_a_missing_exe_is_not_installed() {
    let dir = tempfile::tempdir().unwrap();
    match fake().launch_unchecked(&spec(dir.path(), "fail")) {
        Err(ClaudeError::CliFailed { code, stderr }) => assert_eq!((code, stderr.as_str()), (Some(7), "boom")),
        other => panic!("{other:?}"),
    }
    let missing = Claude::new(dir.path().join("no-such-claude.exe"));
    assert!(matches!(missing.launch_unchecked(&spec(dir.path(), "")), Err(ClaudeError::NotInstalled)));
}

#[test]
fn stop_rm_resume() {
    let dir = tempfile::tempdir().unwrap();
    let claude = fake();
    assert_eq!(claude.stop("abcd1234").unwrap().trim(), "stopped abcd1234");
    assert_eq!(claude.rm("abcd1234").unwrap().trim(), "removed abcd1234");
    let out = claude.resume("abcd1234-uuid", dir.path(), Some("go on")).unwrap();
    assert!(out.starts_with("backgrounded · abcd1234"), "{out}");
}

/// The fake as claude's background host: a copy of it beside a `fake-host` folder.
fn host() -> (tempfile::TempDir, Claude, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(&fake().program, &exe).unwrap();
    let host = dir.path().join(supraman_claude::fake_host::HOST_DIR);
    std::fs::create_dir(&host).unwrap();
    (dir, Claude::new(exe), host)
}

fn ended(host: &Path) {
    for r in supraman_claude::fake_host::records(host) {
        supraman_claude::fake_host::retire(host, &r.id);
    }
}

#[cfg(windows)]
const IN_JOB: &str = "SUPRAMAN_TEST_LAUNCH_IN_JOB";

/// Run by [`a_launch_leaves_the_host_running_when_the_job_it_ran_in_closes`] inside its job.
#[cfg(windows)]
#[test]
#[ignore = "the launch inside a job, started by the test that owns the job"]
fn launch_from_inside_a_job() {
    let Some(dir) = std::env::var_os(IN_JOB) else { return };
    let dir = PathBuf::from(dir);
    let claude = Claude::new(dir.join(format!("claude{}", std::env::consts::EXE_SUFFIX)));
    let out = claude.launch(&LaunchSpec::new("kr-job", &dir, "go")).unwrap();
    assert!(out.starts_with("backgrounded · "), "{out}");
}

/// Supraman may run inside a job that kills its tree as it closes (a terminal's): the host a launch starts lies outside it.
#[cfg(windows)]
#[test]
fn a_launch_leaves_the_host_running_when_the_job_it_ran_in_closes() {
    use std::time::Duration;
    use supraman_core::testing::{in_closing_job, polled, wait_until};
    let (dir, _, host) = host();
    let mut cmd = supraman_core::process::command(std::env::current_exe().unwrap());
    cmd.args(["--exact", "launch_from_inside_a_job", "--ignored", "--test-threads=1"]).env(IN_JOB, dir.path());
    let (mut caller, job) = in_closing_job(&mut cmd).unwrap();
    assert!(caller.wait().unwrap().success(), "the launch inside the job failed");
    let records = supraman_claude::fake_host::records(&host);
    assert_eq!(records.len(), 1, "{records:?}");
    let id = records[0].id.clone();
    assert!(supraman_claude::fake_host::worker(&host, &id).is_some(), "the host runs the session");
    drop(job);
    let died = wait_until(Duration::from_secs(3), polled(Duration::from_millis(100)), || supraman_claude::fake_host::worker(&host, &id).is_none());
    ended(&host);
    assert!(!died, "the session's host was born inside the caller's job and died with it");
}

fn attach(claude: &Claude, id: &str) -> std::process::Child {
    use std::process::Stdio;
    supraman_core::process::command(&claude.program).args(supraman_claude::attach_argv(id)).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap()
}

fn first_line(child: &mut std::process::Child) -> String {
    use std::io::BufRead as _;
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    line.trim().to_string()
}

#[test]
fn the_host_runs_a_session_past_its_viewers_one_viewer_at_a_time_and_wakes_it_on_attach() {
    use std::io::{Read as _, Write as _};
    use supraman_claude::{Health, fake_host};
    let (_dir, claude, host) = host();
    let cwd = tempfile::tempdir().unwrap();
    let spec = LaunchSpec { permission_mode: String::new(), extra_args: vec!["--settings".into(), r#"{"env":{"A":"1"}}"#.into()], ..LaunchSpec::new("kr-host", cwd.path(), "") };
    claude.launch(&spec).unwrap();
    let rows = claude.find_by_name("kr-host", std::time::Duration::from_secs(10)).unwrap();
    let s = rows[0].clone();
    assert_eq!((s.kind.clone(), s.health(supraman_claude::now_ms())), (supraman_claude::Kind::Background, Health::Running));
    assert_eq!(fake_host::records(&host)[0].settings.as_deref(), Some(r#"{"env":{"A":"1"}}"#));

    let mut first = attach(&claude, &s.id);
    assert!(first_line(&mut first).starts_with(fake_host::ATTACHED), "the first viewer shows the session");
    let mut second = attach(&claude, &s.id);
    assert!(first_line(&mut second).starts_with(fake_host::ATTACHED));
    let mut rest = String::new();
    first.stdout.take().unwrap().read_to_string(&mut rest).unwrap();
    assert!(rest.contains(fake_host::KICKED) && !first.wait().unwrap().success(), "a second viewer kicks the first: {rest:?}");
    second.stdin.take().unwrap().write_all(&[0x1a]).unwrap();
    assert!(second.wait().unwrap().success(), "Ctrl+Z detaches");
    assert_eq!(claude.list_sessions().unwrap()[0].health(supraman_claude::now_ms()), Health::Running, "the session outlives its viewers");

    fake_host::retire(&host, &s.id);
    let asleep = claude.list_sessions().unwrap()[0].clone();
    assert_eq!((asleep.pid, asleep.state), (None, Some(supraman_claude::SessionState::Done)), "asleep reads as claude lists a retired session");
    let mut woken = attach(&claude, &s.id);
    assert!(first_line(&mut woken).starts_with(fake_host::ATTACHED));
    assert!(fake_host::worker(&host, &s.id).is_some(), "an attach wakes it");
    drop(woken.stdin.take());
    woken.wait().unwrap();
    claude.stop(&s.id).unwrap();
    let launches = fake_host::calls(&host).iter().filter(|c| c.args.first().map(String::as_str) == Some("--bg")).count();
    assert_eq!(launches, 1, "nothing but the one launch");
    ended(&host);
}
