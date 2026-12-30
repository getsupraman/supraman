//! `--selftest` step 7x+: two [+] tabs whose sessions work in the fake background host, the window's tabs closed and
//! reopened as a restart does; both come back attached to the same sessions, still working, with no stop and no
//! second launch. A unit test cannot do it: FleetView is not buildable in a gpui test, and the attach runs in a real PTY.
//! Then a [+] tab in a folder the host does not trust, trusted from its notice, after which the next one starts in the host:
//! a unit test cannot do it either, having no claude to start and no PTY to fall back to.

use std::path::Path;
use std::time::Duration;

use anyhow::bail;
use gpui::{AsyncWindowContext, Entity};
use supraman_claude::fake_host::{self, Trusting};

use crate::{
    selftest::{click, main_repo_of_gate, until, wait_for_tab_terminal},
    selftest_host::{attaches_of, host},
    selftest_reopen::{close_all, restart},
    view::FleetView,
};

const WITHIN: Duration = Duration::from_secs(20);
const TITLES: [&str; 2] = ["hosted one", "hosted two"];

/// A tab's session in the host: (tab, attach id, claude session id, worker pid).
type Running = (u64, String, String, u32);

fn list_host(claude: Option<supraman_claude::Claude>) {
    *crate::selftest_seams::HOST_LISTED.lock().unwrap_or_else(|e| e.into_inner()) = claude;
}

