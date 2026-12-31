//! `--mcp-config` without `--strict-mcp-config` deliberately overrides the user-scope registration named `supraman_claude::MCP_SERVER` (LEARNINGS mint/7).
//! A minted token's name is its credential's and cannot be renamed; see Skills `docs/workstate/11-sessions.md`, resolution order (a).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use supraman_core::home::home_env;
use supraman_core::platform::shell::launch::{encoded_command, runner};
use supraman_core::platform::shell::quote;
use supraman_core::paths::folder_name;
use supraman_core::folders::{Entries, Shown};
use supraman_supervisor::{Bearer, HAND_ROLE, HttpMinter, Keeper, LaunchConfig, MintError, MintRepo, MintRequest, Minted, MintedSession, MintedSessions, Minter, former_holder, git_repo, launched_by, mint_as};

/// [`supraman_supervisor::bearer`]: the sign-in's MCP URL and access token, `None` while signed out.
type SignIn = Result<Option<(String, String)>, String>;
use supraman_workman::Auth;

pub const EXTERNAL_ROLE: &str = "hand";
pub const ROLE: &str = "orchestrator";
const MAX_NAME: usize = 64;
/// Fresh names tried after a refused one, before the tab runs without a token.
const FRESH_TRIES: usize = 3;
const HAND_LAUNCHER: &str = "hand";
/// Quoted for a pwsh '…' string.
const STALE: &str = "This tab''s Workman token was revoked when its claude exited; starting plain claude. Open a new + session for a fresh token.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    Plain,
    /// `name` keys the file and `hands.json`; `session` is the Workman session's name.
    Minted { name: String, session: String, config: PathBuf, notice: Option<String>, new_session: Option<String> },
    /// No token of its own (signed out, or the mint failed, said in `notice`): its helper prints the placeholder until [`mint_helped`].
    Helped { name: String, config: PathBuf, notice: Option<String>, new_session: Option<String> },
    Unminted(String),
}

impl Launch {
    /// What keys its token or config in [`Hands`].
    pub fn name(&self) -> Option<&str> {
        match self {
            Launch::Minted { name, .. } | Launch::Helped { name, .. } => Some(name),
            Launch::Plain | Launch::Unminted(_) => None,
        }
    }

    #[cfg(test)]
    pub fn script(&self) -> String {
        self.script_with("claude", &Extras::default())
    }

    /// It deletes the config file once claude exits, however it exits, which is how [`Hands::ended`] sees it.
    pub fn script_with(&self, claude: &str, extras: &Extras) -> String {
        let mut flags: Vec<String> = extras.args.iter().map(|a| quote(a)).collect();
        let mut on_path = extras.path.as_ref().map(|d| format!("$env:Path = {} + $env:Path; ", quote(&format!("{};", d.display())))).unwrap_or_default();
        if let Some(file) = &extras.prompt {
            let file = quote(&file.to_string_lossy());
            on_path = format!("$supramanPrompt = [IO.File]::ReadAllText({file}); Remove-Item -LiteralPath {file} -ErrorAction SilentlyContinue; {on_path}");
            flags.extend(["'--'".into(), "$supramanPrompt".into()]);
        }
        let run = |head: Vec<String>| {
            let argv: Vec<String> = head.into_iter().chain(flags.iter().cloned()).collect();
            if argv.is_empty() { claude.to_string() } else { format!("supramanClaude @({})", argv.join(", ")) }
        };
        let script = match self {
            Launch::Minted { config, .. } | Launch::Helped { config, .. } => {
                let new_session = match self {
                    Launch::Minted { new_session, .. } | Launch::Helped { new_session, .. } => new_session.as_ref(),
                    _ => None,
                };
                let path = quote(&config.to_string_lossy());
                let mut head: Vec<String> = new_session.iter().flat_map(|id| ["'--session-id'".into(), quote(id)]).collect();
                head.extend(["'--mcp-config'".into(), path.clone()]);
                format!(
                    "{on_path}if (Test-Path -LiteralPath {path}) {{ try {{ {} }} finally {{ Remove-Item -LiteralPath {path} -ErrorAction SilentlyContinue }} }} else {{ Write-Host '{STALE}'; {} }}",
                    run(head),
                    run(Vec::new())
                )
            }
            Launch::Plain | Launch::Unminted(_) => format!("{on_path}{}", run(Vec::new())),
        };
        let passes_args = !flags.is_empty() || matches!(self, Launch::Minted { .. } | Launch::Helped { .. });
        if passes_args { format!("{}{script}", runner(claude)) } else { script }
    }

    #[cfg(test)]
    pub fn shell_args(&self) -> [String; 3] {
        self.shell_args_with("claude", &Extras::default())
    }

    pub fn shell_args_with(&self, claude: &str, extras: &Extras) -> [String; 3] {
        ["-NoExit".into(), "-EncodedCommand".into(), encoded_command(&self.script_with(claude, extras))]
    }
}

/// `env` goes on the PTY, not into `--settings`: LEARNINGS sched2/1.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extras {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub path: Option<PathBuf>,
    /// claude's first prompt, read and deleted by the script so it arrives as one argument (LEARNINGS sched2/6).
    pub prompt: Option<PathBuf>,
}

/// `name` is the session's `SUPRAMAN_SESSION`, `SUPRAMAN_REPO` the folder it shows under; a cwd under no listed
/// folder gets the home and no role.
pub fn extras(config: &LaunchConfig, entries: &Entries, shown: &Shown, cwd: &Path, name: &str, sm_dir: Option<&Path>) -> Extras {
    let folder = supraman_claude::holding(cwd, entries, shown, supraman_claude::main_repo);
    let env = match (folder, &config.supraman_home) {
        (Some(at), _) => config.session_env(name, HAND_ROLE, Some(&folder_name(&at.folder)), &[]),
        (None, Some(home)) => home_env(home).map(|(k, v)| (k.to_string(), v)).into(),
        (None, None) => Vec::new(),
    };
    Extras { args: config.interactive_args(), env, path: sm_dir.map(Path::to_path_buf), prompt: None }
}

/// What a [+] tab's [`Extras`] are built from, taken on the UI thread.
pub struct ExtrasFrom {
    pub home: Option<PathBuf>,
    pub plugin_dir: PathBuf,
    pub entries: Entries,
    pub shown: Shown,
}

impl ExtrasFrom {
    /// Blocks: looks for `sm.exe`.
    pub fn extras_with(&self, config: &LaunchConfig, cwd: &Path, own: Option<&str>, launch: &Launch) -> Extras {
        let name = match launch {
            Launch::Minted { session, .. } => session.clone(),
            _ => own.map(str::to_string).unwrap_or_else(|| plain_name(cwd)),
        };
        extras(config, &self.entries, &self.shown, cwd, &name, supraman_core::install::sm_dir().as_deref())
    }

    /// Blocks: reads `settings.toml`.
    pub fn config(&self) -> LaunchConfig {
        let settings = self.home.as_deref().and_then(|h| supraman_core::Settings::load(h).ok()).unwrap_or_default();
        crate::upkeep::launch_config(self.home.clone(), Some(&self.plugin_dir), &settings)
    }
}

/// A [+] tab's `claude --bg` ([`LaunchConfig::hand_spec`]): what [`Launch::script_with`] passes a PTY claude, its
/// [`Extras`]' env in `--settings`; `resumes` a claude session moved into the host, `first` its prompt and mode.
pub fn hosted_spec(config: &LaunchConfig, launch: &Launch, cwd: &Path, extras: &Extras, resumes: Option<&str>, first: Option<(String, &str)>) -> supraman_claude::LaunchSpec {
    let (name, file) = match launch {
        Launch::Minted { session: name, config, .. } | Launch::Helped { name, config, .. } => (name.clone(), Some(config.as_path())),
        Launch::Plain | Launch::Unminted(_) => (plain_name(cwd), None),
    };
    let mut spec = config.hand_spec(&name, cwd, extras.env.clone(), file);
    spec.resume = resumes.map(str::to_string);
    if let Some((prompt, mode)) = first {
        spec.prompt = prompt;
        spec.permission_mode = mode.to_string();
    }
    spec
}

/// `hand-<folder>`: the session name of a [+] session without a token of its own.
pub fn plain_name(cwd: &Path) -> String {
    format!("hand-{}", folder_slug(cwd))
}

fn folder_slug(cwd: &Path) -> String {
    let folder = supraman_core::slugify(&cwd.file_name().map(|f| f.to_string_lossy()).unwrap_or_default());
    if folder.is_empty() { "session".to_string() } else { folder }
}

pub struct Hands {
    home: PathBuf,
    auth: Arc<Auth>,
    minter: Arc<dyn Minter + Send + Sync>,
    repo_of: fn(&Path) -> Option<MintRepo>,
    minted: MintedSessions,
    sessions: std::collections::HashMap<String, String>,
    /// Names a launch holds while its mint runs outside the lock, with their Workman session names.
    picked: std::collections::HashMap<String, String>,
    /// [`Launch::Helped`] tabs by name, held while their config exists.
    helped: std::collections::HashMap<String, HelpedTab>,
    /// Servers of released tokens that were not revoked here: their grants go ([`Self::take_left`]).
    left: Vec<String>,
    /// Where `continued-in` chains and claude's live sessions are read; without it a session is its own newest.
    claude_dir: Option<PathBuf>,
    /// Names whose token a continuation of their claude session holds: never revoked here, they lapse unused.
    carried: std::collections::HashSet<String>,
    /// Names whose revoke runs outside the lock ([`Taken`]): their record stays until it ends, and no launch or release takes them.
    ending: std::collections::HashSet<String>,
    /// `sm.exe` and the store a hand's token is kept in: its config's `headersHelper` prints it at each connect.
    helper: (PathBuf, Arc<dyn supraman_core::secret::SecretStore>),
    /// Names whose claude runs in claude's background host ([`crate::hosted`]): no close, quit or start releases them.
    hosted: std::collections::HashSet<String>,
}

pub fn restart_notice(n: usize, to: &str) -> Option<String> {
    (n > 0).then(|| {
        let (tabs, them) = if n == 1 { ("tab", "it") } else { ("tabs", "them") };
        format!("{n} open claude {tabs} still use another Workman server: restart {them} to use {to}.")
    })
}

/// It goes on revoking after `within` until the process ends; what it does not reach stays in `hands.json`.
pub fn release_all_within(hands: Arc<Mutex<Hands>>, within: Duration) -> Option<Vec<String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(release_with(|| locked(&hands), Hands::released_all)));
    rx.recv_timeout(within).ok()
}

fn locked(hands: &Mutex<Hands>) -> std::sync::MutexGuard<'_, Hands> {
    hands.lock().unwrap_or_else(|e| e.into_inner())
}

/// No Workman call runs under the lock: the sign-in's bearer is read before it, the mint and any revoke after it; `claude_session` is its full uuid, anything else is not sent.
pub fn launch_locked(hands: &Mutex<Hands>, cwd: &Path, own: Option<&str>, claude_session: Option<&str>) -> Launch {
    launch_with(|| locked(hands), cwd, own, claude_session)
}

fn launch_with<G: std::ops::DerefMut<Target = Hands>>(lock: impl Fn() -> G, cwd: &Path, own: Option<&str>, claude_session: Option<&str>) -> Launch {
    let auth = lock().auth.clone();
    let signed_in = supraman_supervisor::bearer(&auth);
    let picked = lock().pick(cwd, own, claude_session, signed_in);
    match picked {
        Ok(pending) => mint_picked(&lock, pending),
        Err(launch) => launch,
    }
}

/// The one mint of a [+] tab, a launch's or a [`mint_helped`] one's: the lock is held only around the mint.
fn mint_picked<G: std::ops::DerefMut<Target = Hands>>(lock: &impl Fn() -> G, mut pending: Pending) -> Launch {
    let (cwd, keep) = (PathBuf::from(&pending.request.cwd), pending.keep_name);
    let minted = pending.mint(|wanted, tried, held| lock().next_fresh(&cwd, wanted, tried, held, keep));
    let (launch, released) = lock().finish(pending, minted);
    let unsaved = revoke_released(lock, released.taken);
    match launch {
        Launch::Unminted(why) if !unsaved.is_empty() => Launch::Unminted(std::iter::once(why).filter(|w| !w.is_empty()).chain(unsaved).collect::<Vec<_>>().join("; ")),
        launch => launch,
    }
}

/// `name`'s release ([`Hands::released`]), its revoke run once the lock is released.
pub fn release(hands: &Mutex<Hands>, name: &str) -> Option<String> {
    let notices = release_with(|| locked(hands), |h| h.released(name));
    (!notices.is_empty()).then(|| notices.join("; "))
}

pub fn release_session(hands: &Mutex<Hands>, claude_session_id: &str) -> Vec<String> {
    release_with(|| locked(hands), |h| h.released_session(claude_session_id))
}

pub fn release_last_run(hands: &Mutex<Hands>) -> Vec<String> {
    release_with(|| locked(hands), Hands::released_last_run)
}

fn release_with<G: std::ops::DerefMut<Target = Hands>>(lock: impl Fn() -> G, take: impl FnOnce(&mut Hands) -> Released) -> Vec<String> {
    let Released { mut notices, taken } = take(&mut lock());
    notices.extend(revoke_released(&lock, taken));
    notices
}

/// [`supraman_supervisor::revoke`] of each record taken under the lock, with a bearer read outside it; then the record goes from `hands.json`,
/// so one a Quit does not reach is revoked at the next start. What failed to save.
fn revoke_released<G: std::ops::DerefMut<Target = Hands>>(lock: &impl Fn() -> G, taken: Vec<Taken>) -> Vec<String> {
    let mut unsaved = Vec::new();
    for t in taken {
        let bearer = Bearer::of(supraman_supervisor::bearer(&t.auth));
        let done = supraman_supervisor::revoke(&t.keeper, &*t.minter, &bearer, &t.name, &t.m);
        for notice in done.notices {
            log::warn!("{notice}");
        }
        let mut hands = lock();
        hands.ending.remove(&t.name);
        hands.minted.remove(&t.name);
        if let Some(other) = done.left
            && !hands.left.contains(&other)
        {
            hands.left.push(other);
        }
        unsaved.extend(hands.save());
    }
    unsaved
}

/// [`Keeper::gone`] of the [+] tabs' records, read and taken out under the lock, judged and forgotten outside it; what failed.
pub fn end_lapsed(hands: &Mutex<Hands>, absent: &mut supraman_supervisor::Absent, observed: &[supraman_claude::Session], now: supraman_supervisor::Millis) -> Vec<String> {
    let (keeper, bound) = locked(hands).bound();
    let gone = keeper.gone(absent, &bound, observed, now);
    let mut failed = gone.notices;
    if gone.lapsed.is_empty() {
        return failed;
    }
    let (taken, unsaved) = locked(hands).take_lapsed(&gone.lapsed);
    failed.extend(unsaved);
    for name in &taken {
        failed.extend(keeper.forget(name));
    }
    locked(hands).forgotten(&taken);
    failed
}

/// `name`'s claude now runs in claude's background host as `claude_session` ([`Hands::hosts`]): never released here, and
/// its Workman session bound to that claude session outside the lock; what failed.
pub fn host(hands: &Mutex<Hands>, name: &str, claude_session: &str) -> Option<String> {
    let (bind, unsaved) = locked(hands).hosts(name, claude_session);
    let (base, session_id) = bind?;
    let (auth, minter) = {
        let h = locked(hands);
        (h.auth.clone(), h.minter.clone())
    };
    let Ok(Some((_, bearer))) = supraman_supervisor::bearer(&auth) else { return unsaved };
    match minter.bind(&base, &bearer, &session_id, claude_session) {
        Ok(()) => unsaved,
        Err(e) => Some(format!("{name}'s Workman session is not bound to its claude session {claude_session}: {e}")),
    }
}

