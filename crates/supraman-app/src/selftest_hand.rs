//! A [+] session in a group's folder, run in the fake background host, whose session records its `--settings` env
//! and plays its hooks with the `sm` it finds on PATH; a real claude's skill listing is not read here.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use gpui::{AsyncWindowContext, Entity};

use crate::{
    selftest::{GROUP, main_repo_of_gate, sleep, until, wait_for_tab_terminal},
    selftest_closed::claude_dir,
    view::FleetView,
};

const WITHIN: Duration = Duration::from_secs(20);
const DONE: &str = "fake hand claude done";

fn seen_file(home: &Path) -> PathBuf {
    claude_dir(home).join("hand-seen.txt")
}

/// What the host's session runs as it starts, in its `--settings` env, while this step runs.
fn on_start(home: &Path) -> PathBuf {
    crate::selftest_host::host(home).join(supraman_claude::fake_host::ON_START)
}

fn write_on_start(home: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(claude_dir(home))?;
    let seen = seen_file(home);
    let seen = seen.display();
    let script = [
        format!("@set SUPRAMAN_> \"{seen}\""),
        format!("@set SUPRAMAN_HOME>> \"{seen}\""),
        format!("@where sm>> \"{seen}\""),
        format!("@sm --version>> \"{seen}\" 2>&1"),
        format!("@echo {{\"session_id\":\"%FAKE_SESSION_ID%\",\"source\":\"startup\"}}| sm hook SessionStart>> \"{seen}\""),
        format!("@echo {{\"session_id\":\"%FAKE_SESSION_ID%\",\"notification_type\":\"permission_prompt\"}}| sm hook Notification"),
        format!("@echo {DONE}>> \"{seen}\""),
    ];
    std::fs::write(on_start(home), script.join("\r\n") + "\r\n")?;
    Ok(())
}

pub(crate) async fn run(view: &Entity<FleetView>, home: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<String> {
    std::fs::remove_file(seen_file(home)).ok();
    write_on_start(home)?;
    let result = check(view, home, cx).await;
    std::fs::remove_file(on_start(home)).ok();
    let mine: Vec<u64> = view.read_with(cx, |v, _| v.tabs.iter().filter(|t| t.title == "hand selftest").map(|t| t.id).collect());
    view.update(cx, |v, cx| {
        mine.into_iter().for_each(|id| v.close_tab(id, cx));
        v.polls.injected.lock().unwrap_or_else(|e| e.into_inner()).clear();
        cx.notify();
    });
    result
}

async fn check(view: &Entity<FleetView>, home: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<String> {
    let folder = main_repo_of_gate()?;
    let repo = folder.file_name().context("the main repo has no folder name")?.to_string_lossy().into_owned();
    let plugin = view.read_with(cx, |v, _| v.plugin_dir.clone()).context("this build found no plugins/supraman")?;
    let id = cx.update(|window, cx| view.update(cx, |v, cx| v.new_claude(folder.clone(), "hand selftest".into(), window, cx)))?;
    wait_for_tab_terminal(view, id, WITHIN, cx).await?;
    let (sid, hosted) = until(view, cx, WITHIN, "the [+] tab attached to its session in the host", |v| {
        v.tab(id).and_then(|t| t.claude.clone().zip(t.hosted.clone()))
    })
    .await?;
    let sid = sid.as_str();
    crate::selftest::until_with(cx, WITHIN, &format!("the [+] tab running `claude attach {hosted}` in the host"), |_| {
        (!crate::selftest_host::attaches_of(home, &hosted).is_empty()).then_some(())
    })
    .await?;
    let seen = seen_file(home);
    let deadline = std::time::Instant::now() + WITHIN;
    let text = loop {
        let text = std::fs::read_to_string(&seen).unwrap_or_default();
        if text.contains(DONE) {
            break text;
        }
        if std::time::Instant::now() > deadline {
            bail!("the host's session did not finish its start within {} s; {} holds {text:?}", WITHIN.as_secs(), seen.display());
        }
        sleep(cx, Duration::from_millis(100)).await;
    };
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let session = crate::hand::plain_name(&folder);
    let home_line = format!("SUPRAMAN_HOME={}", home.display());
    let env = [
        "SUPRAMAN_ROLE=hand".to_string(),
        format!("SUPRAMAN_SESSION={session}"),
        format!("SUPRAMAN_REPO={repo}"),
        home_line,
    ];
    for want in &env {
        if !lines.iter().any(|l| l.eq_ignore_ascii_case(want)) {
            bail!("the [+] claude's env has no {want}: {text}");
        }
    }
    let sm = supraman_core::install::sm_exe()?;
    let found = lines.iter().find(|l| l.to_ascii_lowercase().ends_with("sm.exe")).copied().unwrap_or_default();
    if !found.eq_ignore_ascii_case(&sm.display().to_string()) {
        bail!("`where sm` found `{found}` first, not {}: {text}", sm.display());
    }
    let version = lines.iter().find(|l| l.starts_with("sm ")).copied().ok_or_else(|| anyhow!("`sm --version` printed nothing: {text}"))?;
    let tag = lines.iter().find(|l| l.starts_with("SUPRAMAN-ROLE hand v")).copied().ok_or_else(|| anyhow!("SessionStart injected no hand role: {text}"))?;
    // the role file comes from the plugins\supraman above the exe, the main checkout's in a unit build; its {repo} is upkeep's unit test
    if !text.contains("The human opened this session from Supraman") || !text.contains("/supraman:supraman-scheduler") {
        bail!("the hand role is not rendered: {text}");
    }
    let notices = view.read_with(cx, |v, _| v.hand_notices.clone());
    if notices.iter().any(|n| n.contains("plugins/supraman")) {
        bail!("a missing-plugin notice although the plugin is at {}: {notices:?}", plugin.display());
    }

    until(view, cx, WITHIN, "the hand session's permission prompt among the hook signals", |v| {
        v.polled.hooks.get(sid).filter(|h| h.is_permission_prompt()).map(drop)
    })
    .await?;
    let row = serde_json::json!([{
        "sessionId": sid,
        "name": session,
        "cwd": folder.display().to_string(),
        "kind": "interactive",
        "startedAt": supraman_claude::now_ms() - 60_000,
        "status": "idle",
        "pid": std::process::id(),
    }]);
    let rows = supraman_claude::parse(&row.to_string())?;
    view.read_with(cx, |v, _| v.polls.injected.lock().unwrap_or_else(|e| e.into_inner()).extend(rows));
    let label = until(view, cx, WITHIN, "the hand session's row with its hook signal", |v| {
        v.tree()
            .folder(&format!("{GROUP}/{repo}"))?
            .sessions
            .iter()
            .find(|r| r.session.session_id == sid)
            .and_then(|r| r.hook.as_ref().map(|h| h.label(supraman_claude::now_ms())))
    })
    .await?;
    if !label.starts_with("permission prompt") {
        bail!("the hand session's row shows `{label}`, not its permission prompt");
    }
    Ok(format!(
        "[+] in {GROUP}/{repo} runs in the host as {hosted}, its tab attached: SUPRAMAN_ROLE=hand SUPRAMAN_SESSION={session} and the home in its env, no missing-plugin notice, \
         {} first on PATH ({version}), SessionStart injected `{tag}`, its row under {GROUP}/{repo} shows `{label}`",
        sm.display()
    ))
}
