//! The claude background host of every selftest (C700): `supraman.exe` hard-linked as `claude.exe` beside a
//! `fake-host` folder, which `main` hands to [`fake_host::run`] before anything else.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context as _;
use supraman_claude::{Claude, fake_host};

fn dir(home: &Path) -> PathBuf {
    home.join("fake-host-bin")
}

pub fn program(home: &Path) -> PathBuf {
    dir(home).join(supraman_core::platform::fs::exe_name("claude"))
}

pub fn host(home: &Path) -> PathBuf {
    dir(home).join(fake_host::HOST_DIR)
}

pub fn claude(home: &Path) -> Claude {
    Claude { program: program(home) }
}

/// This process is the fake host's `claude.exe`: what it did.
pub fn dispatch() -> Option<ExitCode> {
    let host = fake_host::host_of(&std::env::current_exe().ok()?)?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    Some(fake_host::run(&host, &args))
}

/// A fresh host, the last run's sessions ended first.
pub fn prepare(home: &Path) -> anyhow::Result<()> {
    end(home);
    let dir = dir(home);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).with_context(|| format!("the last fake host {}", dir.display()))?;
    }
    std::fs::create_dir_all(host(home))?;
    let exe = std::env::current_exe()?;
    std::fs::hard_link(&exe, program(home)).or_else(|_| std::fs::copy(&exe, program(home)).map(|_| ()))?;
    Ok(())
}

/// Every session the host still runs ends, so no worker outlives the selftest.
pub fn end(home: &Path) {
    let host = host(home);
    for r in fake_host::records(&host) {
        fake_host::retire(&host, &r.id);
    }
}

/// The `--bg` launches the host got that resume `session_id`: each one's argv and cwd.
pub fn launches_of(home: &Path, session_id: &str) -> Vec<fake_host::Call> {
    fake_host::calls(&host(home)).into_iter().filter(|c| c.args.first().is_some_and(|a| a == "--bg") && c.args.windows(2).any(|w| w[0] == "--resume" && w[1] == session_id)).collect()
}

/// The `attach` calls the host got for `id`.
pub fn attaches_of(home: &Path, id: &str) -> Vec<fake_host::Call> {
    fake_host::calls(&host(home)).into_iter().filter(|c| c.args.len() == 2 && c.args[0] == "attach" && c.args[1] == id).collect()
}

/// The first `--bg` launch resuming `session_id`, once the host has it: its argv joined and its cwd.
pub async fn launched(home: &Path, session_id: &str, within: std::time::Duration, cx: &mut gpui::AsyncWindowContext) -> anyhow::Result<(String, String)> {
    let call = crate::selftest::until_with(cx, within, &format!("the fake host's --bg launch resuming {session_id}"), |_| launches_of(home, session_id).into_iter().next()).await?;
    Ok((call.args.join(" "), call.cwd.display().to_string()))
}