/// What a release did under the lock: its notices, and the records taken out for [`revoke_released`].
#[derive(Default)]
struct Released {
    notices: Vec<String>,
    taken: Vec<Taken>,
}

impl Released {
    fn and(mut self, other: Released) -> Self {
        self.notices.extend(other.notices);
        self.taken.extend(other.taken);
        self
    }
}

/// A record whose revoke runs outside the lock; it stays in `hands.json`, its name in [`Hands::ending`], until that revoke ends.
struct Taken {
    name: String,
    m: MintedSession,
    keeper: Keeper,
    minter: Arc<dyn Minter + Send + Sync>,
    auth: Arc<Auth>,
}

/// What [`mint_helped`] did: each tab now minted, by its key with its Workman session's name, and what failed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HelpedMinted {
    pub minted: Vec<(String, String)>,
    pub notices: Vec<String>,
}

/// After a sign-in, each [`Launch::Helped`] tab whose claude runs is minted in place: its helper hands claude the token at its next connect.
pub fn mint_helped(hands: &Mutex<Hands>) -> HelpedMinted {
    mint_helped_with(|| locked(hands))
}

fn mint_helped_with<G: std::ops::DerefMut<Target = Hands>>(lock: impl Fn() -> G) -> HelpedMinted {
    let mut done = HelpedMinted::default();
    let due = lock().helped_running();
    if due.is_empty() {
        return done;
    }
    let auth = lock().auth.clone();
    let signed_in = supraman_supervisor::bearer(&auth);
    for (name, tab) in due {
        let picked = lock().pick_helped(name, tab, signed_in.clone());
        let pending = match picked {
            Ok(pending) => pending,
            Err(notice) => {
                done.notices.extend(notice);
                continue;
            }
        };
        match mint_picked(&lock, pending) {
            Launch::Minted { name, session, notice, .. } => {
                done.minted.push((name, session));
                done.notices.extend(notice);
            }
            Launch::Helped { notice, .. } => done.notices.extend(notice),
            Launch::Unminted(notice) => done.notices.extend((!notice.is_empty()).then_some(notice)),
            Launch::Plain => {}
        }
    }
    done
}

/// What a [`Launch::Helped`] tab is minted from after a sign-in.
#[derive(Debug, Clone)]
struct HelpedTab {
    cwd: PathBuf,
    own: Option<String>,
    claude_session: Option<String>,
}

/// A launch between [`Hands::pick`] and [`Hands::finish`]: `name` keys the file and is held for it meanwhile.
struct Pending {
    url: String,
    base: String,
    bearer: String,
    minter: Arc<dyn Minter + Send + Sync>,
    request: MintRequest,
    /// The `launchedBy` recorded for `request.name`, which the mint moves to the current one.
    former: Option<String>,
    name: String,
    notice: Option<String>,
    new_session: Option<String>,
    claude_session: Option<String>,
    own: Option<String>,
    /// A helped tab's: its config's name stays, as its claude reads that file; a 409 changes the Workman session's only.
    keep_name: bool,
}

impl Pending {
    /// A 409 from our own former label takes the row over once ([`former_holder`]); any other 409 tries a name
    /// from `fresh` instead, up to [`FRESH_TRIES`], said in the log only.
    fn mint(&mut self, mut fresh: impl FnMut(&str, &[String], &str) -> Option<String>) -> Result<Minted, MintError> {
        let wanted = self.request.name.clone();
        let mut tried = vec![wanted.clone()];
        let mut took_over = false;
        loop {
            let minted = mint_as(&*self.minter, &self.base, &self.bearer, &self.request, self.former.as_deref());
            log::info!(
                "hand mint {} as {}: replace {}, claude session {}: {}",
                self.name,
                self.request.name,
                self.request.replace,
                self.request.claude_session_id.as_deref().unwrap_or("none"),
                minted.as_ref().map_or_else(ToString::to_string, |m| format!("Workman session {}", m.session_id))
            );
            match minted {
                Err(MintError::Refused { status: 409, reason }) => {
                    if !took_over && let Some(held) = former_holder(&reason, &self.request.launched_by) {
                        took_over = true;
                        self.request.takeover_from = Some(held);
                        self.request.replace = true;
                        self.former = None;
                        continue;
                    }
                    let next = (tried.len() <= FRESH_TRIES).then(|| fresh(&wanted, &tried, &self.name)).flatten();
                    let Some(next) = next else {
                        return Err(MintError::Refused { status: 409, reason });
                    };
                    log::info!("hand mint {}: Workman session {next}, not {wanted}: {reason}", self.name);
                    tried.push(next.clone());
                    if !self.keep_name {
                        self.name = next.clone();
                    }
                    self.request.name = next;
                    self.request.replace = false;
                    self.request.takeover_from = None;
                    self.former = None;
                }
                other => return other,
            }
        }
    }
}

pub fn session_name(raw: &str) -> Option<String> {
    let line = supraman_ui::tabs::sanitize(raw)?;
    let cut: String = line.chars().take(MAX_NAME).collect();
    let cut = cut.trim_end().to_string();
    (!cut.is_empty()).then_some(cut)
}

impl Hands {
    pub fn path(home: &Path) -> PathBuf {
        MintedSessions::hands_path(home)
    }

    pub fn open(home: &Path) -> (Self, Option<String>) {
        let (mut hands, notice) = Self::with(home, crate::signin::auth(home), HttpMinter::default(), git_repo, supraman_core::secret::default_store(home));
        hands.claude_dir = supraman_core::paths::claude_dir();
        hands.helper.0 = supraman_core::install::sm_exe().unwrap_or_else(|_| supraman_core::hook_exe().into());
        (hands, notice)
    }

    pub fn with(
        home: &Path,
        auth: Arc<Auth>,
        minter: impl Minter + Send + Sync + 'static,
        repo_of: fn(&Path) -> Option<MintRepo>,
        store: Arc<dyn supraman_core::secret::SecretStore>,
    ) -> (Self, Option<String>) {
        let path = Self::path(home);
        let (mut minted, notice) = match MintedSessions::load(path.clone()) {
            Ok(m) => (m, None),
            Err(e) => (
                MintedSessions::empty(path.clone()),
                Some(format!("Cannot read {} ({e}): hand-session tokens minted before lapse after their idle window", path.display())),
            ),
        };
        let notice = notice.or_else(|| minted.adopt_origins(&home.join("mcp")).err().map(|e| format!("Cannot save {} ({e})", path.display())));
        let hands = Self {
            home: home.to_path_buf(),
            auth,
            minter: Arc::new(minter),
            repo_of,
            minted,
            sessions: Default::default(),
            picked: Default::default(),
            helped: Default::default(),
            left: Vec::new(),
            claude_dir: None,
            carried: Default::default(),
            ending: Default::default(),
            helper: (supraman_core::hook_exe().into(), store),
            hosted: Default::default(),
        };
        (hands, notice)
    }

    fn mcp_dir(&self) -> PathBuf {
        self.home.join("mcp")
    }

    fn config_path(&self, name: &str) -> std::io::Result<PathBuf> {
        supraman_claude::mcp_config_path(&self.mcp_dir(), name)
    }

    fn save(&self) -> Option<String> {
        let path = Self::path(&self.home);
        self.minted.save().err().map(|e| format!("Cannot save {} ({e}): a hand token minted here is not revoked if Supraman ends without Quit", path.display()))
    }

    fn next_name(&self, cwd: &Path) -> String {
        self.free_names(cwd, "").next().unwrap()
    }

    /// Names no record has and no other launch holds; `held` is the caller's own.
    fn free_names<'a>(&'a self, cwd: &Path, held: &'a str) -> impl Iterator<Item = String> + 'a {
        let folder = folder_slug(cwd);
        (1..)
            .map(move |n| format!("hand-{folder}-{n}"))
            .filter(move |n| {
                self.minted.get(n).is_none()
                    && !self.helped.contains_key(n)
                    && !self.ending.contains(n)
                    && !self.hosted.contains(n)
                    && !self.sessions.values().any(|s| s == n)
                    && (n == held || !self.picked.contains_key(n))
            })
    }

    /// A tab without a token of its own gets its helped config under a free name, never the user's `workman` entry.
    fn helped(&mut self, name: String, tab: HelpedTab, new_session: Option<String>, notice: Option<String>) -> Launch {
        match supraman_supervisor::mcp_url(&self.auth).and_then(|url| self.keeper().write_unminted(&name, &url, &[])) {
            Ok(config) => {
                self.helped.insert(name.clone(), tab);
                Launch::Helped { name, config, notice, new_session }
            }
            Err(e) => Launch::Unminted(format!("{}This claude session runs without Workman: {e}", notice.map(|n| format!("{n}; ")).unwrap_or_default())),
        }
    }

    /// The claude that last held `claude_session`'s token here has exited and no live continuation holds the token.
    fn holder_exited(&self, claude_session: Option<&str>) -> bool {
        claude_session.is_some_and(|sid| {
            self.newest(sid) == sid
                && !self.runs(sid)
                && self.minted.names().any(|n| self.minted.get(n).is_some_and(|m| m.claude_session_id.as_deref() == Some(sid)) && self.ended(n))
        })
    }

    fn newest(&self, claude_session: &str) -> String {
        match &self.claude_dir {
            Some(dir) => supraman_claude::newest_in(dir, claude_session),
            None => claude_session.to_string(),
        }
    }

    /// The claude session `name`'s token is bound to runs.
    fn holder_runs(&self, name: &str) -> bool {
        self.minted.get(name).and_then(|m| m.claude_session_id.as_deref()).is_some_and(|sid| self.runs(sid))
    }

    /// Where a hand's token is kept, and its config written: [`Self::helper`].
    fn keeper(&self) -> Keeper {
        let (sm, store) = self.helper.clone();
        Keeper::new(&self.home, &self.mcp_dir(), store).with_sm(sm)
    }

    fn write_config(&self, name: &str, url: &str, token: &str, expires_at: Option<&str>) -> std::io::Result<PathBuf> {
        self.keeper().write(name, url, token, expires_at, &[]).map_err(std::io::Error::other)
    }

    /// claude's session registry lists `claude_session` with a running pid.
    fn runs(&self, claude_session: &str) -> bool {
        self.claude_dir.as_ref().is_some_and(|dir| {
            supraman_claude::peer::live_entries(&dir.join("sessions"), &supraman_claude::peer::System)
                .iter()
                .any(|e| e.session_id.as_deref() == Some(claude_session))
        })
    }

    /// `name`'s token follows its claude session's `continued-in` chain to the newest; whether it moved.
    fn follow(&mut self, name: &str) -> bool {
        let Some(sid) = self.minted.get(name).and_then(|m| m.claude_session_id.clone()) else { return false };
        let newest = self.newest(&sid);
        if newest == sid {
            return false;
        }
        log::info!("hand {name}: claude session {sid} continues in {newest}, which holds its token");
        if let Some(m) = self.minted.get_mut(name) {
            m.claude_session_id = Some(newest);
        }
        self.carried.insert(name.to_string());
        true
    }

    fn follow_chains(&mut self) -> Option<String> {
        let names: Vec<String> = self.minted.names().cloned().collect();
        let moved = names.iter().fold(false, |moved, n| self.follow(n) | moved);
        moved.then(|| self.save()).flatten()
    }

    /// The name of a launch, held for it until [`Self::finish`], and the mint to make with `signed_in`'s bearer.
    fn pick(&mut self, cwd: &Path, own: Option<&str>, claude_session: Option<&str>, signed_in: SignIn) -> Result<Pending, Launch> {
        let dir = self.mcp_dir();
        self.helped.retain(|n, _| supraman_claude::mcp_config_path(&dir, n).is_ok_and(|p| p.exists()));
        let new_session = claude_session.is_none().then(supraman_claude::new_session_id);
        let claude_session = claude_session
            .filter(|s| supraman_claude::is_session_id(s))
            .map(str::to_string)
            .or_else(|| new_session.clone());
        let tab = HelpedTab { cwd: cwd.to_path_buf(), own: own.map(str::to_string), claude_session };
        let (url, bearer) = match signed_in {
            Ok(Some(b)) => b,
            Ok(None) => return Err(self.helped(self.next_name(cwd), tab, new_session, None)),
            Err(e) => return Err(self.helped(self.next_name(cwd), tab, new_session, Some(format!("This claude session runs without its own Workman token: {e}")))),
        };
        let notice = self.follow_chains();
        Ok(self.pending(url, bearer, tab, None, new_session, notice))
    }

    /// Each helped tab whose claude session (the newest of its chain) runs; one with none known is skipped.
    fn helped_running(&self) -> Vec<(String, HelpedTab)> {
        let mut due = Vec::new();
        for (name, tab) in &self.helped {
            let Some(sid) = tab.claude_session.as_deref() else {
                log::info!("hand {name}: no claude session is known, so the sign-in mints it no token");
                continue;
            };
            let newest = self.newest(sid);
            if self.runs(&newest) {
                due.push((name.clone(), HelpedTab { claude_session: Some(newest), ..tab.clone() }));
            }
        }
        due
    }

    /// The mint of helped tab `name`, its name held as a launch's; `Err` while it is gone or there is no sign-in.
    fn pick_helped(&mut self, name: String, tab: HelpedTab, signed_in: SignIn) -> Result<Pending, Option<String>> {
        if !self.helped.contains_key(&name) {
            return Err(None);
        }
        let (url, bearer) = match signed_in {
            Ok(Some(b)) => b,
            Ok(None) => return Err(None),
            Err(e) => return Err(Some(format!("{name} runs without its own Workman token after the sign-in: {e}"))),
        };
        let notice = self.follow_chains();
        Ok(self.pending(url, bearer, tab, Some(name), None, notice))
    }

    /// `keep` is a helped tab's name, which its mint keeps; else the next free name, or an exited holder's.
    fn pending(&mut self, url: String, bearer: String, tab: HelpedTab, keep: Option<String>, new_session: Option<String>, notice: Option<String>) -> Pending {
        let HelpedTab { cwd, own, claude_session } = tab;
        let keep_name = keep.is_some();
        let mut name = keep.unwrap_or_else(|| self.next_name(&cwd));
        let folder = cwd.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let mut request = MintRequest {
            name: own.as_deref().and_then(session_name).unwrap_or_else(|| name.clone()),
            role: ROLE.into(),
            launched_by: launched_by(HAND_LAUNCHER),
            origin: launched_by(&format!("{HAND_LAUNCHER}/{folder}")),
            cwd: cwd.to_string_lossy().into_owned(),
            external_role: EXTERNAL_ROLE.into(),
            replace: self.holder_exited(claude_session.as_deref()),
            repo: (self.repo_of)(&cwd),
            claude_session_id: claude_session.clone(),
            takeover_from: None,
        };
        // the exited holder's own name: its config and kept token are rewritten in place
        if !keep_name
            && request.replace
            && let Some(held) = self.minted.names().find(|n| !self.ending.contains(*n) && self.minted.get(n).is_some_and(|m| m.claude_session_id == claude_session) && self.ended(n))
        {
            name = held.clone();
        }
        if self.sessions.values().chain(self.picked.values()).any(|s| *s == request.name) {
            log::info!("hand {name}: Workman session {name}, not {}: another tab holds that name", request.name);
            request.name = name.clone();
        }
        self.picked.insert(name.clone(), request.name.clone());
        let former = self.minted.launched_by(&request.name).map(str::to_string);
        let base = supraman_core::url::origin(&url);
        Pending { base, url, bearer, minter: self.minter.clone(), request, former, name, notice, new_session, claude_session, own, keep_name }
    }