pub(crate) async fn run(view: &Entity<FleetView>, home: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<String> {
    list_host(Some(crate::selftest_host::claude(home)));
    let result = match check(view, home, cx).await {
        Ok(hosted) => trusted_from_its_notice(view, home, cx).await.map(|trusted| format!("{hosted}; {trusted}")),
        Err(e) => Err(e),
    };
    fake_host::stop_asking_trust(&host(home));
    list_host(None);
    let closed = close_all(view, false, cx).await;
    for r in fake_host::records(&host(home)) {
        fake_host::retire(&host(home), &r.id);
    }
    let result = result?;
    closed?;
    Ok(result)
}

fn calls(home: &Path, verb: &str) -> usize {
    fake_host::calls(&host(home)).iter().filter(|c| c.args.first().is_some_and(|a| a == verb)).count()
}

async fn running(view: &Entity<FleetView>, home: &Path, tab: u64, cx: &mut AsyncWindowContext) -> anyhow::Result<Running> {
    wait_for_tab_terminal(view, tab, WITHIN, cx).await?;
    let (id, sid) = until(view, cx, WITHIN, &format!("tab {tab} attached to its session in the host"), |v| {
        v.tab(tab).and_then(|t| t.hosted.clone().zip(t.claude.clone()))
    })
    .await?;
    crate::selftest::until_with(cx, WITHIN, &format!("`claude attach {id}` in the host"), |_| (!attaches_of(home, &id).is_empty()).then_some(())).await?;
    let Some(pid) = fake_host::worker(&host(home), &id) else { bail!("{id}'s session does not run in the host") };
    Ok((tab, id, sid, pid))
}

async fn check(view: &Entity<FleetView>, home: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<String> {
    close_all(view, false, cx).await?;
    let folder = main_repo_of_gate()?;
    let mut before = Vec::new();
    for title in TITLES {
        let tab = cx.update(|window, cx| view.update(cx, |v, cx| v.new_claude(folder.clone(), title.into(), window, cx)))?;
        before.push(running(view, home, tab, cx).await?);
    }
    let sids: Vec<String> = before.iter().map(|r| r.2.clone()).collect();
    until(view, cx, WITHIN, "both sessions in the window's listing", |v| sids.iter().all(|sid| v.sessions.iter().any(|s| &s.session_id == sid)).then_some(())).await?;
    let (launches, stops) = (calls(home, "--bg"), calls(home, "stop"));
    let attaches: Vec<usize> = before.iter().map(|r| attaches_of(home, &r.1).len()).collect();

    let took = restart(view, home, 2, None, cx).await?;
    let tabs: Vec<u64> = view.read_with(cx, |v, _| v.tabs.iter().map(|t| t.id).collect());
    let mut after = Vec::new();
    for tab in tabs {
        after.push(running(view, home, tab, cx).await?);
    }
    for (b, n) in before.iter().zip(&attaches) {
        let Some(a) = after.iter().find(|a| a.2 == b.2) else { bail!("{} ({}) did not come back: {after:?}", b.1, b.2) };
        if a.1 != b.1 || a.3 != b.3 {
            bail!("{} came back as {} with worker {} (was {}): not the same session still working", b.2, a.1, a.3, b.3);
        }
        let again = crate::selftest::until_with(cx, WITHIN, &format!("{} attached again after the restart", b.1), |_| (attaches_of(home, &b.1).len() > *n).then_some(())).await;
        if let Err(e) = again {
            let screen = view.read_with(cx, |v, cx| v.tab(a.0).and_then(|t| t.terminal.as_ref()).map(|t| t.read(cx).get_content()));
            let calls: Vec<String> = fake_host::calls(&host(home)).iter().map(|c| c.args.join(" ")).collect();
            bail!("{e:#}; its tab shows {screen:?}; the host's calls: {calls:?}");
        }
    }
    if calls(home, "--bg") != launches || calls(home, "stop") != stops {
        bail!("the restart launched or stopped a session: {launches} → {} launches, {stops} → {} stops", calls(home, "--bg"), calls(home, "stop"));
    }
    let ids: Vec<&str> = before.iter().map(|r| r.1.as_str()).collect();
    Ok(format!(
        "two [+] tabs working in the fake host ({}); after a restart in {} ms both came back attached to the same sessions, their workers still running, with no stop and no second launch",
        ids.join(", "),
        took.as_millis()
    ))
}

async fn trusted_from_its_notice(view: &Entity<FleetView>, home: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<String> {
    close_all(view, false, cx).await?;
    let (folder, host) = (main_repo_of_gate()?, host(home));
    fake_host::ask_trust(&host, Trusting::Recorded)?;
    let plain = format!("& '{}'", crate::selftest_closed::fake_claude(home).display());
    let (real, notices) = view.update(cx, |v, _| (std::mem::replace(&mut v.claude_command, plain), v.hand_notices.clone()));
    let result = trust_then_host(view, home, &folder, cx).await;
    view.update(cx, |v, _| {
        v.claude_command = real;
        // each [+] tab's token notice takes room later steps' sidebar rows need
        v.hand_notices = notices;
    });
    result
}

async fn trust_then_host(view: &Entity<FleetView>, home: &Path, folder: &Path, cx: &mut AsyncWindowContext) -> anyhow::Result<String> {
    let new = |title: &str, cx: &mut AsyncWindowContext| {
        let (folder, title) = (folder.to_path_buf(), title.to_string());
        cx.update(|window, cx| view.update(cx, |v, cx| v.new_claude(folder, title, window, cx)))
    };
    let refused = new("untrusted", cx)?;
    wait_for_tab_terminal(view, refused, WITHIN, cx).await?;
    if view.read_with(cx, |v, _| v.tab(refused).is_some_and(|t| t.hosted.is_some())) {
        bail!("a [+] tab in an untrusted folder is attached to the host");
    }
    until(view, cx, WITHIN, "the untrusted folder's notice", |v| v.shown("trust-notice-0").then_some(())).await?;
    click(view, "trust-notice-0", cx).await?;
    until(view, cx, WITHIN, "the trust question", |v| v.shown("confirm-yes").then_some(())).await?;
    if !fake_host::handshakes(&host(home)).is_empty() {
        bail!("claude was told of trust before the question was answered");
    }
    click(view, "confirm-yes", cx).await?;
    until(view, cx, WITHIN, "the notice without its button once trusted", |v| (v.shown("trust-dismiss-0") && !v.shown("trust-notice-0")).then_some(())).await?;
    let tab = new("trusted", cx)?;
    let (_, id, ..) = running(view, home, tab, cx).await?;
    click(view, "trust-dismiss-0", cx).await?;
    until(view, cx, WITHIN, "the trust notice gone after its ×", |v| (!v.hits.borrow().contains_key("trust-dismiss-0")).then_some(())).await?;
    Ok(format!("a [+] tab in an untrusted folder ran in its PTY; trusted from its notice by one handshake, the next one started in the host ({id})"))
}
