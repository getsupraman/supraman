//! The update check's loop, its banner and Settings → About's line.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::Shared;
use futures::{FutureExt as _, StreamExt as _};
use gpui::{AppContext as _, Context, Task};
use supraman_core::install;
use supraman_core::platform::fs::exe_name;
use supraman_core::update::Version;
use supraman_runtime::nudge::{self, Nudge};
use supraman_workman::updates::{self, Available, Checked, Outcome, Ready, Source};

use crate::view::{Confirm, Confirmed, FleetView};
use supraman_core::open::Link;

pub type UpdateAction = fn(&mut FleetView, &Available, &mut Context<FleetView>);

/// A build that is not an installed release (no `VERSION` beside it), or a release without its zip, opens the page.
pub fn install_update(view: &mut FleetView, available: &Available, cx: &mut Context<FleetView>) {
    if matches!(view.updates.stage, Stage::Downloading { .. } | Stage::Applying) {
        return;
    }
    if available.zip_url.is_none() {
        view.open_web(&available.page_url.clone(), cx);
        return;
    }
    let (version, available) = (view.updates.target.install.join(install::VERSION), available.clone());
    cx.spawn(async move |this, cx| {
        let installed = cx.background_spawn(async move { version.is_file() }).await;
        this.update(cx, |view, cx| {
            if matches!(view.updates.stage, Stage::Downloading { .. } | Stage::Applying) {
                return;
            }
            if !installed {
                view.open_web(&available.page_url.clone(), cx);
                return;
            }
            if let Some(question) = view.updates.target.quit.then(|| question(available.version(), view.has_attach_tabs(), view.running_hand_tabs())).flatten() {
                view.dialogs.confirm = Some(Confirm::ask(question, "Update", Confirmed::Update).titled("Update Supraman"));
                cx.notify();
                return;
            }
            view.download_update(available, cx);
        })
        .ok();
    })
    .detach();
}

/// What Update asks before Supraman quits, or `None` when no open tab holds a session.
fn question(version: &str, attach: bool, hands: usize) -> Option<String> {
    if !attach && hands == 0 {
        return None;
    }
    let mut q = format!("Update to Supraman {version}? Supraman restarts.");
    if attach {
        q.push_str(" Attached sessions keep running in the background.");
    }
    match hands {
        0 => {}
        1 => q.push_str(" The [+] session running in Supraman ends and reopens as a resume after the restart; a turn in flight is lost."),
        n => q.push_str(&format!(" The {n} [+] sessions running in Supraman end and reopen as resumes after the restart; turns in flight are lost.")),
    }
    Some(q)
}

/// Where an update goes and what happens after the hand-over; the selftest points it at a temp install.
#[derive(Debug, Clone)]
pub struct Target {
    pub install: PathBuf,
    /// The Supraman `sm update apply` waits for.
    pub wait_pid: Option<u32>,
    pub quit: bool,
    pub restart_args: Vec<String>,
}