    /// The next free name after a 409 for the launch holding `held`, held for it (its Workman session's only while it `keep`s its name); never `wanted` or one `tried`.
    fn next_fresh(&mut self, cwd: &Path, wanted: &str, tried: &[String], held: &str, keep: bool) -> Option<String> {
        let next = self.free_names(cwd, held).find(|n| n != wanted && !tried.contains(n))?;
        if keep {
            self.picked.insert(held.to_string(), next.clone());
        } else {
            let session = self.picked.remove(held).unwrap_or_default();
            self.picked.insert(next.clone(), session);
        }
        Some(next)
    }

    fn finish(&mut self, pending: Pending, minted: Result<Minted, MintError>) -> (Launch, Released) {
        let Pending { url, base, request, name, mut notice, new_session, claude_session, own, keep_name, .. } = pending;
        self.picked.remove(&name);
        let minted = match minted {
            Ok(m) => m,
            Err(e) => {
                let name = if !keep_name && self.minted.get(&name).is_some() { self.next_name(Path::new(&request.cwd)) } else { name };
                let tab = HelpedTab { cwd: PathBuf::from(&request.cwd), own, claude_session };
                let why = format!("This claude session runs without its own Workman token: cannot mint an {ROLE} one ({e})");
                return (self.helped(name, tab, new_session, Some(why)), Released::default());
            }
        };
        let session = MintedSession { session_id: minted.session_id.clone(), role: EXTERNAL_ROLE.into(), claude_session_id: claude_session, origin: Some(base) };
        self.minted.insert_minted(&name, session, &request);
        if let Some(unsaved) = self.save() {
            notice = Some(notice.map_or(unsaved.clone(), |n| format!("{n}; {unsaved}")));
        }
        self.sessions.insert(name.clone(), request.name.clone());
        if keep_name && self.helped.remove(&name).is_none() {
            log::info!("hand {name}: its tab closed while its token was minted, so the token is revoked");
            let released = self.take(&name);
            return (Launch::Unminted(String::new()), released);
        }
        match self.write_config(&name, &url, &minted.token, minted.expires_at.as_deref()) {
            Ok(config) => (Launch::Minted { name, session: request.name, config, notice, new_session }, Released::default()),
            Err(e) => (Launch::Unminted(format!("This claude session runs without its own Workman token: cannot write its mcp config ({e})")), self.released(&name)),
        }
    }

    pub fn ended(&self, name: &str) -> bool {
        (self.minted.get(name).is_some() || self.helped.contains_key(name)) && self.config_path(name).is_ok_and(|p| !p.exists())
    }

    /// Takes `name`'s record out for its revoke unless its claude session or a continuation of it still holds it ([`Self::follow`]); a helped tab's config goes.
    fn released(&mut self, name: &str) -> Released {
        if self.ending.contains(name) {
            return Released::default();
        }
        if self.hosted.contains(name) {
            log::info!("hand {name} kept: its claude runs in claude's background host");
            self.sessions.remove(name);
            return Released::default();
        }
        if self.helped.remove(name).is_some() {
            return Released { notices: self.keeper().forget_unminted(name).into_iter().collect(), taken: Vec::new() };
        }
        if self.minted.get(name).is_some() && (self.follow(name) || self.carried.contains(name) || self.holder_runs(name)) {
            log::info!("hand {name} kept: the claude session holding its token runs");
            self.sessions.remove(name);
            return Released { notices: self.save().into_iter().collect(), taken: Vec::new() };
        }
        self.take(name)
    }

    /// `name`'s record for [`revoke_released`], its name held meanwhile.
    fn take(&mut self, name: &str) -> Released {
        let Some(m) = self.minted.get(name).cloned() else { return Released::default() };
        if !self.ending.insert(name.to_string()) {
            return Released::default();
        }
        self.sessions.remove(name);
        let taken = Taken { name: name.to_string(), m, keeper: self.keeper(), minter: self.minter.clone(), auth: self.auth.clone() };
        Released { notices: Vec::new(), taken: vec![taken] }
    }

    /// The sign-out of `origin`: each hand minted there is [`Keeper::signed_out`].
    pub fn signed_out(&mut self, origin: &str) -> Vec<String> {
        let origin = supraman_core::url::origin(origin);
        let names: Vec<String> = self.minted.names().filter(|n| self.minted.get(n).is_some_and(|m| m.origin.as_deref() == Some(origin.as_str()))).cloned().collect();
        self.keeper().signed_out(&names)
    }

    fn released_session(&mut self, claude_session_id: &str) -> Released {
        let names: Vec<String> = self
            .minted
            .names()
            .filter(|n| self.minted.get(n).is_some_and(|m| m.claude_session_id.as_deref() == Some(claude_session_id)))
            .cloned()
            .collect();
        names.iter().fold(Released::default(), |done, n| {
            self.hosted.remove(n);
            done.and(self.released(n))
        })
    }

    fn released_all(&mut self) -> Released {
        let names: Vec<String> = self.minted.names().cloned().collect();
        names.iter().fold(Released::default(), |done, n| done.and(self.released(n)))
    }

    /// At start, the last run's tokens: one a running claude (the newest of its chain) holds is kept, the rest revoked.
    fn released_last_run(&mut self) -> Released {
        let names: Vec<String> = self.minted.names().cloned().collect();
        for name in &names {
            self.follow(name);
            let holder = self.minted.get(name).and_then(|m| m.claude_session_id.clone());
            if holder.is_some_and(|sid| self.runs(&sid)) {
                self.carried.insert(name.clone());
            } else {
                self.carried.remove(name);
            }
        }
        self.released_all()
    }

    /// The last run's hosted names, before [`release_last_run`].
    pub fn set_hosted(&mut self, names: impl IntoIterator<Item = String>) {
        self.hosted.extend(names);
    }

    /// `name`'s claude runs in the host as `claude_session`: its record follows it; the Workman session to bind, if minted.
    fn hosts(&mut self, name: &str, claude_session: &str) -> (Option<(String, String)>, Option<String>) {
        self.hosted.insert(name.to_string());
        if let Some(tab) = self.helped.get_mut(name) {
            tab.claude_session = Some(claude_session.to_string());
        }
        let Some(m) = self.minted.get_mut(name) else { return (None, None) };
        m.claude_session_id = Some(claude_session.to_string());
        let bind = m.origin.clone().map(|o| (o, m.session_id.clone()));
        (bind, self.save())
    }

    pub fn elsewhere(&self, origin: &str) -> Vec<(String, Option<String>)> {
        self.minted.elsewhere(origin)
    }

    pub fn take_left(&mut self) -> Vec<String> {
        std::mem::take(&mut self.left)
    }

    /// The helped tabs' names and the hosted ones, whose token-less configs only their tab or session ends ([`Keeper::sweep_unminted`]).
    pub fn held(&self) -> Vec<String> {
        self.helped.keys().chain(&self.hosted).cloned().collect::<std::collections::BTreeSet<_>>().into_iter().collect()
    }

    /// Each record's (name, claude session id), with the keeper that reads their transcripts, for [`Keeper::gone`] outside the lock.
    fn bound(&self) -> (Keeper, Vec<(String, String)>) {
        (self.keeper().with_claude_dir(self.claude_dir.clone()), self.minted.bound())
    }

    /// Takes out each lapsed record still bound to the same claude session ([`supraman_supervisor::Gone::lapsed`]), its name held
    /// until [`Self::forgotten`]; no revoke. The names taken, and what failed.
    fn take_lapsed(&mut self, lapsed: &[(String, String)]) -> (Vec<String>, Vec<String>) {
        let mut taken = Vec::new();
        for (name, sid) in lapsed {
            if self.ending.contains(name) || self.minted.get(name).and_then(|m| m.claude_session_id.as_deref()) != Some(sid.as_str()) {
                continue;
            }
            log::info!("hand {name}: its claude session {sid} stayed unlisted until its Workman token lapsed, so its record goes");
            self.minted.remove(name);
            self.sessions.remove(name);
            self.carried.remove(name);
            self.ending.insert(name.clone());
            taken.push(name.clone());
        }
        let failed = if taken.is_empty() { Vec::new() } else { self.save().into_iter().collect() };
        (taken, failed)
    }

    /// `names`' configs and kept tokens are gone: they are free again.
    fn forgotten(&mut self, names: &[String]) {
        for name in names {
            self.ending.remove(name);
        }
    }

    #[cfg(test)]
    fn names(&self) -> Vec<String> {
        self.minted.names().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use supraman_workman::fake::{Answer, FakeAuth, FakeSessions, FakeWorkman};

    use super::*;

    impl Hands {
        fn launch(&mut self, cwd: &Path, own: Option<&str>) -> Launch {
            self.launch_for(cwd, own, None)
        }

        fn launch_for(&mut self, cwd: &Path, own: Option<&str>, claude_session: Option<&str>) -> Launch {
            let hands = std::cell::RefCell::new(self);
            launch_with(|| std::cell::RefMut::map(hands.borrow_mut(), |h| &mut **h), cwd, own, claude_session)
        }

        fn released_here(&mut self, take: impl FnOnce(&mut Hands) -> Released) -> Vec<String> {
            let hands = std::cell::RefCell::new(self);
            release_with(|| std::cell::RefMut::map(hands.borrow_mut(), |h| &mut **h), take)
        }

        fn release(&mut self, name: &str) -> Option<String> {
            let notices = self.released_here(|h| h.released(name));
            (!notices.is_empty()).then(|| notices.join("; "))
        }

        fn release_session(&mut self, claude_session_id: &str) -> Vec<String> {
            self.released_here(|h| h.released_session(claude_session_id))
        }

        fn release_all(&mut self) -> Vec<String> {
            self.released_here(Hands::released_all)
        }

        fn release_last_run(&mut self) -> Vec<String> {
            self.released_here(Hands::released_last_run)
        }
    }

    const WAIT: std::time::Duration = std::time::Duration::from_secs(10);
    const MINTS: usize = 12;

    /// The fake's requests past its OAuth server, one at a time as they arrive: (request line, Authorization, body).
    struct Requests {
        fake: FakeWorkman,
        taken: Cell<usize>,
    }

    impl Requests {
        fn recv_timeout(&self, timeout: std::time::Duration) -> Result<(String, String, String), ()> {
            let api = |seen: &[supraman_workman::fake::Seen]| -> Vec<supraman_workman::fake::Seen> {
                seen.iter().filter(|s| !s.target.starts_with("/connect/") && !s.target.starts_with("/.well-known/")).cloned().collect()
            };
            let taken = self.taken.get();
            let s = api(&self.fake.seen_when(timeout, |seen| api(seen).len() > taken)).into_iter().nth(taken).ok_or(())?;
            self.taken.set(taken + 1);
            Ok((format!("{} {} HTTP/1.1", s.method, s.target), s.authorization.unwrap_or_default(), s.body))
        }

        fn try_recv(&self) -> Result<(String, String, String), ()> {
            self.recv_timeout(std::time::Duration::ZERO)
        }
    }

    /// Each `POST` takes the next of `mints`, then mints `h<n>` with `wss_fake<n>`, n counting every `POST`.
    fn fake_workman(mints: Vec<(u16, &'static str)>) -> (String, Requests, Arc<FakeAuth>) {
        let ids = 1..=mints.len() + MINTS;
        let fake = FakeWorkman::start(ids.clone().map(|n| (format!("DELETE /api/agent-sessions/h{n}"), Answer::status(204, ""))).collect());
        let queued = mints.iter().map(|(status, body)| Answer::status(*status, *body));
        let minted = ids.skip(mints.len()).map(|n| Answer::status(201, format!(r#"{{"sessionId":"h{n}","token":"wss_fake{n}"}}"#)));
        for answer in queued.chain(minted) {
            fake.queue("POST /api/agent-sessions", answer);
        }
        let oauth = fake.enable_oauth();
        (fake.base().to_string(), Requests { fake, taken: Cell::new(0) }, oauth)
    }

    fn memory() -> Arc<dyn supraman_core::secret::SecretStore> {
        Arc::new(supraman_core::secret::MemoryStore::default())
    }

    fn a_repo(cwd: &Path) -> Option<MintRepo> {
        cwd.ends_with("alpha").then(|| MintRepo {
            root: "C:/demo/alpha".into(),
            remote: Some("https://example.invalid/demo/alpha.git".into()),
        })
    }

    fn home_with(dir: &Path, url: Option<&str>) -> (PathBuf, Arc<Auth>) {
        let home = dir.join("home");
        match url {
            Some(url) => {
                let auth = crate::test_auth::signed_in(&home, url);
                (home, auth)
            }
            None => {
                let server_json = crate::test_auth::server_json(&home, &supraman_workman::closed_base());
                let auth = Arc::new(Auth::with_store(&home, Arc::new(supraman_core::secret::MemoryStore::default())).with_server_json(Some(server_json)));
                (home, auth)
            }
        }
    }

    fn oauth(auth: &str) -> bool {
        auth.starts_with("Bearer eyJ")
    }

    #[test]
    fn a_hand_tab_minted_on_another_server_is_told_to_restart_and_left_to_its_grant() {
        let dir = tempfile::tempdir().unwrap();
        let (a, seen_a, _) = fake_workman(vec![]);
        let (b, seen_b, _) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&a));
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let Launch::Minted { name, .. } = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!() };
        seen_a.recv_timeout(WAIT).unwrap();
        assert!(hands.elsewhere(&a).is_empty(), "minted there");

        crate::test_auth::server_json(&home, &b);
        auth.sign_in(&b, &supraman_workman::auth::http_browser()).unwrap();
        assert_eq!(hands.elsewhere(&b), [(name.clone(), Some(a.clone()))]);
        assert_eq!(
            restart_notice(1, &b).as_deref(),
            Some(format!("1 open claude tab still use another Workman server: restart it to use {b}.").as_str())
        );
        assert_eq!(restart_notice(0, &b), None);

        assert_eq!(hands.release(&name), None, "no notice");
        assert_eq!(hands.take_left(), [a.clone()], "A's grant revoke covers it");
        assert!(hands.take_left().is_empty());
        assert!(seen_b.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "no DELETE of A's session id on B");
        assert!(seen_a.try_recv().is_err());
    }

    #[test]
    fn a_sign_out_marks_a_hand_and_keeps_its_record_kept_token_and_config() {
        let dir = tempfile::tempdir().unwrap();
        let (a, seen, _) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&a));
        let (mut hands, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        let Launch::Minted { name, config, .. } = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!() };
        seen.recv_timeout(WAIT).unwrap();
        assert!(hands.signed_out("https://b.example").is_empty());
        assert!(!std::fs::read_to_string(home.join("supervisor").join("kept.json")).unwrap_or_default().contains("signedOut"), "another server's sign-out");
        assert!(hands.signed_out(&format!("{a}/")).is_empty());
        assert!(seen.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "no DELETE: the grant revoke took it");
        assert!(hands.minted.get(&name).is_some() && config.exists(), "its record and config stay");
        let kept = hands.helper.1.get(&supraman_claude::mcp_token_key(&name)).unwrap();
        assert_eq!(kept.as_deref(), Some("wss_fake1"), "its kept token stays for its helper");
        let marks = std::fs::read_to_string(home.join("supervisor").join("kept.json")).unwrap_or_default();
        assert!(marks.contains(r#""signedOut": true"#), "{marks}");
    }

    #[test]
    fn a_hands_file_from_before_m5_48_takes_its_config_files_origin() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join("supervisor")).unwrap();
        std::fs::write(Hands::path(&home), r#"{"hand-alpha-1":{"sessionId":"h1","role":"hand"},"hand-beta-1":{"sessionId":"h2","role":"hand"}}"#).unwrap();
        supraman_claude::write_mcp_config_helped(&home.join("mcp"), "hand-alpha-1", "http://127.0.0.1:1/mcp", "sm", &[]).unwrap();
        let (_, auth) = home_with(dir.path(), None);
        let (hands, notice) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        assert_eq!(notice, None);
        assert_eq!(hands.elsewhere("https://b.example"), [
            ("hand-alpha-1".to_string(), Some("http://127.0.0.1:1".to_string())),
            ("hand-beta-1".to_string(), None),
        ]);
        assert!(std::fs::read_to_string(Hands::path(&home)).unwrap().contains("http://127.0.0.1:1"), "saved");
    }

    #[test]
    fn hand_mint_carries_the_repo_and_none_outside_a_repo() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, notice) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        assert_eq!(notice, None);

