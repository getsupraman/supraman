//! A stand-in for claude's background host, for tests and selftests: `--bg`, `agents --json --all`, `attach`, `stop`,
//! `rm` and a folder's trust over the files of its own folder, each session's worker a process outside the call that started it.
//! The worker stands in for the daemon's pty host; a session whose worker is gone and that was not stopped is asleep.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The folder beside the program that makes it a host ([`host_of`]).
pub const HOST_DIR: &str = "fake-host";
/// A worker's argument; never one of claude's.
const WORKER: &str = "__fake-host-worker";
/// A script the worker runs once with the session's `--settings` env ([`Record::settings`]), `FAKE_SESSION_ID` its session.
pub const ON_START: &str = "on-start.cmd";
pub const ATTACHED: &str = "fake claude attached";
pub const KICKED: &str = "EKICKED: Session opened in another window";

/// A file that makes the host refuse a folder it does not trust, as claude does; without it every folder is trusted.
pub const ASKS_TRUST: &str = "asks-trust";
/// A file that has the trust handshake go wrong: [`Trusting::Refused`]'s or [`Trusting::Lost`]'s word.
const TRUSTING: &str = "trusting";

/// How the trust handshake ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trusting {
    Recorded,
    /// Answers that nothing was recorded.
    Refused,
    /// Answers that it was, though it was not.
    Lost,
}

/// Has the host ask for trust, its handshakes ending as `how`.
pub fn ask_trust(host: &Path, how: Trusting) -> std::io::Result<()> {
    std::fs::write(host.join(ASKS_TRUST), "")?;
    let word = match how {
        Trusting::Recorded => "recorded",
        Trusting::Refused => "refused",
        Trusting::Lost => "lost",
    };
    std::fs::write(host.join(TRUSTING), word)
}

/// Has the host trust every folder again, none recorded.
pub fn stop_asking_trust(host: &Path) {
    for file in [ASKS_TRUST, TRUSTING, "trusted", "handshakes.jsonl"] {
        let _ = std::fs::remove_file(host.join(file));
    }
}

