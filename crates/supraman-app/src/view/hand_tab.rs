use std::{
    collections::{HashMap as StdHashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use futures::StreamExt as _;
use gpui::{AsyncApp, Context, WeakEntity, Window};
use supraman_claude::{Session, Transcripts, main_repo, now_ms};
use supraman_runtime::nudge::{self, Nudged};
use supraman_core::timeline;

use super::shells::powershell;
use super::{FleetView, QUIT_RELEASE_WITHIN, TabKind, held_line, left};
use crate::fleet;
use crate::hand::{Extras, ExtrasFrom, Hands, Launch};
use crate::hosted::Refused;

const TRANSCRIPTS_EVERY: Duration = Duration::from_secs(10);
const NO_PLUGIN: &str = "No plugins/supraman found for this build: [+] sessions start plain claude, without the Supraman skills, hooks and sm.";
/// Claude draws a frame per wakeup; a hand tab looks at its token file at most this often.
const HAND_CHECK_GAP: Duration = Duration::from_millis(250);
const HAND_EXIT_FALLBACK: Duration = Duration::from_secs(30);

/// claude's first prompt, in a file the launch script reads, and its `--permission-mode`.
#[derive(Debug, Clone)]
pub struct FirstPrompt {
    pub file: PathBuf,
    pub mode: &'static str,
}

impl FirstPrompt {
    fn apply(first: Option<&Self>, mut extras: Extras) -> Extras {
        if let Some(first) = first {
            extras.args.extend(["--permission-mode".to_string(), first.mode.to_string()]);
            extras.prompt = Some(first.file.clone());
        }
        extras
    }
}

/// What a [+] tab's claude is launched with.
#[derive(Debug, Clone)]
pub struct HandLaunch {
    pub cwd: PathBuf,
    /// The tab's.
    pub title: String,
    pub claude: String,
    /// The name of the session it resumes, and its full uuid.
    pub own: Option<String>,
    pub resumes: Option<String>,
    pub first: Option<FirstPrompt>,
}

impl HandLaunch {
    pub fn new(cwd: PathBuf, title: String, claude: String) -> Self {
        Self { cwd, title, claude, own: None, resumes: None, first: None }
    }
}

/// claude's host refused a [+] tab's launch over trust of `root`; `failed` is what its token's release could not do.
pub struct Untrusted {
    pub root: PathBuf,
    pub failed: Option<String>,
}

/// A [+] tab's launch, its claude started in the host unless that did not take it (`hosted`).
struct Prepared {
    extras: Extras,
    launch: Launch,
    hosted: Option<Result<Session, Refused>>,
}

impl FleetView {
    pub(super) fn open_hands(home: &std::path::Path, cx: &mut Context<Self>) -> Arc<Mutex<Hands>> {
        let (hands, notice) = Hands::open(home);
        let hands = Arc::new(Mutex::new(hands));
        let (stale, at) = (hands.clone(), home.to_path_buf());
        cx.spawn(async move |this, cx| {
            let (hosted, mut notices) = cx
                .background_executor()
                .spawn(async move {
                    let (hosted, lost) = crate::hosted::Hosted::load(Some(&at));
                    stale.lock().unwrap_or_else(|e| e.into_inner()).set_hosted(hosted.hands());
                    let mut notices: Vec<String> = lost.into_iter().collect();
                    notices.extend(crate::hand::release_last_run(&stale));
                    (hosted, notices)
                })
                .await;
            notices.extend(notice);
            this.update(cx, |this, cx| {
                let early = std::mem::replace(&mut this.lifecycle.hosted, hosted);
                let save = this.lifecycle.hosted.absorb(&early);
                this.save_off_thread(save, "Cannot save Supraman's background sessions", cx);
                this.invalidate_tree();
                this.hand_notices.extend(notices);
                this.lifecycle.hands_ready = true;
                this.reopen_tabs(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        let live = hands.clone();
        cx.on_app_quit(move |_, cx| {
            let live = live.clone();
            let release = cx.background_executor().spawn(async move { crate::hand::release_all_within(live, QUIT_RELEASE_WITHIN) });
            async move {
                release.await;
            }
        })
        .detach();
        hands
    }

    pub(super) fn watch_transcripts(claude_dir: Option<PathBuf>, cache: Option<PathBuf>, mut nudged: Nudged, cx: &mut Context<Self>) {
        let Some(claude_dir) = claude_dir else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let mut scanner: Option<Transcripts> = None;
            let mut repos: Repos = StdHashMap::new();
            let mut from_cache = false;
            loop {
                if scanner.is_none() {
                    let Some((opened, cached_first)) = open_transcripts(&this, claude_dir.clone(), cache.clone(), cx).await else {
                        return;
                    };
                    scanner = Some(opened);
                    from_cache = cached_first;
                }
                // the first scan waits for the first poll's apply, which wakes it with the folders and sessions
                nudged.wait(&executor, TRANSCRIPTS_EVERY).await;
                let Ok(asked) = this.update(cx, |this, _| this.transcripts_ask()) else {
                    return;
                };
                let Some(ask) = asked else { continue };
                let since = now_ms() - fleet::CLOSED_WINDOW_MS;
                let scanning = Instant::now();
                if std::mem::take(&mut from_cache)
                    && let Some(s) = scanner.take()
                {
                    let Some((back, known)) = list_cached(&this, s, &ask, since, scanning, cx).await else {
                        return;
                    };
                    scanner = Some(back);
                    repos = known;
                }
                let Some(s) = scanner.take() else { continue };
                let Some((back, known)) = scan_transcripts(&this, s, repos, ask, since, scanning, cx).await else {
                    return;
                };
                scanner = Some(back);
                repos = known;
            }
        })
        .detach();
    }

    fn transcripts_ask(&self) -> Option<TranscriptsAsk> {
        self.polls.sessions_read.then(|| TranscriptsAsk {
            roots: self.listed.entries.folders().map(|f| f.path.clone()).collect(),
            keep: self.stars.ids().iter().cloned().collect(),
            live: self.sessions.iter().map(|s| s.session_id.clone()).collect(),
            asks: self.polls.refresh_asks,
        })
    }

    pub fn new_claude(&mut self, cwd: PathBuf, title: String, _window: &mut Window, cx: &mut Context<Self>) -> u64 {
        self.hand_claude_in(None, HandLaunch::new(cwd, title, self.claude_command.clone()), cx)
    }

    /// `into` is a Start or trust page's tab that becomes this session's.
    pub(super) fn hand_claude_in(&mut self, into: Option<u64>, launch: HandLaunch, cx: &mut Context<Self>) -> u64 {
        let id = match into.and_then(|id| self.tab_mut(id)) {
            Some(tab) => {
                tab.kind = TabKind::Shell;
                tab.title = launch.title.clone();
                tab.cwd = Some(launch.cwd.clone());
                tab.trust = None;
                tab.id
            }
            None => self.push_tab(launch.title.clone(), TabKind::Shell, Some(launch.cwd.clone()), cx),
        };
        self.reveal_new(left::PendingReveal::TabSession(id));
        let (watch, changed) = nudge::nudge();
        if let Some(tab) = self.tab_mut(id) {
            tab.hand = true;
            tab.watchers.push(watch);
            tab.launched_session = launch.resumes.clone();
            tab.session_name = launch.own.clone();
        }
        self.launch_hand(id, launch, changed, cx);
        cx.notify();
        id
    }

    fn launch_hand(&mut self, id: u64, asked: HandLaunch, changed: Nudged, cx: &mut Context<Self>) {
        let (from, hands) = (self.extras_from(), self.lifecycle.hands.clone());
        let hosting = self.polled.daemon_hold.is_none().then(|| self.lifecycle.claude.clone());
        let (mint, spec) = (hands.clone(), asked.clone());
        let ready = cx.background_executor().spawn(async move { prepare(mint.as_deref(), from, hosting, &spec) });
        cx.spawn(async move |this, cx| {
            let Prepared { extras, launch, hosted } = match ready.await {
                Ok(prepared) => prepared,
                Err(untrusted) => {
                    this.update(cx, |this, cx| this.show_trust_page(id, untrusted, asked, cx)).ok();
                    return;
                }
            };
            let in_host = matches!(hosted, Some(Ok(_)));
            this.update(cx, |this, cx| this.hand_launched(id, &launch, hosted, (&asked.claude, asked.cwd, &extras), cx)).ok();
            let Some(hands) = hands else { return };
            let (name, notice) = match launch {
                Launch::Minted { name, .. } => (name, None),
                Launch::Helped { name, notice, .. } => (name, notice),
                Launch::Unminted(notice) => (String::new(), Some(notice)),
                Launch::Plain => return,
            };
            if let Some(notice) = notice {
                this.update(cx, |this, cx| {
                    this.hand_notices.push(notice);
                    cx.notify();
                })
                .ok();
            }
            if !name.is_empty() && !in_host {
                Self::release_on_exit(this, id, hands, name, changed, cx).await;
            }
        })
        .detach();
    }

    /// `launch` is ready: the tab attaches to the host's session, else runs claude in its PTY (`pty`: its claude, cwd and extras).
    fn hand_launched(&mut self, id: u64, launch: &Launch, hosted: Option<Result<Session, Refused>>, pty: (&str, PathBuf, &Extras), cx: &mut Context<Self>) {
        if let Launch::Minted { name, new_session, .. } | Launch::Helped { name, new_session, .. } = launch
            && let Some(tab) = self.tab_mut(id)
        {
            tab.hand_key = Some(name.clone());
            if new_session.is_some() {
                tab.launched_session = new_session.clone();
            }
        }
        if let Launch::Minted { name, session, notice, .. } = launch {
            self.hand_minted(name, session);
            self.hand_notices.extend(notice.clone());
        }
        let (claude, cwd, extras) = pty;
        match hosted {
            Some(Ok(session)) => self.hosted_started(id, launch, session, cx),
            refused => {
                if let Some(Err(refused)) = refused {
                    self.hand_notices.push(format!(
                        "claude's background host did not take the session in {} ({}): it runs in its tab and ends with Supraman",
                        cwd.display(),
                        refused.why
                    ));
                }
                if self.tab(id).is_some() {
                    let shell = self.claude_shell(launch, claude, extras);
                    self.start_terminal_env(id, shell, Some(cwd), extras, cx);
                }
            }
        }
    }

    /// The tab keyed `name` holds a token of its own, minted as Workman session `session`.
    fn hand_minted(&mut self, name: &str, session: &str) {
        for tab in self.tabs.iter_mut().filter(|t| t.hand_key.as_deref() == Some(name)) {
            tab.workman = Some(format!("Supraman token · {} · {session}", crate::hand::ROLE));
        }
    }

    /// A sign-in finished: the helped tabs [`crate::hand::mint_helped`] minted say so; what failed is a notice.
    pub(super) fn helped_minted(&mut self, done: crate::hand::HelpedMinted) {
        for (name, session) in &done.minted {
            self.hand_minted(name, session);
        }
        self.hand_notices.extend(done.notices);
    }

    /// The hand's token, or a helped tab's config, goes once its claude has exited or its tab is closed.
    async fn release_on_exit(this: gpui::WeakEntity<Self>, id: u64, hands: Arc<Mutex<Hands>>, name: String, mut changed: Nudged, cx: &mut gpui::AsyncApp) {
        let executor = cx.background_executor().clone();
        // claude's exit deletes the token file, then the shell prints its prompt: a wakeup
        loop {
            changed.wait(&executor, HAND_EXIT_FALLBACK).await;
            let open = this.read_with(cx, |this, _| this.tab(id).is_some_and(|t| !t.exited)).unwrap_or(false);
            if open {
                let (hands, name) = (hands.clone(), name.clone());
                if !executor.spawn(async move { hands.lock().unwrap_or_else(|e| e.into_inner()).ended(&name) }).await {
                    executor.timer(HAND_CHECK_GAP).await;
                    continue;
                }
            }
            let notice = executor.spawn(async move { crate::hand::release(&hands, &name) }).await;
            if let Some(notice) = notice {
                this.update(cx, |this, cx| {
                    this.hand_notices.push(notice);
                    cx.notify();
                })
                .ok();
            }
            return;
        }
    }

    /// A missing plugin starts plain claude and says so once.
    fn extras_from(&mut self) -> Option<ExtrasFrom> {
        let Some(plugin_dir) = self.plugin_dir.clone() else {
            if !self.hand_notices.iter().any(|n| n == NO_PLUGIN) {
                self.hand_notices.push(NO_PLUGIN.into());
            }
            return None;
        };
        Some(ExtrasFrom { home: self.home.clone(), plugin_dir, entries: self.listed.entries.clone(), shown: self.listed.disk.shown.clone() })
    }

    fn claude_shell(&self, launch: &Launch, claude: &str, extras: &Extras) -> util::shell::Shell {
        let launch_args = match &self.polled.daemon_hold {
            Some(why) => {
                let script = format!("{}; {}", held_line(why), launch.script_with(claude, extras));
                ["-NoExit".into(), "-EncodedCommand".into(), supraman_core::platform::shell::launch::encoded_command(&script)]
            }
            None => launch.shell_args_with(claude, extras),
        };
        powershell(self.shell_args.iter().cloned().chain(launch_args).collect())
    }
}

/// Mints `asked`'s token and starts its claude in the host (blocks). A folder claude does not trust starts none: the
/// token is released, so the launch after the trust mints its own.
fn prepare(hands: Option<&Mutex<Hands>>, from: Option<ExtrasFrom>, hosting: Option<supraman_claude::Claude>, asked: &HandLaunch) -> Result<Prepared, Untrusted> {
    let (own, resumes, first) = (asked.own.as_deref(), asked.resumes.as_deref(), asked.first.as_ref());
    let launch = hands.map_or(Launch::Plain, |h| crate::hand::launch_locked(h, &asked.cwd, own, resumes));
    let Some(from) = from else { return Ok(Prepared { extras: FirstPrompt::apply(first, Extras::default()), launch, hosted: None }) };
    let config = from.config();
    let extras = from.extras_with(&config, &asked.cwd, own, &launch);
    let hosted = hosting.map(|claude| launch_hosted(&claude, &config, &launch, &asked.cwd, &extras, resumes, first));
    if let Some(Err(Refused { untrusted: Some(root), .. })) = &hosted {
        let failed = hands.zip(launch.name()).and_then(|(hands, name)| crate::hand::release(hands, name));
        return Err(Untrusted { root: root.clone(), failed });
    }
    Ok(Prepared { extras: FirstPrompt::apply(first, extras), launch, hosted })
}

/// A [+] tab's claude started in claude's background host (blocks); its first prompt's file goes once it is sent.
fn launch_hosted(
    claude: &supraman_claude::Claude,
    config: &supraman_supervisor::LaunchConfig,
    launch: &Launch,
    cwd: &std::path::Path,
    extras: &Extras,
    resumes: Option<&str>,
    first: Option<&FirstPrompt>,
) -> Result<Session, Refused> {
    let prompt = match first {
        Some(f) => Some((std::fs::read_to_string(&f.file).map_err(|e| format!("cannot read its first prompt {}: {e}", f.file.display()))?, f.mode)),
        None => None,
    };
    let session = crate::hosted::launch(claude, crate::hand::hosted_spec(config, launch, cwd, extras, resumes, prompt))?;
    if let Some(f) = first {
        std::fs::remove_file(&f.file).ok();
    }
    Ok(session)
}

struct TranscriptsAsk {
    roots: Vec<PathBuf>,
    keep: HashSet<String>,
    live: HashSet<String>,
    asks: u64,
}

type Repos = StdHashMap<PathBuf, Option<PathBuf>>;

async fn open_transcripts(this: &WeakEntity<FleetView>, claude_dir: PathBuf, cache: Option<PathBuf>, cx: &mut AsyncApp) -> Option<(Transcripts, bool)> {
    let opened = cx
        .background_executor()
        .spawn(async move {
            let s = Transcripts::in_claude_dir(&claude_dir);
            match cache {
                Some(cache) => s.with_cache(cache),
                None => s,
            }
        })
        .await;
    let has_cache = opened.has_cache();
    let cached_first = this
        .update(cx, |this, cx| {
            let cached_first = this.transcripts.opened(has_cache);
            this.check_loaded(cx);
            cx.notify();
            cached_first
        })
        .ok()?;
    Some((opened, cached_first))
}

async fn list_cached(this: &WeakEntity<FleetView>, s: Transcripts, ask: &TranscriptsAsk, since: i64, scanning: Instant, cx: &mut AsyncApp) -> Option<(Transcripts, Repos)> {
    let (roots, keep) = (ask.roots.clone(), ask.keep.clone());
    let (back, known, (closed, continued)) = cx
        .background_executor()
        .spawn(async move {
            let mut repos = StdHashMap::new();
            let found = s.cached(&roots, since, &keep);
            for t in &found {
                if let Some(cwd) = &t.cwd {
                    repos.entry(cwd.clone()).or_insert_with(|| main_repo(cwd));
                }
            }
            (s, repos, (found.iter().map(|t| t.to_session()).collect::<Vec<Session>>(), supraman_claude::chains(&found)))
        })
        .await;
    let repos = known.clone();
    this.update(cx, |this, cx| {
        timeline::phase(&format!("transcripts from the cache done ({} listed)", closed.len()), scanning.elapsed());
        this.listing.main_repos.extend(known.clone());
        this.listing.closed_repos = known;
        this.set_closed(closed, continued, cx);
        this.transcripts.listed_cached();
        this.check_loaded(cx);
        cx.notify();
    })
    .ok()?;
    Some((back, repos))
}

async fn scan_transcripts(
    this: &WeakEntity<FleetView>,
    mut s: Transcripts,
    mut repos: Repos,
    ask: TranscriptsAsk,
    since: i64,
    scanning: Instant,
    cx: &mut AsyncApp,
) -> Option<(Transcripts, Repos)> {
    let (progress, mut progressed) = futures::channel::mpsc::unbounded::<(usize, usize)>();
    let shown = this.clone();
    let showing = cx.spawn(async move |cx| {
        while let Some(at) = progressed.next().await {
            if shown
                .update(cx, |this, cx| {
                    this.transcripts.reading(at);
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
        }
    });
    let TranscriptsAsk { roots, keep, live, asks } = ask;
    let (back, known, (closed, continued), read) = cx
        .background_executor()
        .spawn(async move {
            let read = AtomicUsize::new(0);
            let found = s.scan_with(&roots, since, &keep, &live, &|done, of| {
                read.store(of, Ordering::Relaxed);
                if done == of || done % (of / 100).max(1) == 0 {
                    progress.unbounded_send((done, of)).ok();
                }
            });
            drop(progress);
            for t in &found {
                if let Some(cwd) = &t.cwd {
                    repos.entry(cwd.clone()).or_insert_with(|| main_repo(cwd));
                }
            }
            let closed: Vec<Session> = found.iter().map(|t| t.to_session()).collect();
            (s, repos, (closed, supraman_claude::chains(&found)), read.into_inner())
        })
        .await;
    showing.await;
    let repos = known.clone();
    this.update(cx, |this, cx| {
        this.listing.main_repos.extend(known.clone());
        this.listing.closed_repos = known;
        if this.transcripts.scanned() {
            timeline::phase(&format!("transcripts done ({read} files read, {} listed)", closed.len()), scanning.elapsed());
        }
        this.set_closed(closed, continued, cx);
        this.polls.transcripts_answered = asks;
        this.check_loaded(cx);
        cx.notify();
    })
    .ok()?;
    Some((back, repos))
}