impl Target {
    fn this_install() -> Self {
        let exe_dir = install::exe_dir().unwrap_or_default();
        Self { install: install::install_dir(&exe_dir), wait_pid: Some(std::process::id()), quit: true, restart_args: Vec::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    Idle,
    /// The download Update asked for; the hand-over follows it.
    Downloading { done: u64, total: u64 },
    /// A newer release downloaded unasked.
    Preparing { done: u64, total: u64 },
    Ready(Ready),
    Applying,
    Failed(String),
}

/// What [`updates::prepare`] gave, `None` when [`updates::prepare_if_on`] declined.
type Prepared = Option<Result<Ready, String>>;
type Job = Shared<Task<Prepared>>;

fn mb(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb < 10.0 { format!("{mb:.1}") } else { format!("{mb:.0}") }
}

pub struct Updates {
    /// The selftest points it at its fake releases endpoint.
    pub source: Arc<Mutex<Source>>,
    nudge: Nudge,
    pub last: Option<Checked>,
    pub checking: bool,
    /// Checks answered since start, sent or not.
    pub checks: u64,
    pub dismissed: Option<Version>,
    pub action: UpdateAction,
    pub target: Target,
    pub stage: Stage,
    cancel: Arc<AtomicBool>,
    /// The one prepare running, which Update joins.
    job: Option<Job>,
}

impl Updates {
    /// The check at start, after the window is up, then every [`updates::EVERY`] or when nudged; one at a time.
    pub fn start<T: 'static>(home: Option<PathBuf>, of: fn(&mut T) -> &mut Updates, cx: &mut Context<T>) -> Self {
        let exe_dir = install::exe_dir().ok();
        let running = updates::running_version(env!("CARGO_PKG_VERSION"), exe_dir.as_deref());
        let source = Arc::new(Mutex::new(Source::github(running.clone())));
        let (nudge, nudged) = nudge::nudge();
        if let Some(home) = home.clone() {
            Self::follow(home.clone(), source.clone(), nudged, of, cx);
            Self::read_failed(home, running.clone(), of, cx);
        }
        let target = Target::this_install();
        let (at, install, current) = (home, target.install.clone(), running);
        cx.background_executor()
            .spawn(async move {
                install::cleanup(&install);
                if let Some(home) = at {
                    updates::prune_downloads(&home, &current);
                }
            })
            .detach();
        Self { source, nudge, last: None, checking: false, checks: 0, dismissed: None, action: install_update, target, stage: Stage::Idle, cancel: Arc::default(), job: None }
    }

    fn follow<T: 'static>(home: PathBuf, shared: Arc<Mutex<Source>>, mut nudged: nudge::Nudged, of: fn(&mut T) -> &mut Updates, cx: &mut Context<T>) {
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let at = home.clone();
            let (last, dismissed) = executor.spawn(async move { (updates::last(&at), updates::dismissed(&at)) }).await;
            let landed = this.update(cx, |this, cx| {
                of(this).stored(last, dismissed);
                cx.notify();
            });
            if landed.is_err() {
                return;
            }
            loop {
                let source = shared.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let started = this.update(cx, |this, cx| {
                    of(this).checking = true;
                    cx.notify();
                });
                if started.is_err() {
                    return;
                }
                let at = home.clone();
                let checked = executor.spawn(async move { updates::check_if_on(&at, &source) }).await;
                let alive = this.update(cx, |this, cx| {
                    match checked.as_ref().map(|c| &c.outcome) {
                        Some(Outcome::Failed { reason }) => log::warn!("update check: {reason}"),
                        Some(Outcome::Available(a)) => log::info!("update check: Supraman {} is available", a.version()),
                        Some(Outcome::UpToDate) => log::info!("update check: up to date"),
                        None => {}
                    }
                    let u = of(this);
                    u.checking = false;
                    u.checks += 1;
                    if checked.is_some() {
                        u.last = checked;
                    }
                    Self::prepare_unasked(of, this, home.clone(), cx);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
                nudged.wait(&executor, updates::EVERY).await;
            }
        })
        .detach();
    }