/// The lines the trust handshakes sent.
pub fn handshakes(host: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(host.join("handshakes.jsonl")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// What the host keeps of one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub session_id: String,
    pub name: String,
    pub cwd: PathBuf,
    pub started_at: i64,
    /// The `--settings` value it was launched with.
    pub settings: Option<String>,
    pub stopped: bool,
}

/// One call the host saw: its arguments and where it ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

/// `<program's folder>/fake-host` when it exists: that program is a host.
pub fn host_of(program: &Path) -> Option<PathBuf> {
    let dir = program.parent()?.join(HOST_DIR);
    dir.is_dir().then_some(dir)
}

pub fn calls(host: &Path) -> Vec<Call> {
    std::fs::read_to_string(host.join("calls.jsonl")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

pub fn records(host: &Path) -> Vec<Record> {
    let Ok(dir) = std::fs::read_dir(host.join("sessions")) else { return Vec::new() };
    let mut all: Vec<Record> = dir.flatten().filter_map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()).collect();
    all.sort_by_key(|r| r.started_at);
    all
}

/// The pid of `id`'s worker while it runs.
pub fn worker(host: &Path, id: &str) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(host.join("workers").join(id)).ok()?.trim().parse().ok()?;
    supraman_core::process::alive(pid).then_some(pid)
}

/// Puts `id` to sleep as claude's idle retirement would: its worker ends, its record stays.
pub fn retire(host: &Path, id: &str) {
    if let Some(pid) = worker(host, id)
        && let Some(start) = supraman_core::platform::process::started(pid)
    {
        supraman_core::platform::process::terminate_started(pid, start);
    }
}

/// The host's `main`: what `args` asks of the host in `host`.
pub fn run(host: &Path, args: &[String]) -> ExitCode {
    if args.first().map(String::as_str) == Some(WORKER) {
        return work(host, &args[1]);
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    append(&host.join("calls.jsonl"), &serde_json::to_string(&Call { args: args.to_vec(), cwd: cwd.clone() }).unwrap_or_default());
    match args.first().map(String::as_str) {
        Some("agents") => {
            print!("{}", listing(host));
            ExitCode::SUCCESS
        }
        Some("attach") => attach(host, args.get(1).map_or("", String::as_str)),
        Some("stop") => end(host, args.get(1).map_or("", String::as_str), false),
        Some("rm") => end(host, args.get(1).map_or("", String::as_str), true),
        Some("--bg") if !trusts(host, &cwd) => {
            eprintln!("Workspace not trusted. Run `claude` in {} once and accept the trust prompt, then retry.", cwd.display());
            ExitCode::FAILURE
        }
        Some("--bg") => background(host, args, &cwd),
        Some("workspace-trust") => {
            println!("{}", serde_json::json!({ "trusted": trusts(host, &cwd), "directory": cwd, "root": trust_key(&cwd) }));
            ExitCode::SUCCESS
        }
        Some("-p") => handshake(host, &cwd),
        _ => {
            eprintln!("the fake host takes --bg, agents, attach, stop, rm, workspace-trust and the -p trust handshake: {args:?}");
            ExitCode::from(2)
        }
    }
}

/// claude's key of a folder's trust, in the spelling it was started in.
fn trust_key(cwd: &Path) -> String {
    supraman_core::paths::normalize(&supraman_core::paths::main_checkout(cwd).unwrap_or_else(|| cwd.to_path_buf()))
}

fn trusts(host: &Path, cwd: &Path) -> bool {
    let key = trust_key(cwd);
    !host.join(ASKS_TRUST).exists() || std::fs::read_to_string(host.join("trusted")).unwrap_or_default().lines().any(|l| l == key)
}

/// The SDK's `initialize` carrying `workspaceTrust`: one line in, one answer out while stdin is still open, then its end.
fn handshake(host: &Path, cwd: &Path) -> ExitCode {
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    append(&host.join("handshakes.jsonl"), line.trim());
    let (tx, closed) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        let _ = tx.send(());
    });
    if closed.recv_timeout(Duration::from_millis(100)).is_ok() {
        eprintln!("stdin closed before the answer");
        return ExitCode::FAILURE;
    }
    let asked: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
    let trust = &asked["request"]["workspaceTrust"];
    let here = trust["directory"].as_str().is_some_and(|d| trust_key(Path::new(d)) == trust_key(cwd));
    let how = std::fs::read_to_string(host.join(TRUSTING)).unwrap_or_default();
    let accepted = trust["accepted"] == true && here && how != "refused";
    if accepted && how != "lost" {
        append(&host.join("trusted"), &trust_key(cwd));
    }
    println!("{}", serde_json::json!({ "type": "control_response", "response": { "subtype": "success", "request_id": asked["request_id"], "response": { "workspace_trust_recorded": accepted } } }));
    let _ = closed.recv();
    ExitCode::SUCCESS
}

fn append(file: &Path, line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        // one write: processes append at once
        let _ = f.write_all(format!("{line}\n").as_bytes());
    }
}

fn save(host: &Path, r: &Record) {
    let dir = host.join("sessions");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(&r.id), serde_json::to_string(r).unwrap_or_default());
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a String> {
    args.iter().take_while(|a| *a != "--").skip_while(|a| *a != name).nth(1)
}

/// A bare `--bg --resume <sid>` wakes the session; with flags or a new sid it starts one under that sid (an adoption).
fn background(host: &Path, args: &[String], cwd: &Path) -> ExitCode {
    let resume = flag(args, "--resume");
    let known = resume.and_then(|sid| records(host).into_iter().find(|r| &r.session_id == sid));
    if let Some(mut r) = known.filter(|_| args.len() == 3) {
        r.stopped = false;
        save(host, &r);
        spawn_worker(host, &r.id);
        println!("woke session {} with its saved options", r.id);
        return ExitCode::SUCCESS;
    }
    let session_id = resume.cloned().unwrap_or_else(crate::new_session_id);
    let id = session_id.chars().filter(|c| *c != '-').take(8).collect::<String>();
    let name = flag(args, "--name").cloned().unwrap_or_default();
    let r = Record { id: id.clone(), session_id, name: name.clone(), cwd: cwd.to_path_buf(), started_at: crate::now_ms(), settings: flag(args, "--settings").cloned(), stopped: false };
    save(host, &r);
    spawn_worker(host, &id);
    println!("backgrounded · {id} · {name}");
    ExitCode::SUCCESS
}

fn spawn_worker(host: &Path, id: &str) {
    let Ok(me) = std::env::current_exe() else { return };
    let mut cmd = supraman_core::process::command(me);
    cmd.args([WORKER, id]);
    if let Ok(pid) = supraman_core::process::spawn_detached(&mut cmd) {
        let _ = std::fs::create_dir_all(host.join("workers"));
        let _ = std::fs::write(host.join("workers").join(id), pid.to_string());
    }
}