        let launch = hands.launch(Path::new(r"C:\demo\alpha"), None);
        let Launch::Minted { name, config, new_session: Some(sid), .. } = launch.clone() else { panic!("{launch:?}") };
        assert_eq!(name, "hand-alpha-1");
        assert!(supraman_claude::is_session_id(&sid), "{sid}");
        let (line, bearer, body) = seen.recv_timeout(WAIT).unwrap();
        assert_eq!(line, "POST /api/agent-sessions HTTP/1.1");
        assert!(oauth(&bearer), "the sign-in's access token is the bearer: {bearer}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "name": "hand-alpha-1", "role": "orchestrator", "launchedBy": "supraman/hand", "origin": "supraman/hand/alpha",
                "cwd": r"C:\demo\alpha", "externalRole": "hand", "replace": false,
                "repo": { "root": "C:/demo/alpha", "remote": "https://example.invalid/demo/alpha.git" },
                "claudeSessionId": sid
            })
        );
        assert!(launch.script().contains(&format!("try {{ supramanClaude @('--session-id', '{sid}', '--mcp-config', '")), "{}", launch.script());
        assert_eq!(hands.minted.get(&name).unwrap().claude_session_id.as_deref(), Some(sid.as_str()));
        let text = std::fs::read_to_string(&config).unwrap();
        let kept = hands.helper.1.get(&supraman_claude::mcp_token_key(&name)).unwrap().unwrap_or_default();
        assert!(kept == "wss_fake1" && text.contains(&format!("{url}/mcp")), "the minted token, not the sign-in's");
        assert!(text.contains("headersHelper") && !text.contains("Bearer") && !text.contains("wss_"), "no token in the config: {text}");
        assert!(!text.contains("eyJ"));

        let Launch::Minted { name, new_session, .. } = hands.launch(Path::new(r"C:\demo"), None) else { panic!() };
        assert_eq!(name, "hand-demo-1");
        assert_ne!(new_session.as_deref(), Some(sid.as_str()), "each + gets its own uuid");
        let body: serde_json::Value = serde_json::from_str(&seen.recv_timeout(WAIT).unwrap().2).unwrap();
        assert_eq!(body.get("repo"), None, "not in a repo: no repo");
        assert_eq!(body["claudeSessionId"].as_str(), new_session.as_deref());
        let Launch::Minted { name, .. } = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!() };
        assert_eq!(name, "hand-alpha-2", "a second + in the same repo");
    }

    #[test]
    fn hand_script_carries_the_plugin_flags_after_the_token_and_sm_first_on_path() {
        let extras = Extras {
            args: vec!["--plugin-dir".into(), r"C:\fm\plugins\supraman".into(), "--allowedTools".into(), "Bash(sm:*)".into(), "Bash(C:/o'neil/sm.exe:*)".into()],
            env: vec![("SUPRAMAN_ROLE".into(), "hand".into())],
            path: Some(PathBuf::from(r"C:\Tools\supraman")),
            prompt: None,
        };
        let flags = r"'--plugin-dir', 'C:\fm\plugins\supraman', '--allowedTools', 'Bash(sm:*)', 'Bash(C:/o''neil/sm.exe:*)'";
        let on_path = r"$env:Path = 'C:\Tools\supraman;' + $env:Path; ";
        let config = PathBuf::from(r"C:\fm\mcp\workstate-hand-alpha-1.json");
        let launch = Launch::Minted { name: "hand-alpha-1".into(), session: "hand-alpha-1".into(), config, notice: None, new_session: None };
        let resume = "claude --resume 'fc7b0272-bb70-4c4d-bf95-bbf3b3bc81ff'";
        let script = launch.script_with(resume, &extras);
        assert!(script.starts_with(&format!("{}{on_path}if (Test-Path", runner(resume))), "{script}");
        assert!(runner(resume).contains(&format!("{resume} @supramanArgv")) && runner(resume).contains("@(& { $args } --resume 'fc7b0272-bb70-4c4d-bf95-bbf3b3bc81ff')"), "{script}");
        assert!(script.contains(&format!("try {{ supramanClaude @('--mcp-config', 'C:\\fm\\mcp\\workstate-hand-alpha-1.json', {flags}) }} finally")), "{script}");
        assert!(script.ends_with(&format!("; supramanClaude @({flags}) }}")), "the stale branch gets them too: {script}");
        assert_eq!(Launch::Plain.script_with("claude", &extras), format!("{}{on_path}supramanClaude @({flags})", runner("claude")));
        assert_eq!(Launch::Unminted("x".into()).script_with("claude", &extras), format!("{}{on_path}supramanClaude @({flags})", runner("claude")));
        assert!(!script.contains("SUPRAMAN_ROLE"), "the env goes on the PTY, not into the script");
    }

    #[test]
    fn a_first_prompt_is_read_from_its_file_and_passed_last_after_the_option_end() {
        let extras = Extras { args: vec!["--allowedTools".into(), "Bash(sm:*)".into(), "--permission-mode".into(), "plan".into()], prompt: Some(PathBuf::from(r"C:\fm\prompts\o'neil.txt")), ..Extras::default() };
        let read = r"$supramanPrompt = [IO.File]::ReadAllText('C:\fm\prompts\o''neil.txt'); Remove-Item -LiteralPath 'C:\fm\prompts\o''neil.txt' -ErrorAction SilentlyContinue; ";
        let flags = "'--allowedTools', 'Bash(sm:*)', '--permission-mode', 'plan', '--', $supramanPrompt";
        assert_eq!(Launch::Plain.script_with("claude", &extras), format!("{}{read}supramanClaude @({flags})", runner("claude")));
        let launch = Launch::Minted { name: "hand-a-1".into(), session: "hand-a-1".into(), config: PathBuf::from(r"C:\fm\mcp\w.json"), notice: None, new_session: None };
        let script = launch.script_with("claude", &extras);
        assert!(script.starts_with(&format!("{}{read}", runner("claude"))), "{script}");
        assert!(script.contains(&format!(r"'--mcp-config', 'C:\fm\mcp\w.json', {flags}) }} finally")), "{script}");
        assert!(script.ends_with(&format!("; supramanClaude @({flags}) }}")), "the stale branch sends it too: {script}");
    }

    #[test]
    fn extras_give_a_listed_folder_the_hand_role_and_the_shared_launch_pieces() {
        let home = PathBuf::from(r"C:\fm\home");
        let plugin = PathBuf::from(r"C:\fm\plugins\supraman");
        let config = crate::upkeep::launch_config(Some(home.clone()), Some(&plugin), &supraman_core::Settings::default());
        let ws = Entries::new(vec![supraman_core::folders::Entry::Folder(supraman_core::folders::FolderEntry::new(r"C:\demo\Alpha"))]);
        let sm = Path::new(r"C:\Tools\supraman");
        let extras = extras(&config, &ws, &Shown::new(), Path::new(r"C:\demo\Alpha"), "hand-Alpha-1", Some(sm));
        let mut want = vec!["--plugin-dir".to_string(), plugin.display().to_string(), "--allowedTools".into()];
        want.extend(supraman_core::sm_allowed_tools(&plugin));
        assert_eq!(extras.args, want);
        assert_eq!(extras.path.as_deref(), Some(sm));
        let env: std::collections::BTreeMap<&str, &str> = extras.env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(
            env,
            [
                ("SUPRAMAN_REPO", "Alpha"),
                ("SUPRAMAN_ROLE", "hand"),
                ("SUPRAMAN_SESSION", "hand-Alpha-1"),
                ("SUPRAMAN_HOME", r"C:\fm\home"),
            ]
            .into()
        );
        assert_eq!(
            config.session_env("hand-Alpha-1", HAND_ROLE, Some("Alpha"), &[]),
            extras.env,
            "the same env a scheduled run gets in its --settings"
        );

        let deeper = super::extras(&config, &ws, &Shown::new(), Path::new(r"C:\demo\Alpha\src"), "René's review", None);
        assert!(deeper.env.contains(&("SUPRAMAN_SESSION".into(), "René's review".into())) && deeper.env.contains(&("SUPRAMAN_REPO".into(), "Alpha".into())));
        assert_eq!(deeper.path, None);
        let outside = super::extras(&config, &ws, &Shown::new(), Path::new(r"C:\elsewhere"), "hand-elsewhere", None);
        assert_eq!(outside.env, home_env(&home).map(|(k, v)| (k.to_string(), v)).to_vec(), "under no listed folder: the home only, no role");
        assert_eq!(outside.args, want);
        assert_eq!(plain_name(Path::new(r"C:\demo\my repo")), "hand-my-repo");

        let mut infra = supraman_core::folders::FolderEntry::new(r"C:\demo\infra");
        infra.show_subfolders = true;
        let ops = Entries::new(vec![supraman_core::folders::Entry::Folder(infra)]);
        let shown = Shown::from([(supraman_core::paths::path_key(Path::new(r"C:\demo\infra")), vec![PathBuf::from(r"C:\demo\infra\terraform")])]);
        let child = super::extras(&config, &ops, &shown, Path::new(r"C:\demo\infra\terraform\modules"), "hand-terraform-1", None);
        assert!(child.env.contains(&("SUPRAMAN_REPO".into(), "terraform".into())), "a shown child is the session's folder: {:?}", child.env);
    }

    #[test]
    fn hand_script_passes_only_the_path_and_no_strict_flag() {
        let config = PathBuf::from(r"C:\Users\o'neil\Supraman\mcp\workstate-hand-alpha-1.json");
        let launch = Launch::Minted { name: "hand-alpha-1".into(), session: "hand-alpha-1".into(), config, notice: None, new_session: None };
        let script = launch.script();
        let path = "C:\\Users\\o''neil\\Supraman\\mcp\\workstate-hand-alpha-1.json";
        assert_eq!(
            script,
            format!(
                "{}if (Test-Path -LiteralPath '{path}') {{ try {{ supramanClaude @('--mcp-config', '{path}') }} finally {{ Remove-Item -LiteralPath '{path}' -ErrorAction SilentlyContinue }} }} else {{ Write-Host '{STALE}'; claude }}",
                runner("claude")
            )
        );
        assert!(!script.contains("--strict-mcp-config") && !script.contains("wss_"));
        assert_eq!(launch.shell_args(), ["-NoExit".to_string(), "-EncodedCommand".into(), encoded_command(&script)]);
        assert_eq!(Launch::Plain.script(), "claude", "no args: claude alone, no runner");
        let head = "claude --resume 'fc7b0272-bb70-4c4d-bf95-bbf3b3bc81ff'";
        let resume = launch.script_with(head, &Extras::default());
        assert!(resume.starts_with(&runner(head)) && runner(head).contains(&format!("{head} @supramanArgv")), "{resume}");
        assert!(resume.contains("try { supramanClaude @('--mcp-config', '"), "{resume}");
        assert!(resume.ends_with("; claude --resume 'fc7b0272-bb70-4c4d-bf95-bbf3b3bc81ff' }"), "the stale branch resumes too: {resume}");
        assert_eq!(Launch::Plain.script_with("claude --resume 'x'", &Extras::default()), "claude --resume 'x'");
        let fresh = Launch::Minted {
            name: "hand-alpha-1".into(),
            session: "hand-alpha-1".into(),
            config: PathBuf::from(r"C:\fm\mcp\workstate-hand-alpha-1.json"),
            notice: None,
            new_session: Some("aaaa0001-0000-4000-8000-000000000001".into()),
        };
        assert_eq!(
            fresh.script(),
            format!(
                "{}if (Test-Path -LiteralPath 'C:\\fm\\mcp\\workstate-hand-alpha-1.json') {{ try {{ supramanClaude @('--session-id', 'aaaa0001-0000-4000-8000-000000000001', '--mcp-config', 'C:\\fm\\mcp\\workstate-hand-alpha-1.json') }} finally {{ Remove-Item -LiteralPath 'C:\\fm\\mcp\\workstate-hand-alpha-1.json' -ErrorAction SilentlyContinue }} }} else {{ Write-Host '{STALE}'; claude }}",
                runner("claude")
            )
        );
        assert_eq!(Launch::Unminted("x".into()).script(), "claude");
        // pwsh's own documented example
        assert_eq!(encoded_command("dir \"c:\\program files\" "), "ZABpAHIAIAAiAGMAOgBcAHAAcgBvAGcAcgBhAG0AIABmAGkAbABlAHMAIgAgAA==");
    }

    #[test]
    fn hand_config_file_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let Launch::Minted { config, .. } = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!() };
        #[cfg(windows)]
        {
            let out = supraman_core::process::command("icacls").arg(&config).output().unwrap();
            let acl = String::from_utf8_lossy(&out.stdout);
            let user = supraman_core::platform::paths::user_name().unwrap();
            let aces: Vec<&str> = acl.lines().filter(|l| l.contains(":(")).collect();
            assert_eq!(aces.len(), 1, "{acl}");
            assert!(aces[0].contains(&user) && aces[0].contains("(F)") && !aces[0].contains("(I)"), "{acl}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&config).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn hand_token_is_revoked_on_exit_close_quit_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let alpha = Path::new(r"C:\demo\alpha");

        let Launch::Minted { name, config, .. } = hands.launch(alpha, None) else { panic!() };
        seen.recv_timeout(WAIT).unwrap();
        assert!(!hands.ended(&name));
        std::fs::remove_file(&config).unwrap();
        assert!(hands.ended(&name));
        assert_eq!(hands.release(&name), None);
        let (line, bearer, _) = seen.recv_timeout(WAIT).unwrap();
        assert_eq!(line, "DELETE /api/agent-sessions/h1 HTTP/1.1");
        assert!(oauth(&bearer));
        assert!(!hands.ended(&name), "forgotten");

        let Launch::Minted { name, config, .. } = hands.launch(alpha, None) else { panic!() };
        seen.recv_timeout(WAIT).unwrap();
        assert_eq!(hands.release(&name), None);
        assert_eq!(seen.recv_timeout(WAIT).unwrap().0, "DELETE /api/agent-sessions/h2 HTTP/1.1");
        assert!(!config.exists(), "close deletes the file");

        let Launch::Minted { config: c3, .. } = hands.launch(alpha, None) else { panic!() };
        let Launch::Minted { config: c4, .. } = hands.launch(Path::new(r"C:\demo"), None) else { panic!() };
        seen.recv_timeout(WAIT).unwrap();
        seen.recv_timeout(WAIT).unwrap();
        assert!(hands.release_all().is_empty());
        let mut deleted = [seen.recv_timeout(WAIT).unwrap().0, seen.recv_timeout(WAIT).unwrap().0];
        deleted.sort();
        assert_eq!(deleted, ["DELETE /api/agent-sessions/h3 HTTP/1.1", "DELETE /api/agent-sessions/h4 HTTP/1.1"]);
        assert!(!c3.exists() && !c4.exists() && hands.names().is_empty());

        let Launch::Minted { config: c5, .. } = hands.launch(alpha, None) else { panic!() };
        seen.recv_timeout(WAIT).unwrap();
        drop(hands);
        let (mut again, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        assert_eq!(again.names(), ["hand-alpha-1"]);
        assert!(again.release_all().is_empty());
        assert_eq!(seen.recv_timeout(WAIT).unwrap().0, "DELETE /api/agent-sessions/h5 HTTP/1.1");
        assert!(!c5.exists());
        let (third, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        assert!(third.names().is_empty(), "the revoke was saved");
    }

    #[test]
    fn a_hosted_hands_token_and_config_outlive_its_tab_the_quit_and_a_restart_and_go_with_its_session() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let Launch::Minted { name, config, .. } = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!() };
        seen.recv_timeout(WAIT).unwrap();
        let sid = "bbbb0001-0000-4000-8000-000000000001";
        hands.hosts(&name, sid);

        assert_eq!(hands.release(&name), None, "its tab closes");
        assert!(hands.release_all().is_empty(), "the quit");
        assert!(seen.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "no DELETE while its session runs in the host");
        assert!(config.exists() && hands.names() == [name.clone()]);
        assert!(hands.held().contains(&name), "no sweep takes its config");
        let Launch::Minted { name: next, .. } = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!() };
        assert_ne!(next, name, "its name stays taken");
        seen.recv_timeout(WAIT).unwrap();

        drop(hands);
        let (mut again, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        again.set_hosted([name.clone()]);
        assert!(again.release_last_run().iter().all(|n| !n.contains(&name)));
        let mut deleted: Vec<String> = std::iter::from_fn(|| seen.recv_timeout(std::time::Duration::from_millis(300)).ok()).map(|r| r.0).collect();
        assert!(!deleted.iter().any(|d| d.contains("/h1 ")), "the restart revokes no hosted token: {deleted:?}");
        assert!(config.exists() && again.names().contains(&name));

        assert!(again.release_session(sid).is_empty(), "its session is deleted");
        deleted.push(seen.recv_timeout(WAIT).unwrap().0);
        assert!(deleted.contains(&"DELETE /api/agent-sessions/h1 HTTP/1.1".to_string()), "{deleted:?}");
        assert!(!config.exists());
    }

    #[test]
    fn a_hosted_launch_is_a_hand_tabs_argv_in_the_host_with_its_env_in_settings() {
        let home = PathBuf::from(r"C:\fm\home");
        let plugin = PathBuf::from(r"C:\fm\plugins\supraman");
        let config = crate::upkeep::launch_config(Some(home.clone()), Some(&plugin), &supraman_core::Settings::default());
        let ws = Entries::new(vec![supraman_core::folders::Entry::Folder(supraman_core::folders::FolderEntry::new(r"C:\demo\Alpha"))]);
        let cwd = Path::new(r"C:\demo\Alpha");
        let file = PathBuf::from(r"C:\fm\mcp\workstate-hand-Alpha-1.json");
        let launch = Launch::Minted { name: "hand-Alpha-1".into(), session: "hand-Alpha-1".into(), config: file.clone(), notice: None, new_session: None };
        let extras = extras(&config, &ws, &Shown::new(), cwd, "hand-Alpha-1", supraman_core::install::exe_dir().ok().as_deref());
        let sid = "fc7b0272-bb70-4c4d-bf95-bbf3b3bc81ff";

        let new = hosted_spec(&config, &launch, cwd, &extras, None, None);
        let resumed = hosted_spec(&config, &launch, cwd, &extras, Some(sid), None);
        let argv_of = |spec: &supraman_claude::LaunchSpec| -> Vec<String> { spec.argv().iter().map(|a| a.to_string_lossy().into_owned()).collect() };
        for spec in [&new, &resumed] {
            let argv = argv_of(spec);
            assert_eq!(&argv[..3], ["--bg", "--name", "hand-Alpha-1"]);
            assert_eq!(spec.cwd, cwd);
            assert!(!argv.iter().any(|a| a == "--strict-mcp-config" || a == "--permission-mode" || a == "--"), "{argv:?}");
            let at = argv.iter().position(|a| a == "--mcp-config").unwrap();
            assert_eq!(argv[at + 1], file.display().to_string());
            for arg in &extras.args {
                assert!(argv.contains(arg), "the [+] tab's {arg} too: {argv:?}");
            }
            let at = argv.iter().position(|a| a == "--settings").unwrap();
            let settings: serde_json::Value = serde_json::from_str(&argv[at + 1]).unwrap();
            for (k, v) in &extras.env {
                assert_eq!(settings["env"][k], serde_json::Value::String(v.clone()), "{k} in --settings");
            }
            let path = settings["env"]["PATH"].as_str().unwrap();
            let sm = extras.path.as_ref().unwrap().display().to_string();
            assert!(path.starts_with(&format!("{sm};")), "sm first on its PATH as the PTY's: {path}");
        }
        assert!(!argv_of(&new).iter().any(|a| a == "--resume"));
        let argv = argv_of(&resumed);
        let at = argv.iter().position(|a| a == "--resume").unwrap();
        assert_eq!(argv[at + 1], sid, "the same claude session");

        let first = hosted_spec(&config, &launch, cwd, &extras, None, Some(("Fix the build".into(), "acceptEdits")));
        let argv = argv_of(&first);
        assert_eq!(&argv[argv.len() - 2..], ["--", "Fix the build"]);
        assert!(argv.windows(2).any(|w| w == ["--permission-mode", "acceptEdits"]));
        let plain = hosted_spec(&config, &Launch::Plain, cwd, &extras, None, None);
        assert!(!argv_of(&plain).iter().any(|a| a == "--mcp-config"), "signed out of nothing: the user's own servers");
    }

    struct SlowRevokes {
        revoke_takes: std::time::Duration,
        revoked: Arc<std::sync::atomic::AtomicUsize>,
        minted: std::sync::atomic::AtomicUsize,
    }

    impl Minter for SlowRevokes {
        fn mint(&self, _: &str, _: &str, _: &MintRequest) -> Result<supraman_supervisor::Minted, MintError> {
            let n = self.minted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(supraman_supervisor::Minted { session_id: format!("s{n}"), token: format!("wss_slow{n}"), expires_at: None })
        }

        fn bind(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), MintError> {
            Ok(())
        }

        fn revoke(&self, _: &str, _: &str, _: &str) -> Result<(), MintError> {
            std::thread::sleep(self.revoke_takes);
            self.revoked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    fn slow_hands(dir: &Path, revoke_takes: std::time::Duration) -> (PathBuf, Arc<Mutex<Hands>>, Arc<std::sync::atomic::AtomicUsize>, Arc<Auth>) {
        let (url, _seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir, Some(&url));
        let revoked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let minter = SlowRevokes { revoke_takes, revoked: revoked.clone(), minted: Default::default() };
        let (hands, _) = Hands::with(&home, auth.clone(), minter, a_repo, memory());
        (home, Arc::new(Mutex::new(hands)), revoked, auth)
    }

    #[test]
    fn quit_release_returns_by_its_deadline_and_still_revokes_a_server_that_answers() {
        let dir = tempfile::tempdir().unwrap();
        let (_, hands, revoked, _) = slow_hands(dir.path(), std::time::Duration::from_millis(10));
        for cwd in [r"C:\demo\alpha", r"C:\demo"] {
            assert!(matches!(hands.lock().unwrap().launch(Path::new(cwd), None), Launch::Minted { .. }));
        }
        assert_eq!(release_all_within(hands.clone(), WAIT), Some(Vec::new()));
        assert_eq!(revoked.load(std::sync::atomic::Ordering::SeqCst), 2, "a server that answers gets every revoke");

        let dir = tempfile::tempdir().unwrap();
        let (home, hands, revoked, auth) = slow_hands(dir.path(), std::time::Duration::from_secs(3));
        for cwd in [r"C:\demo\alpha", r"C:\demo", r"C:\x\alpha"] {
            assert!(matches!(hands.lock().unwrap().launch(Path::new(cwd), None), Launch::Minted { .. }));
        }
        let started = std::time::Instant::now();
        assert_eq!(release_all_within(hands, std::time::Duration::from_millis(300)), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        assert_eq!(revoked.load(std::sync::atomic::Ordering::SeqCst), 0);
        let (left, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        assert_eq!(left.names().len(), 3, "what quit did not reach stays for the next start");
    }

    /// Mints that wait while `held` is set; each one entering says so on `entered`.
    struct HeldMints {
        held: Arc<(Mutex<bool>, std::sync::Condvar)>,
        entered: Mutex<std::sync::mpsc::Sender<()>>,
        minted: std::sync::atomic::AtomicUsize,
    }

    impl Minter for HeldMints {
        fn mint(&self, _: &str, _: &str, _: &MintRequest) -> Result<supraman_supervisor::Minted, MintError> {
            self.entered.lock().unwrap().send(()).unwrap();
            let (held, turned) = &*self.held;
            drop(turned.wait_while(held.lock().unwrap(), |h| *h).unwrap());
            let n = self.minted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(supraman_supervisor::Minted { session_id: format!("s{n}"), token: format!("wss_held{n}"), expires_at: None })
        }

        fn bind(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), MintError> {
            Ok(())
        }

        fn revoke(&self, _: &str, _: &str, _: &str) -> Result<(), MintError> {
            Ok(())
        }
    }

    #[test]
    fn a_launch_mints_outside_the_hands_lock_and_two_at_once_take_two_names() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let held = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered, mints) = std::sync::mpsc::channel();
        let minter = HeldMints { held: held.clone(), entered: Mutex::new(entered), minted: Default::default() };
        let (hands, _) = Hands::with(&home, auth, minter, a_repo, memory());
        let hands = Arc::new(Mutex::new(hands));
        let alpha = Path::new(r"C:\demo\alpha");
        let Launch::Minted { name: first, .. } = launch_locked(&hands, alpha, None, None) else { panic!() };
        mints.recv_timeout(WAIT).unwrap();

        *held.0.lock().unwrap() = true;
        let launches: Vec<_> = (0..2)
            .map(|_| {
                let hands = hands.clone();
                std::thread::spawn(move || launch_locked(&hands, alpha, None, None))
            })
            .collect();
        for _ in 0..2 {
            mints.recv_timeout(WAIT).expect("both launches mint at once");
        }
        let mut locked = hands.try_lock().expect("no mint holds the lock");
        assert_eq!(locked.release(&first), None, "another tab's release goes through");
        drop(locked);

        *held.0.lock().unwrap() = false;
        held.1.notify_all();
        let mut names: Vec<String> = launches
            .into_iter()
            .map(|l| match l.join().unwrap() {
                Launch::Minted { name, .. } => name,
                other => panic!("{other:?}"),
            })
            .collect();
        names.sort();
        assert_eq!(names, ["hand-alpha-2", "hand-alpha-3"], "each launch held its own name");
    }

    #[test]
    fn a_hands_json_that_cannot_be_saved_is_a_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (home, hands, _, _) = slow_hands(dir.path(), std::time::Duration::ZERO);
        std::fs::create_dir_all(Hands::path(&home)).unwrap();
        let mut hands = hands.lock().unwrap();
        let Launch::Minted { name, notice, .. } = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!() };
        let notice = notice.expect("the failed save is reported");
        assert!(notice.starts_with("Cannot save ") && notice.contains("hands.json"), "{notice}");
        let released = hands.release(&name).expect("the failed save is reported");
        assert!(released.starts_with("Cannot save ") && !released.contains("Cannot revoke"), "{released}");
    }

    #[test]
    fn deleting_a_resumed_session_revokes_only_its_own_token() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let alpha = Path::new(r"C:\demo\alpha");
        let sid = "5e1f7e57-0000-4000-8000-00000000c105";
        let Launch::Minted { name, config, .. } = hands.launch_for(alpha, Some("resumed"), Some(sid)) else { panic!() };
        let Launch::Minted { name: other, .. } = hands.launch(alpha, None) else { panic!() };
        seen.recv_timeout(WAIT).unwrap();
        let other_sid = hands.minted.get(&other).unwrap().claude_session_id.clone().unwrap();
        assert_ne!(other_sid, sid);
        assert_eq!(serde_json::from_str::<serde_json::Value>(&seen.recv_timeout(WAIT).unwrap().2).unwrap()["claudeSessionId"], other_sid);
        assert!(hands.release_session("ffffffff-0000-4000-8000-000000000001").is_empty());
        assert!(seen.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "another session's delete revokes nothing");
        assert!(hands.release_session(sid).is_empty());
        assert_eq!(seen.recv_timeout(WAIT).unwrap().0, "DELETE /api/agent-sessions/h1 HTTP/1.1");
        assert!(!config.exists());
        assert_eq!(hands.names(), [other.clone()]);
        assert_ne!(name, other);
        assert!(hands.release_session(sid).is_empty(), "once");
        assert!(seen.recv_timeout(std::time::Duration::from_millis(300)).is_err());
    }

    /// `launch` is a [`Launch::Helped`] whose config names `url`, runs the helper and holds no token, with none kept.
    fn assert_helped_tab(hands: &Hands, launch: &Launch, url: &str) -> (String, Option<String>) {
        let Launch::Helped { name, config, notice, .. } = launch else { panic!("{launch:?}") };
        assert_eq!(config, &supraman_claude::mcp_config_path(&hands.mcp_dir(), name).unwrap());
        let text = std::fs::read_to_string(config).unwrap();
        let workman = &serde_json::from_str::<serde_json::Value>(&text).unwrap()["mcpServers"]["workman"];
        assert_eq!(workman["url"].as_str(), Some(url), "{text}");
        assert!(workman["headersHelper"].as_str().is_some_and(|h| h.ends_with(&format!(" mcp-header --home \"{}\" {name}", hands.home.display()))), "{text}");
        assert!(!text.contains("Bearer") && !text.contains("wss_"), "no token in the config: {text}");
        assert_eq!(hands.helper.1.get(&supraman_claude::mcp_token_key(name)).unwrap(), None, "no token kept");
        let script = launch.script();
        assert!(script.contains(&format!("'--mcp-config', {})", quote(&config.to_string_lossy()))), "{script}");
        assert!(!script.contains("--strict-mcp-config"), "the user's other servers stay: {script}");
        (name.clone(), notice.clone())
    }

    #[test]
    fn hand_signed_out_gets_its_helped_config_and_mints_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (_url, seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), None);
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let url = supraman_supervisor::mcp_url(&auth).unwrap();
        let first = hands.launch(Path::new(r"C:\demo\alpha"), None);
        assert_eq!(assert_helped_tab(&hands, &first, &url), ("hand-alpha-1".to_string(), None));
        let second = hands.launch(Path::new(r"C:\demo\alpha"), None);
        assert_eq!(assert_helped_tab(&hands, &second, &url).0, "hand-alpha-2", "a tab's config is its own");
        let Launch::Helped { config, .. } = &first else { unreachable!() };
        std::fs::remove_file(config).unwrap();
        let third = hands.launch(Path::new(r"C:\demo\alpha"), None);
        assert_eq!(assert_helped_tab(&hands, &third, &url).0, "hand-alpha-1", "an exited tab's name is free again");
        assert!(seen.recv_timeout(std::time::Duration::from_millis(200)).is_err(), "no request");
        assert!(hands.names().is_empty() && hands.release_all().is_empty());
    }

    /// `claude`'s session registry lists `sid` running as this process.
    fn registered(claude: &Path, sid: &str) {
        std::fs::create_dir_all(claude.join("sessions")).unwrap();
        let pid = std::process::id();
        std::fs::write(claude.join("sessions").join(format!("{pid}.json")), format!(r#"{{"pid":{pid},"sessionId":"{sid}","name":"supraman","kind":"interactive"}}"#)).unwrap();
    }

    #[test]
    fn a_tab_started_signed_out_gets_its_token_after_a_sign_in_in_its_config_without_a_relaunch() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), None);
        let (hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let hands = Mutex::new(hands);
        let claude = dir.path().join("claude");
        hands.lock().unwrap().claude_dir = Some(claude.clone());
        let alpha = Path::new(r"C:\demo\alpha");
        let running = launch_locked(&hands, alpha, None, None);
        let Launch::Helped { name, config, new_session: Some(sid), .. } = running.clone() else { panic!("{running:?}") };
        assert!(running.script().contains(&format!("'--session-id', '{sid}', '--mcp-config'")), "its claude session is known: {}", running.script());
        let Launch::Helped { name: exited, config: exited_config, .. } = launch_locked(&hands, alpha, None, None) else { panic!() };
        registered(&claude, &sid);
        let before: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(mint_helped(&hands), HelpedMinted::default(), "still signed out: nothing");

        crate::test_auth::server_json(&home, fake.base());
        auth.sign_in(fake.base(), &supraman_workman::auth::http_browser()).unwrap();
        let done = mint_helped(&hands);
        assert_eq!(done, HelpedMinted { minted: vec![(name.clone(), name.clone())], notices: Vec::new() });
        let hands = hands.into_inner().unwrap();
        let token = sessions.token_of(&name).expect("minted under its own name");
        assert_eq!(hands.helper.1.get(&supraman_claude::mcp_token_key(&name)).unwrap(), Some(token), "its token is kept for its helper");
        let record = hands.minted.get(&name).expect("recorded");
        assert_eq!(record.claude_session_id.as_deref(), Some(sid.as_str()));
        let after: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        let (was, now) = (&before["mcpServers"]["workman"], &after["mcpServers"]["workman"]);
        assert_eq!(now["headersHelper"], was["headersHelper"], "the same helper, so claude reads the token at its next connect");
        assert_eq!(now["url"].as_str(), Some(format!("{}/mcp", fake.base()).as_str()));
        assert!(!after.to_string().contains("wss_"), "no token in the config");
        assert!(hands.held() == [exited.clone()] && exited_config.exists(), "a tab whose claude does not run stays helped");
        assert!(sessions.token_of(&exited).is_none());
    }

    #[test]
    fn a_closed_helped_tab_takes_its_config_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let (home, auth) = home_with(dir.path(), None);
        let (mut hands, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        let Launch::Helped { name, config, .. } = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!() };
        assert!(!hands.ended(&name));
        assert_eq!(hands.release(&name), None);
        assert!(!config.exists() && hands.held().is_empty());
    }

    #[test]
    fn hand_with_a_broken_sign_in_gets_its_helped_config_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, oauth) = fake_workman(vec![]);
        oauth.set_access_ttl(60);
        let (home, auth) = home_with(dir.path(), Some(&url));
        oauth.fail_refresh(true);
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let launch = hands.launch(Path::new(r"C:\demo\alpha"), None);
        let (_, notice) = assert_helped_tab(&hands, &launch, &format!("{url}/mcp"));
        let notice = notice.unwrap();
        assert!(notice.contains("sign in to Workman") && notice.contains("again"), "{notice}");
        assert!(seen.recv_timeout(std::time::Duration::from_millis(200)).is_err(), "no mint");
    }

    #[test]
    fn hand_without_server_json_starts_without_workman_saying_run_workman_setup() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let auth = Arc::new(Auth::with_store(&home, Arc::new(supraman_core::secret::MemoryStore::default())));
        let (mut hands, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        let Launch::Unminted(notice) = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!("a tab without Workman") };
        assert!(notice.contains("runs without Workman") && notice.contains("run /workman:setup"), "{notice}");
        assert!(!home.join("mcp").exists(), "no config written");
    }

    #[test]
    fn hand_mint_failure_gets_its_helped_config_with_one_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, _oauth) = fake_workman(vec![(500, r#"{"error":"the store is down"}"#)]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let launch = hands.launch(Path::new(r"C:\demo\alpha"), None);
        let (_, notice) = assert_helped_tab(&hands, &launch, &format!("{url}/mcp"));
        assert_eq!(
            notice.as_deref(),
            Some("This claude session runs without its own Workman token: cannot mint an orchestrator one (Workman answered HTTP 500: the store is down)")
        );
        assert!(oauth(&seen.recv_timeout(WAIT).unwrap().1));
        assert!(hands.names().is_empty());
    }

    #[test]
    fn a_saved_session_named_before_slug_names_resumes_under_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        let folder = Path::new(r"C:\demo\Alpha");
        let sid = "fc7b0272-bb70-4c4d-bf95-bbf3b3bc81ff";
        let Launch::Minted { session, .. } = hands.launch_for(folder, Some("hand-Alpha-1"), Some(sid)) else { panic!() };
        assert_eq!(session, "hand-Alpha-1");
        let body: serde_json::Value = serde_json::from_str(&seen.recv_timeout(WAIT).unwrap().2).unwrap();
        assert_eq!(body["name"].as_str(), Some("hand-Alpha-1"));
        let Launch::Minted { session, .. } = hands.launch(folder, None) else { panic!() };
        assert_eq!(session, "hand-alpha-2", "a new session's name is slugify's, numbered after the resumed one's key");
    }

    #[test]
    fn hand_resume_of_a_session_recorded_as_foreman_takes_its_row_over() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let former = MintRequest {
            name: "mw-workflow".into(),
            role: ROLE.into(),
            launched_by: "foreman/hand".into(),
            origin: "foreman/hand/alpha".into(),
            cwd: r"C:\demo\alpha".into(),
            external_role: EXTERNAL_ROLE.into(),
            replace: false,
            repo: None,
            claude_session_id: None,
            takeover_from: None,
        };
        let sid = "fc7b0272-bb70-4c4d-bf95-bbf3b3bc81ff";
        let session = MintedSession { session_id: "s1".into(), role: EXTERNAL_ROLE.into(), claude_session_id: Some(sid.into()), origin: None };
        hands.minted.insert_minted("hand-alpha-1", session, &former);

        let Launch::Minted { name, session, .. } = hands.launch_for(Path::new(r"C:\demo\alpha"), Some("mw-workflow"), Some(sid)) else { panic!() };
        assert_eq!((name.as_str(), session.as_str()), ("hand-alpha-1", "mw-workflow"), "its exited holder's record");
        let body: serde_json::Value = serde_json::from_str(&seen.recv_timeout(WAIT).unwrap().2).unwrap();
        assert_eq!((body["launchedBy"].as_str(), body["takeoverFrom"].as_str(), body["replace"].as_bool()), (Some("supraman/hand"), Some("foreman/hand"), Some(true)));
        assert_eq!(hands.minted.launched_by("mw-workflow"), Some("supraman/hand"), "recorded under the new label");
    }

    #[test]
    fn hand_resume_mints_an_orchestrator_under_the_sessions_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, _oauth) = fake_workman(vec![]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let alpha = Path::new(r"C:\demo\alpha");

        let sid = "fc7b0272-bb70-4c4d-bf95-bbf3b3bc81ff";
        let Launch::Minted { name, session, config, notice, new_session } = hands.launch_for(alpha, Some("mw-workflow"), Some(sid)) else { panic!() };
        assert_eq!((name.as_str(), session.as_str(), notice), ("hand-alpha-1", "mw-workflow", None));
        assert_eq!(new_session, None, "a resume starts no new session");
        assert_eq!(hands.minted.get(&name).unwrap().claude_session_id.as_deref(), Some(sid));
        assert!(config.ends_with("workstate-hand-alpha-1.json"), "the file keeps Supraman's key: {config:?}");
        let (_, bearer, body) = seen.recv_timeout(WAIT).unwrap();
        assert!(oauth(&bearer));
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!((body["name"].as_str(), body["role"].as_str()), (Some("mw-workflow"), Some("orchestrator")));
        assert_eq!((body["launchedBy"].as_str(), body["externalRole"].as_str()), (Some("supraman/hand"), Some("hand")));
        assert_eq!(body["claudeSessionId"].as_str(), Some(sid), "the resumed uuid (m5/40)");

        // never a short id: claude --resume <8 hex> starts a new session
        let Launch::Minted { name: short, new_session, .. } = hands.launch_for(alpha, Some("other"), Some("fc7b0272")) else { panic!() };
        assert_eq!(new_session, None);
        let body: serde_json::Value = serde_json::from_str(&seen.recv_timeout(WAIT).unwrap().2).unwrap();
        assert_eq!(body.get("claudeSessionId"), None, "{body}");
        assert_eq!(hands.release(&short), None);
        seen.recv_timeout(WAIT).unwrap();

        let Launch::Minted { session, notice, .. } = hands.launch(alpha, Some("mw-workflow")) else { panic!() };
        assert_eq!(session, "hand-alpha-2");
        assert_eq!(notice, None);
        let body: serde_json::Value = serde_json::from_str(&seen.recv_timeout(WAIT).unwrap().2).unwrap();
        assert_eq!(body["name"].as_str(), Some("hand-alpha-2"));

        let Launch::Minted { session, .. } = hands.launch(alpha, Some(&format!("  Fix the\tdeploy\n{}", "x".repeat(80)))) else { panic!() };
        assert_eq!(session, format!("Fix the deploy {}", "x".repeat(49)));
        seen.recv_timeout(WAIT).unwrap();
        let Launch::Minted { session, .. } = hands.launch(alpha, Some(" \u{200B} ")) else { panic!() };
        assert_eq!(session, "hand-alpha-4");
        seen.recv_timeout(WAIT).unwrap();

        assert!(hands.release_all().is_empty());
        let Launch::Minted { session, .. } = hands.launch(alpha, Some("mw-workflow")) else { panic!() };
        assert_eq!(session, "mw-workflow");
    }

    #[test]
    fn hand_name_held_by_another_launcher_falls_back_to_the_generated_one() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, _oauth) = fake_workman(vec![(409, r#"{"error":"the session name \"nomos-0c\" is held by a session launched by no launcher"}"#)]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let Launch::Minted { name, session, notice, .. } = hands.launch(Path::new(r"C:\demo\alpha"), Some("nomos-0c")) else { panic!() };
        assert_eq!((name.as_str(), session.as_str()), ("hand-alpha-1", "hand-alpha-1"));
        assert_eq!(notice, None);
        let names: Vec<String> = (0..2)
            .map(|_| serde_json::from_str::<serde_json::Value>(&seen.recv_timeout(WAIT).unwrap().2).unwrap()["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["nomos-0c", "hand-alpha-1"]);
    }

    /// `hand-alpha-1` minted under `launcher` with the hands' own bearer, the row a [+] tab's first mint meets.
    fn held_by(hands: &Hands, base: &str, launcher: &str) -> Minted {
        let (_, bearer) = supraman_supervisor::bearer(&hands.auth).unwrap().unwrap();
        let request = MintRequest {
            name: "hand-alpha-1".into(),
            role: ROLE.into(),
            launched_by: launcher.into(),
            origin: format!("{launcher}/alpha"),
            cwd: r"C:\demo\alpha".into(),
            external_role: EXTERNAL_ROLE.into(),
            replace: false,
            repo: None,
            claude_session_id: None,
            takeover_from: None,
        };
        HttpMinter::default().mint(base, &bearer, &request).unwrap()
    }

    fn posted(fake: &FakeWorkman) -> Vec<serde_json::Value> {
        fake.seen().iter().filter(|s| s.method == "POST" && s.target == "/api/agent-sessions").map(|s| serde_json::from_str(&s.body).unwrap()).collect()
    }

    #[test]
    fn a_name_held_by_our_former_foreman_label_is_taken_over_and_kept_without_a_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let (mut hands, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        let old = held_by(&hands, fake.base(), "foreman/hand");

        let Launch::Minted { name, session, notice, .. } = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!() };
        assert_eq!((name.as_str(), session.as_str(), notice), ("hand-alpha-1", "hand-alpha-1", None));
        let posts = posted(&fake);
        assert_eq!(posts.len(), 3, "the foreman row, the 409, one takeover: {posts:?}");
        assert_eq!(posts[1].get("takeoverFrom"), None);
        assert_eq!((&posts[2]["name"], &posts[2]["launchedBy"], &posts[2]["takeoverFrom"], &posts[2]["replace"]), (&"hand-alpha-1".into(), &"supraman/hand".into(), &"foreman/hand".into(), &true.into()));
        assert!(!sessions.live(&old.token), "the foreman row's token is replaced");
        assert!(sessions.token_of("hand-alpha-1").is_some());
    }

    #[test]
    fn a_name_held_by_another_launcher_takes_the_next_name_logged_without_a_notice_and_takes_nothing_over() {
        captured();
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let (mut hands, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        let old = held_by(&hands, fake.base(), "elsewhere/hand");

        let Launch::Minted { name, session, notice, .. } = hands.launch(Path::new(r"C:\demo\alpha"), None) else { panic!() };
        assert_eq!((name.as_str(), session.as_str(), notice), ("hand-alpha-2", "hand-alpha-2", None));
        let posts = posted(&fake);
        assert_eq!(posts.iter().map(|p| p["name"].as_str().unwrap()).collect::<Vec<_>>(), ["hand-alpha-1", "hand-alpha-1", "hand-alpha-2"]);
        assert!(posts.iter().all(|p| p.get("takeoverFrom").is_none()), "{posts:?}");
        assert!(sessions.live(&old.token), "the other launcher's row is untouched");
        let lines: Vec<String> = captured().into_iter().filter(|l| l.contains("launched by elsewhere/hand") && l.contains("Workman session hand-alpha-2, not hand-alpha-1: ")).collect();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("hand mint hand-alpha-1: "), "{lines:?}");
    }

    #[test]
    fn hand_refused_orchestrator_is_not_minted_as_a_worker() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen, _oauth) = fake_workman(vec![(403, r#"{"error":"a worker cannot mint a orchestrator token; a role is never raised"}"#)]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let launch = hands.launch(Path::new(r"C:\demo\alpha"), Some("mw-workflow"));
        let notice = assert_helped_tab(&hands, &launch, &format!("{url}/mcp")).1.unwrap();
        assert!(notice.contains("cannot mint an orchestrator one (Workman answered HTTP 403"), "{notice}");
        let body: serde_json::Value = serde_json::from_str(&seen.recv_timeout(WAIT).unwrap().2).unwrap();
        assert_eq!(body["role"].as_str(), Some("orchestrator"));
        assert!(seen.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "no second mint");
        assert!(hands.names().is_empty());
    }

    /// `powershell` always, `pwsh` too when a tab would find it.
    #[cfg(windows)]
    fn shells() -> Vec<&'static str> {
        let mut shells = vec!["powershell"];
        if supraman_core::platform::shell::terminal_powershell().name == "pwsh" {
            shells.push("pwsh");
        }
        shells
    }

    /// A tab's PowerShell running `args` with `path` first on PATH; -NoExit's prompt reads stdin, and a closed one ends it.
    #[cfg(windows)]
    fn tab(shell: &str, args: Vec<String>, path: &Path, env: &[(&str, &Path)]) -> std::process::Output {
        let path = format!("{};{}", path.display(), supraman_core::paths::process_path().to_string_lossy());
        let mut command = supraman_core::process::command(shell);
        command.args(args).env("PATH", path).stdin(std::process::Stdio::null());
        env.iter().for_each(|(k, v)| {
            command.env(k, v);
        });
        command.output().unwrap()
    }

    #[cfg(windows)]
    fn tab_args(launch_args: impl IntoIterator<Item = String>) -> Vec<String> {
        crate::view::shells::powershell_args(["-NoLogo".to_string(), "-NoProfile".into()].into_iter().chain(launch_args).collect())
    }

    #[cfg(windows)]
    #[test]
    fn hand_launch_deletes_the_config_when_claude_exits_and_shows_no_script() {
        for shell in shells() {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("workstate-hand-alpha-1.json");
            std::fs::write(&config, "{}").unwrap();
            let seen = dir.path().join("argv.txt");
            let fake = format!("@echo %*> \"{}\"\r\n@echo fake claude ran\r\n@exit /b 3\r\n", seen.display());
            std::fs::write(dir.path().join("claude.cmd"), fake).unwrap();
            let launch = Launch::Minted { name: "hand-alpha-1".into(), session: "hand-alpha-1".into(), config: config.clone(), notice: None, new_session: None };
            let out = tab(shell, tab_args(launch.shell_args()), dir.path(), &[]);
            assert_eq!(std::fs::read_to_string(&seen).unwrap().trim(), format!("--mcp-config {}", config.display()), "{shell}");
            assert!(!config.exists(), "{shell}: deleted even though claude failed");
            let shown = String::from_utf8_lossy(&out.stdout);
            assert!(shown.contains("fake claude ran"), "{shell}: {out:?}");
            assert!(!shown.contains("Test-Path") && !shown.contains("mcp-config"), "{shell}: the script is not shown: {shown}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn hand_launch_runs_plain_claude_once_the_config_is_gone() {
        for shell in shells() {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("workstate-hand-alpha-1.json");
            std::fs::write(&config, "{}").unwrap();
            let seen = dir.path().join("argv.txt");
            let line = Launch::Minted { name: "hand-alpha-1".into(), session: "hand-alpha-1".into(), config: config.clone(), notice: None, new_session: None }.script();
            let script = format!(
                "function claude {{ Add-Content -LiteralPath '{}' -Value ('[' + ($args -join ' ') + ']') }}; {line}; {line}",
                seen.display(),
            );
            let out = supraman_core::process::command(shell).args(["-NoProfile", "-Command", &script]).output().unwrap();
            let runs: Vec<String> = std::fs::read_to_string(&seen).unwrap().lines().map(str::to_string).collect();
            assert_eq!(runs, [format!("[--mcp-config {}]", config.display()), "[]".to_string()], "{shell}");
            assert!(String::from_utf8_lossy(&out.stdout).contains("Workman token was revoked"), "{shell}: {out:?}");
            assert!(!config.exists(), "{shell}");
        }
    }

    /// `examples/argv.rs`, which `cargo test` builds beside the test binary's `deps` folder.
    #[cfg(windows)]
    fn native_recorder() -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let built = exe.parent().and_then(Path::parent).unwrap().join("examples").join("argv.exe");
        assert!(built.is_file(), "{} is missing: cargo test builds examples/argv.rs", built.display());
        built
    }

    #[cfg(windows)]
    #[test]
    fn a_prompt_and_flags_reach_a_native_claude_and_a_claude_ps1_as_the_same_argv_under_every_powershell() {
        let prompt = "fix the \"voice menu\" bug in C:\\dir\\ now\nthen say \"done\" | 100% %PATH% `tick` $env:X é 中 C:\\end\\";
        let flags = ["--plugin-dir", r"C:\Program Files\x\", "--empty", "", r#"say \"hi\" and a\"b"#, r"Bash(C:/o'neil/sm.exe:*)"];
        let session = "aaaa0001-0000-4000-8000-000000000001";
        let dir = tempfile::tempdir().unwrap();
        let (native, script) = (dir.path().join("native"), dir.path().join("script"));
        std::fs::create_dir_all(&native).unwrap();
        std::fs::create_dir_all(&script).unwrap();
        std::fs::copy(native_recorder(), native.join("claude.exe")).unwrap();
        std::fs::write(script.join("claude.ps1"), "[IO.File]::AppendAllText($env:SUPRAMAN_ARGV_OUT, (ConvertTo-Json -InputObject @($args) -Compress) + \"`n\")\n").unwrap();
        for shell in shells() {
            for target in [&native, &script] {
                let config = dir.path().join("workstate-hand-alpha-1.json");
                std::fs::write(&config, "{}").unwrap();
                let prompt_file = dir.path().join("prompt.txt");
                std::fs::write(&prompt_file, prompt).unwrap();
                let out = dir.path().join("argv.json");
                let _ = std::fs::remove_file(&out);
                let _ = std::fs::remove_file(out.with_extension("env"));
                let extras = Extras { args: flags.iter().map(|f| f.to_string()).collect(), prompt: Some(prompt_file.clone()), ..Extras::default() };
                let launch = Launch::Minted { name: "hand-alpha-1".into(), session: "hand-alpha-1".into(), config: config.clone(), notice: None, new_session: Some(session.into()) };
                let ran = tab(shell, tab_args(launch.shell_args_with("claude", &extras)), target, &[("SUPRAMAN_ARGV_OUT", &out)]);
                let got = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("{shell} {}: no argv ({e}): {ran:?}", target.display()));
                let got: Vec<String> = serde_json::from_str(got.trim()).unwrap();
                let mut want: Vec<String> = ["--session-id", session, "--mcp-config"].map(String::from).to_vec();
                want.push(config.display().to_string());
                want.extend(flags.iter().map(|f| f.to_string()));
                want.extend(["--".to_string(), prompt.to_string()]);
                assert_eq!(got, want, "{shell} {}", target.display());
                assert!(!config.exists() && !prompt_file.exists(), "{shell}");
                if target == &native {
                    let env = std::fs::read_to_string(out.with_extension("env")).unwrap();
                    assert!(env.contains("SUPRAMAN_ARGV_OUT=") && !env.contains("voice menu"), "{shell}: the prompt is in claude's environment");
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_claude_ps1_first_on_path_runs_under_a_restricted_policy_only_with_the_tabs_bypass() {
        let dir = tempfile::tempdir().unwrap();
        let ran = dir.path().join("ran.txt");
        std::fs::write(dir.path().join("claude.ps1"), format!("Set-Content -LiteralPath '{}' -Value ran\n", ran.display())).unwrap();
        for shell in shells() {
            let restricted: &[(&str, &Path)] = &[("PSExecutionPolicyPreference", Path::new("Restricted"))];
            let _ = std::fs::remove_file(&ran);
            let without = ["-NoLogo".to_string(), "-NoProfile".into()].into_iter().chain(Launch::Plain.shell_args()).collect();
            let out = tab(shell, without, dir.path(), restricted);
            assert!(!ran.exists(), "{shell}: Restricted refuses the script without -ExecutionPolicy Bypass: {out:?}");
            let out = tab(shell, tab_args(Launch::Plain.shell_args()), dir.path(), restricted);
            assert!(ran.exists(), "{shell}: a tab runs claude.ps1 under Restricted: {out:?}");
        }
    }

    /// A fake that mints and revokes agent sessions as Workman does, behind its OAuth server.
    fn session_workman() -> (FakeWorkman, Arc<FakeSessions>) {
        let fake = FakeWorkman::start(Vec::new());
        fake.enable_oauth();
        let sessions = fake.enable_sessions();
        (fake, sessions)
    }

    const SID: &str = "fc7b0272-bb70-4c4d-bf95-bbf3b3bc81ff";
    const NEXT: &str = "0b000000-0000-4000-8000-00000000000b";

    /// A claude dir where `SID`'s transcript ends in `continued-in` NEXT, and NEXT runs (this process's pid) while `runs`.
    fn continued_claude(dir: &Path, runs: bool) -> PathBuf {
        let claude = dir.join("claude");
        let project = claude.join("projects").join(supraman_claude::transcript::slug(Path::new(r"C:\demo\alpha")));
        std::fs::create_dir_all(&project).unwrap();
        let lines = [
            format!(r#"{{"parentUuid":null,"type":"user","message":{{"role":"user","content":"go"}},"cwd":"C:\\demo\\alpha","sessionId":"{SID}"}}"#),
            format!(r#"{{"type":"continued-in","timestamp":"2026-11-03T21:26:51.172Z","sessionId":"{SID}","continuedInSessionId":"{NEXT}"}}"#),
            format!(r#"{{"type":"cost-state","sessionId":"{SID}","totalCostUSD":1.0}}"#),
        ];
        std::fs::write(project.join(format!("{SID}.jsonl")), lines.join("\n") + "\n").unwrap();
        std::fs::create_dir_all(claude.join("sessions")).unwrap();
        if runs {
            let pid = std::process::id();
            std::fs::write(claude.join("sessions").join(format!("{pid}.json")), format!(r#"{{"pid":{pid},"sessionId":"{NEXT}","name":"workman","kind":"bg"}}"#)).unwrap();
        }
        claude
    }

    struct Capture;

    static CAPTURED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    impl log::Log for Capture {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }

        fn log(&self, record: &log::Record) {
            if record.target().ends_with("hand") {
                CAPTURED.lock().unwrap().push(record.args().to_string());
            }
        }

        fn flush(&self) {}
    }

    fn captured() -> Vec<String> {
        if log::set_logger(&Capture).is_ok() {
            log::set_max_level(log::LevelFilter::Info);
        }
        CAPTURED.lock().unwrap().clone()
    }

    #[test]
    fn a_continuation_of_a_hands_claude_keeps_its_token_through_quit_start_and_a_re_mint() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let alpha = Path::new(r"C:\demo\alpha");
        let (mut before, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        before.claude_dir = Some(continued_claude(dir.path(), true));
        let Launch::Minted { config, .. } = before.launch_for(alpha, Some("mw-workflow"), Some(SID)) else { panic!() };
        let held = sessions.token_of("mw-workflow").unwrap();

        assert!(before.release_all().is_empty(), "the quit");
        assert!(sessions.live(&held) && config.exists(), "the continuation keeps its token and its config");
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(Hands::path(&home)).unwrap()).unwrap();
        assert_eq!(saved["hand-alpha-1"]["claudeSessionId"], NEXT, "hands.json follows the chain");

        let (mut reopened, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        reopened.claude_dir = Some(dir.path().join("claude"));
        assert!(reopened.release_last_run().is_empty(), "the start");
        assert!(sessions.live(&held), "NEXT still runs: the start leaves its token");

        std::fs::remove_file(&config).unwrap();
        for resumed in [SID, NEXT] {
            let Launch::Minted { session, .. } = reopened.launch_for(alpha, Some("mw-workflow"), Some(resumed)) else { panic!() };
            assert_ne!(session, "mw-workflow", "{resumed}: a fresh name, never the continuation's");
            assert!(sessions.live(&held), "{resumed}: the re-mint for that name leaves the live continuation's token");
        }
    }

    /// A claude dir whose session registry lists `SID` running (this process's pid) while `runs`.
    fn running_claude(dir: &Path, runs: bool) -> PathBuf {
        let claude = dir.join("claude");
        std::fs::create_dir_all(claude.join("sessions")).unwrap();
        if runs {
            let pid = std::process::id();
            std::fs::write(claude.join("sessions").join(format!("{pid}.json")), format!(r#"{{"pid":{pid},"sessionId":"{SID}","name":"supraman","kind":"interactive"}}"#)).unwrap();
        }
        claude
    }

    #[test]
    fn a_hand_whose_claude_runs_keeps_its_token_and_config_across_quit_and_start() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let alpha = Path::new(r"C:\demo\alpha");
        let (mut before, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        before.claude_dir = Some(running_claude(dir.path(), true));
        let Launch::Minted { config, .. } = before.launch_for(alpha, Some("mw-live"), Some(SID)) else { panic!() };
        let held = sessions.token_of("mw-live").unwrap();

        assert!(before.release_all().is_empty(), "the quit");
        assert!(sessions.live(&held) && config.exists(), "its claude runs: token and config stay");
        let (mut after, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        after.claude_dir = Some(dir.path().join("claude"));
        assert!(after.release_last_run().is_empty(), "the start");
        assert!(sessions.live(&held) && config.exists(), "still running at the start: nothing is minted or revoked");
        assert!(after.minted.get("hand-alpha-1").is_some());
    }

    #[test]
    fn a_hand_whose_claude_ended_is_revoked_at_quit_and_at_start() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let alpha = Path::new(r"C:\demo\alpha");
        let (mut quit, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        quit.claude_dir = Some(running_claude(dir.path(), false));
        let Launch::Minted { config, .. } = quit.launch_for(alpha, Some("mw-ended"), Some(SID)) else { panic!() };
        let held = sessions.token_of("mw-ended").unwrap();
        assert!(quit.release_all().is_empty());
        assert!(!sessions.live(&held) && !config.exists(), "the quit revokes it");

        let (mut crashed, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        crashed.claude_dir = Some(dir.path().join("claude"));
        let Launch::Minted { config, .. } = crashed.launch_for(alpha, Some("mw-ended"), Some(SID)) else { panic!() };
        let held = sessions.token_of("mw-ended").unwrap();
        drop(crashed);
        let (mut start, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        start.claude_dir = Some(dir.path().join("claude"));
        assert!(start.release_last_run().is_empty());
        assert!(!sessions.live(&held) && !config.exists(), "the start revokes what a run left behind");
    }

    #[test]
    fn a_hand_config_carries_the_helper_whose_header_follows_a_re_mint_and_holds_no_token() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let alpha = Path::new(r"C:\demo\alpha");
        let sm = PathBuf::from(r"C:\Tools\supra man\sm.exe");
        let store: Arc<dyn supraman_core::secret::SecretStore> = Arc::new(supraman_core::secret::MemoryStore::default());
        let helped = |hands: &mut Hands| hands.helper = (sm.clone(), store.clone());
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        helped(&mut hands);
        let Launch::Minted { name, config, .. } = hands.launch_for(alpha, Some("mw-helped"), Some(SID)) else { panic!() };
        let first = sessions.token_of("mw-helped").unwrap();

        let text = std::fs::read_to_string(&config).unwrap();
        assert!(!text.contains(&first) && !text.contains("Bearer") && !text.contains("wss_"), "no token in the config file");
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let workman = &v["mcpServers"]["workman"];
        assert_eq!(workman["headersHelper"], format!(r#""C:\Tools\supra man\sm.exe" mcp-header --home "{}" {name}"#, home.display()));
        assert_eq!((workman["type"].as_str(), workman["url"].as_str()), (Some("http"), Some(format!("{}/mcp", fake.base()).as_str())));
        assert!(workman["headers"].get("Authorization").is_none());
        let header = |want: &str| serde_json::from_str::<serde_json::Value>(&supraman_claude::mcp_header(store.as_ref(), &name).unwrap()).unwrap() == serde_json::json!({ "Authorization": format!("Bearer {want}") });
        assert!(header(&first), "the helper prints the minted token");

        std::fs::remove_file(&config).unwrap();
        let (mut reopened, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        helped(&mut reopened);
        let Launch::Minted { name: again, .. } = reopened.launch_for(alpha, Some("mw-helped"), Some(SID)) else { panic!() };
        let second = sessions.token_of("mw-helped").unwrap();
        assert!(second != first && !sessions.live(&first), "re-minted with replace");
        assert_eq!(again, name);
        assert!(header(&second), "a reconnect's helper run gets the re-minted token");

        assert!(reopened.release(&name).is_none());
        assert!(supraman_claude::mcp_header(store.as_ref(), &name).is_err(), "a revoked hand's kept token goes too");
    }

    #[test]
    fn at_start_a_token_whose_continuation_no_longer_runs_is_revoked() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let (mut before, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        before.claude_dir = Some(continued_claude(dir.path(), false));
        let Launch::Minted { .. } = before.launch_for(Path::new(r"C:\demo\alpha"), Some("mw-workflow"), Some(SID)) else { panic!() };
        let held = sessions.token_of("mw-workflow").unwrap();
        drop(before);

        let (mut reopened, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        reopened.claude_dir = Some(dir.path().join("claude"));
        assert!(reopened.release_last_run().is_empty());
        assert!(!sessions.live(&held), "nothing runs holding it");
        assert!(reopened.minted.get("hand-alpha-1").is_none());
    }

    #[test]
    fn every_hand_mint_is_logged_with_its_name_replace_and_claude_session_and_never_its_token() {
        captured();
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let alpha = Path::new(r"C:\demo\alpha");
        let (mut before, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let Launch::Minted { config, .. } = before.launch_for(alpha, Some("mw-logged"), Some(SID)) else { panic!() };
        let first = sessions.token_of("mw-logged").unwrap();
        std::fs::remove_file(&config).unwrap();
        let (mut reopened, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        let Launch::Minted { .. } = reopened.launch_for(alpha, Some("mw-logged"), Some(SID)) else { panic!() };
        let second = sessions.token_of("mw-logged").unwrap();

        let lines: Vec<String> = captured().into_iter().filter(|l| l.contains("as mw-logged:")).collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("hand mint ") && lines[0].contains(&format!(" as mw-logged: replace false, claude session {SID}: Workman session ")), "{lines:?}");
        assert!(lines[1].starts_with("hand mint ") && lines[1].contains(&format!(" as mw-logged: replace true, claude session {SID}: Workman session ")), "{lines:?}");
        assert!(lines.iter().all(|l| !l.contains(&first) && !l.contains(&second) && !l.contains("wss_")), "{lines:?}");
    }

    #[test]
    fn a_reopened_tab_never_takes_a_token_its_earlier_claude_still_uses() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let alpha = Path::new(r"C:\demo\alpha");
        let (mut before, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let Launch::Minted { session, config, .. } = before.launch_for(alpha, Some("mw-workflow"), Some(SID)) else { panic!() };
        assert_eq!(session, "mw-workflow");
        let held = sessions.token_of("mw-workflow").unwrap();

        let (mut reopened, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        let Launch::Minted { session, notice, .. } = reopened.launch_for(alpha, Some("mw-workflow"), Some(SID)) else { panic!() };
        assert!(sessions.live(&held), "the claude still running under mw-workflow keeps its token");
        assert_eq!(session, "hand-alpha-2");
        assert_eq!(notice, None);
        assert!(config.exists());
        assert!(sessions.token_of("hand-alpha-2").is_some());
    }

    #[test]
    fn a_reopened_tab_whose_claude_exited_takes_its_name_back() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let alpha = Path::new(r"C:\demo\alpha");
        let (mut before, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let Launch::Minted { config, .. } = before.launch_for(alpha, Some("mw-workflow"), Some(SID)) else { panic!() };
        let held = sessions.token_of("mw-workflow").unwrap();
        std::fs::remove_file(&config).unwrap();

        let (mut reopened, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        let Launch::Minted { session, notice, .. } = reopened.launch_for(alpha, Some("mw-workflow"), Some(SID)) else { panic!() };
        assert_eq!((session.as_str(), notice), ("mw-workflow", None));
        assert!(!sessions.live(&held), "its exited claude's token is replaced");
        assert!(sessions.token_of("mw-workflow").is_some_and(|t| t != held));
    }

    #[test]
    fn a_second_sign_in_leaves_a_running_tabs_token_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let alpha = Path::new(r"C:\demo\alpha");
        let (mut hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let Launch::Minted { session, .. } = hands.launch(alpha, None) else { panic!() };
        let held = sessions.token_of(&session).unwrap();
        auth.sign_in(fake.base(), &supraman_workman::auth::http_browser()).unwrap();
        assert!(hands.elsewhere(fake.base()).is_empty(), "no tab is told to restart");
        let Launch::Minted { session: next, .. } = hands.launch(alpha, None) else { panic!() };
        assert_ne!(next, session);
        assert!(sessions.live(&held));
    }

    #[test]
    fn a_name_refused_again_and_again_ends_without_a_token_after_a_few_fresh_ones() {
        let dir = tempfile::tempdir().unwrap();
        let refused = (409, r#"{"error":"the session \"x\" already has a live token; pass replace: true to revoke it and mint a new one"}"#);
        let (url, seen, _oauth) = fake_workman(vec![refused; 1 + FRESH_TRIES]);
        let (home, auth) = home_with(dir.path(), Some(&url));
        let (mut hands, _) = Hands::with(&home, auth, HttpMinter::default(), a_repo, memory());
        let launch = hands.launch(Path::new(r"C:\demo\alpha"), None);
        assert!(matches!(&launch, Launch::Helped { notice: Some(why), .. } if why.contains("HTTP 409")), "{launch:?}");
        assert_helped_tab(&hands, &launch, &format!("{url}/mcp"));
        let names: Vec<String> = (0..=FRESH_TRIES)
            .map(|_| serde_json::from_str::<serde_json::Value>(&seen.recv_timeout(WAIT).unwrap().2).unwrap()["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["hand-alpha-1", "hand-alpha-2", "hand-alpha-3", "hand-alpha-4"]);
        assert!(seen.try_recv().is_err(), "no fifth mint");
    }

    /// Mints at once; each revoke says so on `entered`, then waits while `held` is set.
    struct HeldRevokes {
        held: Arc<(Mutex<bool>, std::sync::Condvar)>,
        entered: Mutex<std::sync::mpsc::Sender<()>>,
        minted: std::sync::atomic::AtomicUsize,
    }

    impl Minter for HeldRevokes {
        fn mint(&self, _: &str, _: &str, _: &MintRequest) -> Result<supraman_supervisor::Minted, MintError> {
            let n = self.minted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(supraman_supervisor::Minted { session_id: format!("s{n}"), token: format!("wss_held{n}"), expires_at: None })
        }

        fn bind(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), MintError> {
            Ok(())
        }

        fn revoke(&self, _: &str, _: &str, _: &str) -> Result<(), MintError> {
            self.entered.lock().unwrap().send(()).unwrap();
            let (held, turned) = &*self.held;
            drop(turned.wait_while(held.lock().unwrap(), |h| *h).unwrap());
            Ok(())
        }
    }

    /// Whether another thread takes the hands' lock within [`WAIT`].
    fn lock_free(hands: &Arc<Mutex<Hands>>) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        let hands = hands.clone();
        std::thread::spawn(move || tx.send(hands.lock().unwrap_or_else(|e| e.into_inner()).held()));
        rx.recv_timeout(WAIT).is_ok()
    }

    #[test]
    fn a_bearer_refresh_or_a_revoke_that_waits_holds_no_hands_lock() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeWorkman::start(Vec::new());
        let oauth = fake.enable_oauth();
        oauth.set_access_ttl(1);
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let held = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered, revokes) = std::sync::mpsc::channel();
        let minter = HeldRevokes { held: held.clone(), entered: Mutex::new(entered), minted: Default::default() };
        let (hands, _) = Hands::with(&home, auth, minter, a_repo, memory());
        let hands = Arc::new(Mutex::new(hands));
        let alpha = Path::new(r"C:\demo\alpha");

        oauth.stall_tokens(true);
        let launch = {
            let hands = hands.clone();
            std::thread::spawn(move || launch_locked(&hands, alpha, None, None))
        };
        supraman_core::testing::eventually(WAIT, "the launch's bearer refresh waits", supraman_core::testing::polled(std::time::Duration::from_millis(10)), || {
            (oauth.stalled() == 1).then_some(())
        });
        let free = lock_free(&hands);
        oauth.stall_tokens(false);
        assert!(free, "a launch waiting on its bearer's refresh holds no lock");
        let Launch::Minted { name, .. } = launch.join().unwrap() else { panic!() };

        *held.0.lock().unwrap() = true;
        let release = {
            let (hands, name) = (hands.clone(), name.clone());
            std::thread::spawn(move || release(&hands, &name))
        };
        revokes.recv_timeout(WAIT).expect("the release revokes");
        let free = lock_free(&hands);
        let next = free.then(|| launch_locked(&hands, alpha, None, None));
        *held.0.lock().unwrap() = false;
        held.1.notify_all();
        assert!(free, "a release waiting on its revoke holds no lock");
        assert!(matches!(&next, Some(Launch::Minted { name: other, .. }) if *other != name), "a revoke's name is held until it ends: {next:?}");
        assert_eq!(release.join().unwrap(), None);
        let Some(Launch::Minted { name: other, .. }) = next else { unreachable!() };
        assert_eq!(hands.lock().unwrap().names(), [other]);
    }

    /// A row of `claude agents --json --all` for `sid`.
    fn listing(sid: &str) -> supraman_claude::Session {
        supraman_claude::Session {
            id: sid[..8].into(),
            session_id: sid.into(),
            name: "x".into(),
            cwd: PathBuf::new(),
            kind: supraman_claude::Kind::Interactive,
            state: Some(supraman_claude::SessionState::Stopped),
            status: None,
            waiting_for: None,
            pid: None,
            started_at: None,
        }
    }

    /// A claude dir holding `sid`'s transcript and no running session.
    fn transcript_of(dir: &Path, sid: &str) -> PathBuf {
        let claude = dir.join("claude");
        let project = claude.join("projects").join("C--demo-alpha");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join(format!("{sid}.jsonl")), "{}
").unwrap();
        claude
    }

    #[test]
    fn a_hand_whose_session_two_listings_lack_while_its_transcript_remains_is_left_to_lapse() {
        const T0: supraman_supervisor::Millis = 1_800_000_000_000;
        const MINUTE: supraman_supervisor::Millis = 60_000;
        let dir = tempfile::tempdir().unwrap();
        let (fake, sessions) = session_workman();
        sessions.set_idle_window(10 * MINUTE, T0);
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let (hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let hands = Mutex::new(hands);
        locked(&hands).claude_dir = Some(transcript_of(dir.path(), SID));
        let Launch::Minted { name, config, .. } = launch_locked(&hands, Path::new(r"C:\demo\alpha"), Some("rm-only"), Some(SID)) else { panic!() };
        let keeper = Keeper::new(&home, &home.join("mcp"), locked(&hands).helper.1.clone());
        let signed = || Bearer::of(supraman_supervisor::bearer(&auth));
        let refused = |_: &str, _: &str| true;
        let mints = || fake.seen().iter().filter(|s| s.method == "POST" && s.target == "/api/agent-sessions").count();
        let mut keeping = supraman_supervisor::Keeping::default();
        let mut absent = supraman_supervisor::Absent::default();
        let mut gone = |observed: &[supraman_claude::Session], at| end_lapsed(&hands, &mut absent, observed, at);
        let other = listing("bbbb0002-0000-4000-8000-000000000002");

        assert!(gone(std::slice::from_ref(&other), T0).is_empty());
        assert!(gone(&[listing(SID)], T0 + MINUTE).is_empty());
        assert!(gone(std::slice::from_ref(&other), T0 + 2 * MINUTE).is_empty());
        keeping.signed_in();
        assert_eq!(keeping.check(&keeper, &HttpMinter::default(), signed, T0 + 2 * MINUTE, refused).renewed.get(&name), Some(&Ok(())), "a single gap changes nothing");
        assert_eq!(mints(), 2);

        assert!(gone(std::slice::from_ref(&other), T0 + 3 * MINUTE).is_empty());
        keeping.signed_in();
        assert!(keeping.check(&keeper, &HttpMinter::default(), signed, T0 + 3 * MINUTE, refused).renewed.is_empty(), "unlisted: not renewed");
        assert_eq!(mints(), 2);
        assert!(gone(std::slice::from_ref(&other), T0 + 9 * MINUTE).is_empty());
        assert!(locked(&hands).minted.get(&name).is_some() && config.exists(), "kept until its token lapses");

        assert!(gone(std::slice::from_ref(&other), T0 + 10 * MINUTE).is_empty(), "no notice");
        assert!(locked(&hands).names().is_empty() && !config.exists() && keeper.kept(&name).is_none(), "its record, config and kept token go");
        let saved = Hands::with(&home, Arc::new(Auth::with_store(&home, memory())), HttpMinter::default(), a_repo, memory()).0;
        assert!(saved.names().is_empty(), "saved");
        let deletes = fake.seen_when(std::time::Duration::from_millis(300), |seen| seen.iter().any(|s| s.method == "DELETE"));
        assert!(deletes.iter().all(|s| s.method != "DELETE"), "never revoked: it lapsed");
    }

    #[test]
    fn a_hand_listed_again_after_its_gap_is_renewed() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, _) = session_workman();
        let (home, auth) = home_with(dir.path(), Some(fake.base()));
        let (hands, _) = Hands::with(&home, auth.clone(), HttpMinter::default(), a_repo, memory());
        let hands = Mutex::new(hands);
        locked(&hands).claude_dir = Some(transcript_of(dir.path(), SID));
        let Launch::Minted { name, .. } = launch_locked(&hands, Path::new(r"C:\demo\alpha"), Some("resumed"), Some(SID)) else { panic!() };
        let keeper = Keeper::new(&home, &home.join("mcp"), locked(&hands).helper.1.clone());
        let mut absent = supraman_supervisor::Absent::default();
        let other = listing("bbbb0002-0000-4000-8000-000000000002");
        for at in [1, 2] {
            assert!(end_lapsed(&hands, &mut absent, std::slice::from_ref(&other), at).is_empty());
        }
        assert!(end_lapsed(&hands, &mut absent, &[listing(SID)], 3).is_empty());
        let mut keeping = supraman_supervisor::Keeping::default();
        keeping.signed_in();
        let checked = keeping.check(&keeper, &HttpMinter::default(), || Bearer::of(supraman_supervisor::bearer(&auth)), 3, |_, _| true);
        assert_eq!(checked.renewed.get(&name), Some(&Ok(())), "a resume shows it again: renewed as usual");
    }
}