    /// The last apply that failed, unless a download began before the read landed.
    fn read_failed<T: 'static>(home: PathBuf, running: Version, of: fn(&mut T) -> &mut Updates, cx: &mut Context<T>) {
        cx.spawn(async move |this, cx| {
            let Some((version, why)) = cx.background_spawn(async move { updates::failed_apply(&home, &running) }).await else { return };
            this.update(cx, |this, cx| {
                let u = of(this);
                if u.stage == Stage::Idle {
                    u.stage = Stage::Failed(format!("The update to {version} did not apply: {why}"));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// What the last run kept, under a check or a Dismiss made before it landed.
    fn stored(&mut self, last: Option<Checked>, dismissed: Option<Version>) {
        if self.last.is_none() {
            self.last = last;
        }
        if self.dismissed.is_none() {
            self.dismissed = dismissed;
        }
    }

    /// After a check offers a release with its zip, while nothing is under way: [`updates::prepare_if_on`] in the background.
    fn prepare_unasked<T: 'static>(of: fn(&mut T) -> &mut Updates, this: &mut T, home: PathBuf, cx: &mut Context<T>) {
        let u = of(this);
        let Some(available) = u.offered().filter(|a| a.zip_url.is_some()).cloned() else { return };
        let free = match &u.stage {
            Stage::Idle => true,
            Stage::Ready(ready) => ready.version() != available.version(),
            _ => false,
        };
        if free && u.job.is_none() {
            let _ = Self::prepare(of, this, home, available, true, cx);
        }
    }

    /// The running job, else a new one readying `available` off the UI thread; `unasked` as [`updates::prepare_if_on`] allows.
    fn prepare<T: 'static>(of: fn(&mut T) -> &mut Updates, this: &mut T, home: PathBuf, available: Available, unasked: bool, cx: &mut Context<T>) -> Job {
        let u = of(this);
        if let Some(job) = &u.job {
            return job.clone();
        }
        u.cancel.store(false, Ordering::Relaxed);
        let (cancel, install) = (u.cancel.clone(), u.target.install.clone());
        let source = u.source.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<(u64, u64)>();
        let wanted = available.clone();
        let job = cx
            .background_executor()
            .spawn(async move {
                let mut shown = Instant::now();
                let mut progress = |done: u64, total: u64| {
                    if done == total || shown.elapsed() >= Duration::from_millis(100) {
                        shown = Instant::now();
                        let _ = tx.unbounded_send((done, total));
                    }
                };
                if unasked {
                    updates::prepare_if_on(&home, &wanted, &source, &install, &cancel, &mut progress)
                } else {
                    Some(updates::prepare(&home, &wanted, &source, &cancel, &mut progress))
                }
            })
            .shared();
        u.job = Some(job.clone());
        let ran = job.clone();
        cx.spawn(async move |this, cx| {
            while let Some((done, total)) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    of(this).progressed(done, total);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let prepared = ran.clone().await;
            this.update(cx, |this, cx| {
                of(this).prepared(&ran, &available, prepared);
                cx.notify();
            })
            .ok();
        })
        .detach();
        job
    }

    fn progressed(&mut self, done: u64, total: u64) {
        self.stage = match self.stage {
            Stage::Downloading { .. } | Stage::Applying => Stage::Downloading { done, total },
            Stage::Failed(_) => return,
            _ => Stage::Preparing { done, total },
        };
    }

    /// A job's end, unless Update waits for it.
    fn prepared(&mut self, job: &Job, available: &Available, prepared: Prepared) {
        if self.job.as_ref().is_some_and(|j| j.ptr_eq(job)) {
            self.job = None;
        }
        if !matches!(self.stage, Stage::Idle | Stage::Preparing { .. } | Stage::Ready(_)) {
            return;
        }
        self.stage = match prepared {
            None if matches!(self.stage, Stage::Preparing { .. }) => Stage::Idle,
            None => return,
            Some(Ok(ready)) => Stage::Ready(ready),
            Some(Err(_)) if self.cancel.load(Ordering::Relaxed) => Stage::Idle,
            Some(Err(why)) => {
                log::warn!("update to {}: {why}", available.version());
                Stage::Failed(format!("The update to {} failed: {why}", available.version()))
            }
        };
    }

    /// The banner's title for the offered `version`.
    pub fn headline(&self, version: &str) -> String {
        match &self.stage {
            Stage::Ready(ready) if ready.version() == version => format!("Update ready: Supraman {version}"),
            _ => format!("Supraman {version} is available"),
        }
    }

    pub fn stage_line(&self) -> Option<String> {
        match &self.stage {
            Stage::Idle | Stage::Ready(_) => None,
            Stage::Downloading { done, total } | Stage::Preparing { done, total } => Some(format!("Downloading {} of {} MB", mb(*done), mb(*total))),
            Stage::Applying => Some("Supraman restarts on the new version…".into()),
            Stage::Failed(why) => Some(why.clone()),
        }
    }

    pub fn check_now(&self) {
        self.nudge.wake();
    }

    pub fn running(&self) -> Version {
        self.source.lock().unwrap_or_else(|e| e.into_inner()).running.clone()
    }

    /// The release the banner offers: newer than this build and not dismissed.
    pub fn offered(&self) -> Option<&Available> {
        let Some(Checked { outcome: Outcome::Available(a), .. }) = &self.last else { return None };
        (a.manifest.semver() > self.running() && updates::shows(a, self.dismissed.as_ref())).then_some(a)
    }

    pub fn status_line(&self, on: bool) -> String {
        if !on {
            return "Checking is off.".into();
        }
        if self.checking {
            return "Checking…".into();
        }
        let Some(last) = &self.last else { return "Not checked yet.".into() };
        let at = supraman_core::time::clock(last.at_ms);
        match &last.outcome {
            Outcome::Available(a) if a.manifest.semver() > self.running() => match &self.stage {
                Stage::Preparing { done, total } => format!("Downloading Supraman {}: {} of {} MB", a.version(), mb(*done), mb(*total)),
                _ => self.headline(a.version()),
            },
            Outcome::Available(_) | Outcome::UpToDate => format!("Up to date, checked {at}"),
            Outcome::Failed { reason } => format!("The check at {at} failed: {reason}"),
        }
    }
}

impl FleetView {
    pub fn check_updates_now(&self) {
        self.updates.check_now();
    }

    pub fn open_web(&mut self, url: &str, cx: &mut Context<Self>) {
        match supraman_core::open::allowed(url, &supraman_core::open::WEB_SCHEMES) {
            Ok(()) => (self.open_link_with)(&Link::Url(url.to_string()), cx),
            Err(scheme) => self.pane_toast.show_why(supraman_core::open::refused(&scheme), |v: &mut Self| &mut v.pane_toast, cx),
        }
    }

    pub fn update_notes(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = self.updates.offered().map(|a| a.notes_url.clone()) {
            self.open_web(&url, cx);
        }
    }

    pub fn run_update(&mut self, cx: &mut Context<Self>) {
        if let Some(available) = self.updates.offered().cloned() {
            (self.updates.action)(self, &available, cx);
        }
    }

    /// After the question [`install_update`] asked.
    pub fn update_confirmed(&mut self, cx: &mut Context<Self>) {
        if let Some(available) = self.updates.offered().cloned() {
            self.download_update(available, cx);
        }
    }

    pub fn cancel_update(&mut self, cx: &mut Context<Self>) {
        if matches!(self.updates.stage, Stage::Downloading { .. } | Stage::Preparing { .. }) {
            self.updates.cancel.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    /// Joins the running prepare, else starts one; its ready release is handed over.
    pub(crate) fn download_update(&mut self, available: Available, cx: &mut Context<Self>) {
        let Some(home) = self.home.clone() else { return };
        let u = &mut self.updates;
        u.stage = match &u.stage {
            Stage::Preparing { done, total } => Stage::Downloading { done: *done, total: *total },
            Stage::Ready(ready) if ready.version() == available.version() => Stage::Applying,
            _ => Stage::Downloading { done: 0, total: available.manifest.size },
        };
        cx.notify();
        let job = Updates::prepare(|v: &mut Self| &mut v.updates, self, home, available.clone(), false, cx);
        cx.spawn(async move |this, cx| {
            let prepared = job.clone().await;
            this.update(cx, |this, cx| {
                if !matches!(this.updates.stage, Stage::Downloading { .. } | Stage::Applying) {
                    return;
                }
                match prepared {
                    None => {
                        if this.updates.job.as_ref().is_some_and(|j| j.ptr_eq(&job)) {
                            this.updates.job = None;
                        }
                        this.download_update(available, cx);
                    }
                    Some(Ok(ready)) => this.hand_over(&ready, cx),
                    Some(Err(why)) => {
                        log::warn!("update to {}: {why}", available.version());
                        this.updates.stage = Stage::Failed(format!("The update to {} failed: {why}", available.version()));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Starts `sm update apply` from the ready release's staged `sm-update.exe`, then quits.
    fn hand_over(&mut self, ready: &Ready, cx: &mut Context<Self>) {
        let target = self.updates.target.clone();
        let ready = ready.clone();
        let started = cx.background_spawn({
            let (target, ready) = (target.clone(), ready.clone());
            async move { start_apply(&ready, &target) }
        });
        cx.spawn(async move |this, cx| {
            let started = started.await;
            this.update(cx, |this, cx| {
                match started {
                    Ok(pid) => {
                        log::info!("update to {}: sm update apply runs as pid {pid}", ready.version());
                        this.updates.stage = Stage::Applying;
                        if target.quit {
                            let window = this.window;
                            cx.spawn(async move |this, cx| {
                                cx.update_window(window, |_, window, cx| this.update(cx, |this, cx| this.quit(window, cx)).ok()).ok();
                            })
                            .detach();
                        }
                    }
                    Err(why) => {
                        log::warn!("update to {}: {why}", ready.version());
                        this.updates.stage = Stage::Failed(format!("The update to {} failed: {why}", ready.version()));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn dismiss_update(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.updates.offered().map(|a| a.version().to_string()) else { return };
        if matches!(self.updates.stage, Stage::Preparing { .. }) {
            self.updates.cancel.store(true, Ordering::Relaxed);
        }
        self.updates.dismissed = Version::parse(&version).ok();
        cx.notify();
        let Some(home) = self.home.clone() else { return };
        cx.spawn(async move |this, cx| {
            let Err(e) = cx.background_spawn(async move { updates::dismiss(&home, &version) }).await else { return };
            this.update(cx, |this, cx| {
                this.action_error = Some(format!("Cannot keep the dismissed update: {e}"));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// Why a ready update is not applied at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    NotTheApp,
    NotInstalled,
    CheckOff,
    NoneReady,
    NotNewer,
    Failed,
    Dismissed,
    /// `sm update apply` did not start.
    NotStarted,
}

/// Whether this start may apply anything: the one instance of the app (no selftest mode), an installed release, `[updates] check` on.
fn may_apply(app: bool, installed: bool, check: bool) -> Result<(), Skip> {
    match (app, installed, check) {
        (false, _, _) => Err(Skip::NotTheApp),
        (_, false, _) => Err(Skip::NotInstalled),
        (_, _, false) => Err(Skip::CheckOff),
        _ => Ok(()),
    }
}

/// Whether `ready` is applied over `running`: newer, its last apply not failed, not dismissed.
fn wanted(running: &Version, ready: Option<&Version>, failed: Option<&Version>, dismissed: Option<&Version>) -> Result<(), Skip> {
    let ready = ready.ok_or(Skip::NoneReady)?;
    if ready <= running {
        return Err(Skip::NotNewer);
    }
    if failed == Some(ready) {
        return Err(Skip::Failed);
    }
    if dismissed.is_some_and(|d| d >= ready) {
        return Err(Skip::Dismissed);
    }
    Ok(())
}

/// At start, before any window: a ready release newer than `source.running` handed to `sm update apply` as Update
/// does; `Ok((version, pid))` when the caller should exit. Blocking.
pub fn apply_at_start(app: bool, home: &Path, source: &Source, target: &Target) -> Result<(String, u32), Skip> {
    let installed = app && target.install.join(install::VERSION).is_file();
    let check = installed && supraman_core::Settings::load(home).map_or(true, |s| s.updates.check);
    may_apply(app, installed, check)?;
    let ready = updates::ready(home, source);
    let failed = updates::failed_apply(home, &source.running).map(|(v, _)| v);
    let ready_version = ready.as_ref().and_then(|r| Version::parse(r.version()).ok());
    wanted(&source.running, ready_version.as_ref(), failed.as_ref(), updates::dismissed(home).as_ref())?;
    let ready = ready.ok_or(Skip::NoneReady)?;
    match start_apply(&ready, target) {
        Ok(pid) => Ok((ready.version().to_string(), pid)),
        Err(why) => {
            log::warn!("update to {} at start: {why}", ready.version());
            Err(Skip::NotStarted)
        }
    }
}

/// [`apply_at_start`] for this install; `true` once `sm update apply` runs and this process should exit.
pub fn handed_over_at_start(app: bool, home: &Path) -> bool {
    let running = updates::running_version(env!("CARGO_PKG_VERSION"), install::exe_dir().ok().as_deref());
    match apply_at_start(app, home, &Source::github(running), &Target::this_install()) {
        Ok((version, pid)) => {
            log::info!("startup: handed over to Supraman {version}: sm update apply runs as pid {pid}");
            true
        }
        Err(skip) => {
            log::debug!("startup: no update applied ({skip:?})");
            false
        }
    }
}

fn start_apply(ready: &Ready, target: &Target) -> Result<u32, String> {
    let mut cmd = supraman_core::process::command(&ready.helper);
    cmd.args(["update", "apply", "--from"])
        .arg(&ready.release)
        .arg("--to")
        .arg(&target.install)
        .arg("--log")
        .arg(ready.dir.join(updates::APPLY_LOG))
        .arg("--restart")
        .arg(target.install.join(exe_name("supraman")));
    if let Some(pid) = target.wait_pid {
        cmd.arg("--wait-pid").arg(pid.to_string());
    }
    for arg in &target.restart_args {
        cmd.arg("--restart-arg").arg(arg);
    }
    supraman_core::process::spawn_detached(&mut cmd).map_err(|e| format!("cannot start {}: {e}", ready.helper.display()))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use supraman_core::update::Manifest;

    use super::*;

    #[test]
    fn update_asks_when_a_tab_holds_a_session() {
        assert_eq!(question("0.1.3", false, 0), None);
        assert_eq!(question("0.1.3", true, 0).as_deref(), Some("Update to Supraman 0.1.3? Supraman restarts. Attached sessions keep running in the background."));
        let one = question("0.1.3", false, 1).unwrap();
        assert!(one.contains("The [+] session running in Supraman ends") && !one.contains("Attached"), "{one}");
        let both = question("0.1.3", true, 2).unwrap();
        assert!(both.contains("Attached sessions keep running") && both.contains("The 2 [+] sessions running in Supraman end"), "{both}");
    }

    fn available(version: &str) -> Available {
        Available {
            manifest: Manifest {
                version: version.into(),
                commit: "c52996b".into(),
                zip: format!("Supraman-{version}.zip"),
                sha256: "ab".repeat(32),
                size: 9,
                published: "2026-11-02T10:00:00Z".into(),
                notes_url: None,
            },
            page_url: "https://example.test/r".into(),
            notes_url: "https://example.test/r".into(),
            zip_url: None,
        }
    }

    fn updates(running: &str, outcome: Option<Outcome>) -> Updates {
        let source = Source { api: String::new(), repo: String::new(), keys: Err(String::new()), running: Version::parse(running).unwrap() };
        Updates {
            source: Arc::new(Mutex::new(source)),
            nudge: nudge::nudge().0,
            last: outcome.map(|outcome| Checked { at_ms: 0, outcome }),
            checking: false,
            checks: 0,
            dismissed: None,
            action: |view, available, cx| view.open_web(&available.page_url.clone(), cx),
            target: Target { install: PathBuf::new(), wait_pid: None, quit: false, restart_args: Vec::new() },
            stage: Stage::Idle,
            cancel: Arc::default(),
            job: Default::default(),
        }
    }

    #[test]
    fn only_a_newer_release_not_dismissed_is_offered() {
        let mut u = updates("0.1.0", Some(Outcome::Available(available("0.2.0"))));
        assert_eq!(u.offered().map(Available::version), Some("0.2.0"));
        assert!(u.status_line(true).starts_with("Supraman 0.2.0 is available"));
        u.dismissed = Version::parse("0.2.0").ok();
        assert!(u.offered().is_none());
        let installed = updates("0.2.0", Some(Outcome::Available(available("0.2.0"))));
        assert!(installed.offered().is_none());
        assert!(installed.status_line(true).starts_with("Up to date, checked "));
    }

    #[test]
    fn the_status_line_says_off_checking_never_or_why() {
        let mut u = updates("0.1.0", None);
        assert_eq!(u.status_line(false), "Checking is off.");
        assert_eq!(u.status_line(true), "Not checked yet.");
        u.checking = true;
        assert_eq!(u.status_line(true), "Checking…");
        let failed = updates("0.1.0", Some(Outcome::Failed { reason: "no release is published yet".into() }));
        assert!(failed.status_line(true).ends_with("failed: no release is published yet"), "{}", failed.status_line(true));
    }

    struct Holder(Updates);

    fn home_with_a_failed_apply() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        supraman_core::Settings::update(home.path(), |s| s.updates.check = false).unwrap();
        let dir = updates::version_dir(home.path(), "999.0.0");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(updates::APPLY_LOG), "t apply a over b\nt failed: supraman.exe is locked\n").unwrap();
        home
    }

    #[gpui::test]
    fn a_failed_apply_is_read_off_the_constructing_thread_and_shown(cx: &mut gpui::TestAppContext) {
        let home = home_with_a_failed_apply();
        let at = home.path().to_path_buf();
        let holder = cx.new(|cx| Holder(Updates::start(Some(at), |h: &mut Holder| &mut h.0, cx)));
        assert_eq!(holder.read_with(cx, |h, _| h.0.stage.clone()), Stage::Idle, "start reads nothing itself");
        cx.run_until_parked();
        let stage = holder.read_with(cx, |h, _| h.0.stage.clone());
        assert_eq!(stage, Stage::Failed("The update to 999.0.0 did not apply: supraman.exe is locked".into()));
    }

    #[gpui::test]
    fn a_download_begun_before_the_read_lands_wins(cx: &mut gpui::TestAppContext) {
        let home = home_with_a_failed_apply();
        let at = home.path().to_path_buf();
        let holder = cx.new(|cx| Holder(Updates::start(Some(at), |h: &mut Holder| &mut h.0, cx)));
        holder.update(cx, |h, _| h.0.stage = Stage::Downloading { done: 0, total: 9 });
        cx.run_until_parked();
        assert_eq!(holder.read_with(cx, |h, _| h.0.stage.clone()), Stage::Downloading { done: 0, total: 9 });
    }

    #[test]
    fn the_kept_check_and_dismissal_land_under_what_came_first() {
        let mut u = updates("0.1.0", None);
        u.stored(Some(Checked { at_ms: 0, outcome: Outcome::Available(available("0.2.0")) }), None);
        assert_eq!(u.offered().map(Available::version), Some("0.2.0"), "the kept check shows the banner");

        let mut u = updates("0.1.0", Some(Outcome::UpToDate));
        u.dismissed = Version::parse("0.3.0").ok();
        u.stored(Some(Checked { at_ms: 0, outcome: Outcome::Available(available("0.2.0")) }), Version::parse("0.1.5").ok());
        assert!(matches!(u.last.as_ref().map(|c| &c.outcome), Some(Outcome::UpToDate)), "a check that landed first stays");
        assert_eq!(u.dismissed, Version::parse("0.3.0").ok(), "a Dismiss made before the read stays");

        let mut u = updates("0.1.0", None);
        u.stored(None, Version::parse("0.2.0").ok());
        assert_eq!(u.dismissed, Version::parse("0.2.0").ok());
    }

    const NEXT: &str = "99.0.0";

    fn of(h: &mut Holder) -> &mut Updates {
        &mut h.0
    }

    fn release_zip(version: &str) -> Vec<u8> {
        use std::io::Write as _;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [("Supraman/VERSION", format!("version {version}\n").into_bytes()), ("Supraman/sm.exe", vec![7u8; 4096])] {
            w.start_file(name, options).unwrap();
            w.write_all(&bytes).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// Release [`NEXT`] on a fake, and an `Updates` over `home` checking it as 0.1.0 into `install`.
    fn started(home: &Path, install: &Path, cx: &mut gpui::TestAppContext) -> (supraman_workman::fake::FakeWorkman, gpui::Entity<Holder>) {
        let key = supraman_core::update::SigningKey::from_bytes(&[3; 32]);
        let fake = supraman_workman::fake::FakeWorkman::start(Vec::new());
        fake.serve_release(NEXT, &release_zip(NEXT), &key);
        let at = home.to_path_buf();
        let holder = cx.new(|cx| Holder(Updates::start(Some(at), of, cx)));
        let (api, install) = (fake.base().to_string(), install.to_path_buf());
        holder.update(cx, |h, _| {
            *h.0.source.lock().unwrap() = Source { api, repo: updates::REPO.into(), keys: Ok(vec![key.verifying_key()]), running: Version::new(0, 1, 0) };
            h.0.target.install = install;
        });
        (fake, holder)
    }

    fn installed() -> tempfile::TempDir {
        let install = tempfile::tempdir().unwrap();
        std::fs::write(install.path().join(install::VERSION), "version 0.1.0\n").unwrap();
        install
    }

    fn zips(fake: &supraman_workman::fake::FakeWorkman) -> usize {
        fake.seen().iter().filter(|s| s.target == supraman_workman::fake::RELEASE_ZIP).count()
    }

    #[gpui::test]
    fn a_release_found_is_ready_without_a_click_and_update_requests_nothing(cx: &mut gpui::TestAppContext) {
        let (home, install) = (tempfile::tempdir().unwrap(), installed());
        let (fake, holder) = started(home.path(), install.path(), cx);
        cx.run_until_parked();
        let stage = holder.read_with(cx, |h, _| h.0.stage.clone());
        let Stage::Ready(ready) = stage else { panic!("{stage:?}") };
        assert_eq!(ready.version(), NEXT);
        assert!(ready.dir.join(updates::READY_FILE).is_file());
        holder.read_with(cx, |h, _| {
            assert_eq!(h.0.status_line(true), format!("Update ready: Supraman {NEXT}"));
            assert_eq!(h.0.headline(NEXT), format!("Update ready: Supraman {NEXT}"));
            assert_eq!(h.0.stage_line(), None);
        });
        assert_eq!(zips(&fake), 1);

        holder.update(cx, |h, _| h.0.check_now());
        cx.run_until_parked();
        assert_eq!(zips(&fake), 1, "a second check of the ready release downloads nothing");

        let before = fake.seen().len();
        let home_at = home.path().to_path_buf();
        let job = holder.update(cx, |h, cx| {
            let available = h.0.offered().cloned().unwrap();
            Updates::prepare(of, h, home_at, available, false, cx)
        });
        cx.run_until_parked();
        assert_eq!(job.now_or_never(), Some(Some(Ok(ready))), "Update takes the ready release as it is");
        assert_eq!(fake.seen().len(), before, "Update on a ready release sends no request");
    }

    #[gpui::test]
    fn nothing_is_prepared_unasked_in_a_build_without_version(cx: &mut gpui::TestAppContext) {
        let (home, dev) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (fake, holder) = started(home.path(), dev.path(), cx);
        cx.run_until_parked();
        assert_eq!(holder.read_with(cx, |h, _| (h.0.stage.clone(), h.0.offered().map(|a| a.version().to_string()))), (Stage::Idle, Some(NEXT.into())));
        assert_eq!(zips(&fake), 0);
        assert!(!updates::version_dir(home.path(), NEXT).exists());
    }

    #[test]
    fn only_the_installed_app_with_checks_on_applies_at_start() {
        assert_eq!(may_apply(true, true, true), Ok(()));
        assert_eq!(may_apply(false, true, true), Err(Skip::NotTheApp), "a selftest mode or a second instance");
        assert_eq!(may_apply(true, false, true), Err(Skip::NotInstalled), "a dev build");
        assert_eq!(may_apply(true, true, false), Err(Skip::CheckOff));
    }

    #[test]
    fn a_newer_ready_version_is_applied_unless_it_failed_or_was_dismissed() {
        let v = |s: &str| Version::parse(s).unwrap();
        let (running, ready) = (v("0.1.0"), v("0.2.0"));
        assert_eq!(wanted(&running, Some(&ready), None, None), Ok(()));
        assert_eq!(wanted(&running, Some(&ready), Some(&v("0.1.5")), Some(&v("0.1.9"))), Ok(()), "an older failure or dismissal");
        assert_eq!(wanted(&running, None, None, None), Err(Skip::NoneReady));
        assert_eq!(wanted(&ready, Some(&ready), None, None), Err(Skip::NotNewer));
        assert_eq!(wanted(&running, Some(&ready), Some(&ready), None), Err(Skip::Failed), "the loop guard");
        assert_eq!(wanted(&running, Some(&ready), None, Some(&ready)), Err(Skip::Dismissed));
        assert_eq!(wanted(&running, Some(&ready), None, Some(&v("0.3.0"))), Err(Skip::Dismissed));
    }

    /// A home holding release [`NEXT`] ready, the source that verifies it and a target over `install`.
    fn ready_at_start(home: &Path, install: &Path, cx: &mut gpui::TestAppContext) -> (Source, Target, Ready) {
        let (_fake, holder) = started(home, install, cx);
        cx.run_until_parked();
        let (stage, source) = holder.read_with(cx, |h, _| (h.0.stage.clone(), h.0.source.lock().unwrap().clone()));
        let Stage::Ready(ready) = stage else { panic!("{stage:?}") };
        let target = Target { install: install.to_path_buf(), wait_pid: None, quit: false, restart_args: Vec::new() };
        (source, target, ready)
    }

    #[gpui::test]
    fn at_start_a_ready_release_goes_to_its_helper_and_nothing_else_does(cx: &mut gpui::TestAppContext) {
        let (home, install) = (tempfile::tempdir().unwrap(), installed());
        let (source, target, ready) = ready_at_start(home.path(), install.path(), cx);
        assert_eq!(apply_at_start(false, home.path(), &source, &target), Err(Skip::NotTheApp));
        let dev = Target { install: home.path().join("dev"), ..target.clone() };
        assert_eq!(apply_at_start(true, home.path(), &source, &dev), Err(Skip::NotInstalled));
        assert!(ready.dir.join(updates::READY_FILE).is_file(), "a declined start touches nothing");
        assert_eq!(apply_at_start(true, home.path(), &source, &target), Err(Skip::NotStarted), "the test release's sm-update.exe is no program");

        std::fs::write(ready.dir.join(updates::APPLY_LOG), "t apply a over b\nt failed: supraman.exe is locked\n").unwrap();
        assert_eq!(apply_at_start(true, home.path(), &source, &target), Err(Skip::Failed));
        std::fs::remove_file(ready.dir.join(updates::APPLY_LOG)).unwrap();

        updates::dismiss(home.path(), NEXT).unwrap();
        assert_eq!(apply_at_start(true, home.path(), &source, &target), Err(Skip::Dismissed));
    }

    #[gpui::test]
    fn at_start_a_ready_release_whose_files_changed_is_not_applied(cx: &mut gpui::TestAppContext) {
        let (home, install) = (tempfile::tempdir().unwrap(), installed());
        let (source, target, ready) = ready_at_start(home.path(), install.path(), cx);
        std::fs::write(ready.release.join("VERSION"), "version 66.6.6\n").unwrap();
        assert_eq!(apply_at_start(true, home.path(), &source, &target), Err(Skip::NoneReady));
        assert!(!ready.dir.join(updates::READY_FILE).exists());
    }

    #[gpui::test]
    fn one_prepare_runs_at_a_time_and_update_joins_it(cx: &mut gpui::TestAppContext) {
        let (home, install) = (tempfile::tempdir().unwrap(), installed());
        supraman_core::Settings::update(home.path(), |s| s.updates.download = false).unwrap();
        let (fake, holder) = started(home.path(), install.path(), cx);
        cx.run_until_parked();
        assert_eq!((holder.read_with(cx, |h, _| h.0.stage.clone()), zips(&fake)), (Stage::Idle, 0), "download off waits for Update");

        let at = home.path().to_path_buf();
        let (first, second) = holder.update(cx, |h, cx| {
            let available = h.0.offered().cloned().unwrap();
            let first = Updates::prepare(of, h, at.clone(), available.clone(), false, cx);
            Updates::prepare_unasked(of, h, at.clone(), cx);
            (first, Updates::prepare(of, h, at, available, false, cx))
        });
        assert!(first.ptr_eq(&second), "Update joins the running prepare");
        cx.run_until_parked();
        assert_eq!(zips(&fake), 1);
        assert!(matches!(first.now_or_never(), Some(Some(Ok(_)))));
        assert!(holder.read_with(cx, |h, _| h.0.job.is_none()));
    }
}