/// Runs [`ON_START`] once with the session's env, then lives until its session is stopped or removed.
fn work(host: &Path, id: &str) -> ExitCode {
    let path = host.join("sessions").join(id);
    let Some(r) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Record>(&t).ok()) else { return ExitCode::FAILURE };
    let script = host.join(ON_START);
    if script.is_file() {
        let mut cmd = supraman_core::process::command("cmd");
        cmd.arg("/C").arg(&script).current_dir(&r.cwd).env("FAKE_SESSION_ID", &r.session_id);
        let env = r.settings.as_deref().and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
        for (k, v) in env.as_ref().and_then(|v| v["env"].as_object()).into_iter().flatten() {
            cmd.env(k, v.as_str().unwrap_or_default());
        }
        let _ = supraman_core::process::run(&mut cmd, Duration::from_secs(60), supraman_core::process::Kill::Tree);
    }
    loop {
        let r = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Record>(&t).ok());
        if r.is_none_or(|r| r.stopped) {
            return ExitCode::SUCCESS;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// claude's `agents --json --all` shape: a running session `working`, one asleep or stopped `done` with no pid.
fn listing(host: &Path) -> String {
    let rows: Vec<serde_json::Value> = records(host)
        .into_iter()
        .map(|r| {
            let pid = worker(host, &r.id).filter(|_| !r.stopped);
            let mut row = serde_json::json!({ "id": r.id, "sessionId": r.session_id, "name": r.name, "cwd": r.cwd, "kind": "background", "startedAt": r.started_at });
            match pid {
                Some(pid) => {
                    row["state"] = "working".into();
                    row["status"] = "busy".into();
                    row["pid"] = pid.into();
                }
                None => row["state"] = "done".into(),
            }
            row
        })
        .collect();
    serde_json::Value::Array(rows).to_string()
}

fn end(host: &Path, id: &str, remove: bool) -> ExitCode {
    let Some(mut r) = records(host).into_iter().find(|r| r.id == id) else {
        eprintln!("no session {id}");
        return ExitCode::FAILURE;
    };
    if remove {
        let _ = std::fs::remove_file(host.join("sessions").join(id));
        println!("removed {id}");
    } else {
        r.stopped = true;
        save(host, &r);
        println!("stopped {id}");
    }
    ExitCode::SUCCESS
}

/// One viewer at a time: a later attach kicks this one. Ctrl+Z detaches; a sleeping session wakes first.
fn attach(host: &Path, id: &str) -> ExitCode {
    let Some(mut r) = records(host).into_iter().find(|r| r.id == id) else {
        eprintln!("no session {id}");
        return ExitCode::FAILURE;
    };
    if worker(host, id).is_none() || r.stopped {
        r.stopped = false;
        save(host, &r);
        spawn_worker(host, id);
    }
    let viewers = host.join("viewers");
    let _ = std::fs::create_dir_all(&viewers);
    let me = std::process::id().to_string();
    let _ = std::fs::write(viewers.join(id), &me);
    #[cfg(windows)]
    supraman_core::testing::raw_console_input();
    print!("{ATTACHED} {id} · {}\r\n", r.name);
    let _ = std::io::stdout().flush();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut byte = [0u8; 1];
        while let Ok(1) = std::io::stdin().read(&mut byte) {
            if byte[0] == 0x1a {
                break;
            }
        }
        let _ = tx.send(());
    });
    loop {
        if rx.recv_timeout(Duration::from_millis(100)).is_ok() {
            print!("detached\r\n");
            return ExitCode::SUCCESS;
        }
        if std::fs::read_to_string(viewers.join(id)).ok().as_deref() != Some(me.as_str()) {
            print!("{KICKED}\r\n");
            return ExitCode::from(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_that_come_at_once_are_each_kept() {
        let dir = tempfile::tempdir().unwrap();
        let line = serde_json::to_string(&Call { args: vec!["attach".into(), "abcd1234".into()], cwd: dir.path().into() }).unwrap();
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| (0..200).for_each(|_| append(&dir.path().join("calls.jsonl"), &line)));
            }
        });
        assert_eq!(calls(dir.path()).len(), 1600);
    }
}
