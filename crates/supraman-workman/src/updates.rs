//! Whether a newer signed release is published, verified per docs/RELEASE.md "Signing", kept in `<home>/updates/`.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use supraman_core::Settings;
use supraman_core::update::{MANIFEST_FILE, Manifest, Version, VerifyingKey, release_keys, verify};

use crate::http::{agent_following, read, server_reason};

pub const GITHUB_API: &str = "https://api.github.com";
pub const REPO: &str = "getsupraman/supraman";
/// Another API base than [`GITHUB_API`]: the selftest's fake releases endpoint.
pub const API_VAR: &str = "SUPRAMAN_UPDATE_API";
pub const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

const DIR: &str = "updates";
const STATE_FILE: &str = "state.json";
const DISMISSED_FILE: &str = "dismissed";
/// The marker [`prepare`] writes last in `<home>/updates/<version>/`.
pub const READY_FILE: &str = "ready.json";
const TIMEOUT: Duration = Duration::from_secs(20);
const REDIRECTS: u32 = 5;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// A download that receives nothing for this long has stalled and ends.
const DOWNLOAD_STALL: Duration = Duration::from_secs(60);
/// The file in `<home>/updates/<version>/` `sm update apply` writes (docs/RELEASE.md, "How Supraman updates itself").
pub const APPLY_LOG: &str = "apply.log";

/// Where a check looks and what it trusts.
#[derive(Debug, Clone)]
pub struct Source {
    pub api: String,
    pub repo: String,
    /// `Err` is why there is none: no release can be trusted, so no request is sent.
    pub keys: Result<Vec<VerifyingKey>, String>,
    pub running: Version,
}

impl Source {
    /// GitHub (or [`API_VAR`]'s base) and the compiled-in release keys.
    pub fn github(running: Version) -> Self {
        let api = std::env::var(API_VAR).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| GITHUB_API.into());
        Self { api, repo: REPO.into(), keys: release_keys().map_err(|e| e.to_string()), running }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Available {
    pub manifest: Manifest,
    /// The release page.
    pub page_url: String,
    /// The manifest's `notes_url` when it is http(s), else the release page.
    pub notes_url: String,
    /// The release asset named by `manifest.zip`.
    pub zip_url: Option<String>,
}

impl Available {
    pub fn version(&self) -> &str {
        &self.manifest.version
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    UpToDate,
    Available(Available),
    Failed { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checked {
    pub at_ms: i64,
    pub outcome: Outcome,
}

/// The latest release as last answered with a 200, kept for a 304 to that answer's ETag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Release {
    Verified(Available),
    Refused { reason: String },
}

/// A release's manifest and its signature as published.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signed {
    pub manifest: String,
    pub sig: String,
}

impl Signed {
    fn verified(&self, keys: &[VerifyingKey]) -> Result<Manifest, String> {
        verify(self.manifest.as_bytes(), self.sig.as_bytes(), keys).map_err(|e| e.to_string())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    etag: Option<String>,
    release: Option<Release>,
    last: Option<Checked>,
    /// The verified release's manifest and signature, for [`prepare`]'s marker.
    signed: Option<Signed>,
}

fn dir(home: &Path) -> PathBuf {
    home.join(DIR)
}

fn load(home: &Path) -> State {
    std::fs::read(dir(home).join(STATE_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(home: &Path, state: &State) -> Result<(), String> {
    let path = dir(home).join(STATE_FILE);
    let bytes = serde_json::to_vec_pretty(state).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir(home)).and_then(|()| supraman_core::fs::write_atomic(&path, bytes)).map_err(|e| format!("{}: {e}", path.display()))
}

/// What the last check found, as kept in the home.
pub fn last(home: &Path) -> Option<Checked> {
    load(home).last
}

/// The version whose banner was dismissed.
pub fn dismissed(home: &Path) -> Option<Version> {
    Version::parse(std::fs::read_to_string(dir(home).join(DISMISSED_FILE)).ok()?.trim()).ok()
}

pub fn dismiss(home: &Path, version: &str) -> Result<(), String> {
    let path = dir(home).join(DISMISSED_FILE);
    std::fs::create_dir_all(dir(home)).and_then(|()| supraman_core::fs::write_atomic(&path, version)).map_err(|e| format!("{}: {e}", path.display()))
}

/// Whether the banner for `available` shows: not when that version or a newer one was dismissed.
pub fn shows(available: &Available, dismissed: Option<&Version>) -> bool {
    dismissed.is_none_or(|d| available.manifest.semver() > *d)
}

/// The version an install runs: `VERSION` in `exe_dir`, else `crate_version` (a local build's counts as its crate's).
pub fn running_version(crate_version: &str, exe_dir: Option<&Path>) -> Version {
    let from_file = exe_dir
        .and_then(|d| std::fs::read_to_string(d.join("VERSION")).ok())
        .and_then(|text| text.trim_start_matches('\u{feff}').lines().find_map(|l| l.strip_prefix("version ").map(|v| v.trim().to_string())))
        .and_then(|v| Version::parse(&v).ok());
    let version = from_file.or_else(|| Version::parse(crate_version).ok()).unwrap_or_else(|| Version::new(0, 0, 0));
    let pre = version.pre.as_str().as_bytes();
    let local = pre.len() > 9 && pre[..8].iter().all(u8::is_ascii_digit) && pre[8] == b'-';
    if local { Version::new(version.major, version.minor, version.patch) } else { version }
}

/// [`check`], unless `[updates] check` is off: then nothing is sent and `None` comes back.
pub fn check_if_on(home: &Path, source: &Source) -> Option<Checked> {
    if !Settings::load(home).map_or(true, |s| s.updates.check) {
        return None;
    }
    Some(check(home, source))
}

/// One check against `source`, kept in the home with the answer's ETag.
pub fn check(home: &Path, source: &Source) -> Checked {
    let mut state = load(home);
    let outcome = match &source.keys {
        Err(why) => Outcome::Failed { reason: format!("no release key to verify a release with: {why}") },
        Ok(keys) => match latest(&mut state, source, keys) {
            Ok(release) => judge(release, &source.running),
            Err(reason) => Outcome::Failed { reason },
        },
    };
    let checked = Checked { at_ms: supraman_core::time::now_ms(), outcome };
    state.last = Some(checked.clone());
    if let Err(e) = save(home, &state) {
        return Checked { outcome: Outcome::Failed { reason: format!("cannot keep the update check: {e}") }, ..checked };
    }
    checked
}

fn judge(release: &Release, running: &Version) -> Outcome {
    match release {
        Release::Verified(a) if a.manifest.semver() > *running => Outcome::Available(a.clone()),
        Release::Verified(_) => Outcome::UpToDate,
        Release::Refused { reason } => Outcome::Failed { reason: reason.clone() },
    }
}

/// The latest release, from `state` on a 304; `Err` is a failure that keeps nothing.
fn latest<'s>(state: &'s mut State, source: &Source, keys: &[VerifyingKey]) -> Result<&'s Release, String> {
    let agent = agent_following(TIMEOUT, REDIRECTS);
    let url = format!("{}/repos/{}/releases/latest", source.api.trim_end_matches('/'), source.repo);
    let mut req = agent
        .get(&url)
        .header("User-Agent", format!("Supraman/{}", source.running))
        .header("Accept", "application/vnd.github+json");
    let kept = match &state.release {
        Some(Release::Verified(_)) => state.signed.is_some(),
        Some(Release::Refused { .. }) => true,
        None => false,
    };
    if let (Some(etag), true) = (&state.etag, kept) {
        req = req.header("If-None-Match", etag);
    }
    let reply = read(req.call()).map_err(|e| format!("cannot reach {url}: {e}"))?;
    match reply.status {
        304 => state.release.as_ref().ok_or_else(|| "an unchanged answer to a check that kept nothing".to_string()),
        200 => {
            let etag = reply.headers.get("etag").and_then(|v| v.to_str().ok()).map(str::to_string);
            let (release, signed) = verified(&agent, &reply.body, source, keys)?;
            state.etag = etag;
            state.signed = signed;
            Ok(state.release.insert(release))
        }
        404 => Err("no release is published yet".into()),
        status => Err(format!("{url} answered {status}: {}", server_reason(&reply.body))),
    }
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

fn web(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// `Err` is a download that failed; a release that cannot be trusted is `Refused`.
fn verified(agent: &ureq::Agent, body: &str, source: &Source, keys: &[VerifyingKey]) -> Result<(Release, Option<Signed>), String> {
    let refused = |reason: String| Ok((Release::Refused { reason }, None));
    let gh: GhRelease = match serde_json::from_str(body) {
        Ok(gh) => gh,
        Err(e) => return refused(format!("the latest release is not a release: {e}")),
    };
    let tag = &gh.tag_name;
    if gh.draft || gh.prerelease {
        return refused(format!("release {tag} is a draft or a pre-release"));
    }
    let Some(version) = tag.strip_prefix('v').and_then(|v| Version::parse(v).ok()) else {
        return refused(format!("release {tag} is not tagged v<semver>"));
    };
    if !web(&gh.html_url) {
        return refused(format!("release {tag} has no web page"));
    }
    let asset = |name: &str| gh.assets.iter().find(|a| a.name == name).map(|a| a.browser_download_url.as_str()).filter(|u| web(u));
    let sig_name = format!("{MANIFEST_FILE}.sig");
    let (Some(manifest_url), Some(sig_url)) = (asset(MANIFEST_FILE), asset(&sig_name)) else {
        return refused(format!("release {tag} has no {MANIFEST_FILE} and {sig_name}"));
    };
    let download = |url: &str| -> Result<String, String> {
        let req = agent.get(url).header("User-Agent", format!("Supraman/{}", source.running)).header("Accept", "application/octet-stream");
        let reply = read(req.call()).map_err(|e| format!("cannot download {url}: {e}"))?;
        if reply.status != 200 {
            return Err(format!("{url} answered {}", reply.status));
        }
        Ok(reply.body)
    };
    let manifest_bytes = download(manifest_url)?;
    let sig_bytes = download(sig_url)?;
    let manifest = match verify(manifest_bytes.as_bytes(), sig_bytes.as_bytes(), keys) {
        Ok(m) => m,
        Err(e) => return refused(format!("release {tag} is not offered: {e}")),
    };
    if manifest.semver() != version {
        return refused(format!("release {tag} is not offered: its manifest is version {}", manifest.version));
    }
    let notes_url = manifest.notes_url.clone().filter(|u| web(u)).unwrap_or_else(|| gh.html_url.clone());
    let zip_url = asset(&manifest.zip).map(str::to_string);
    let signed = Signed { manifest: manifest_bytes, sig: sig_bytes };
    Ok((Release::Verified(Available { manifest, page_url: gh.html_url, notes_url, zip_url }), Some(signed)))
}

/// `<home>/updates/<version>/`: the download, the unpacked release, the helper and its log.
pub fn version_dir(home: &Path, version: &str) -> PathBuf {
    dir(home).join(version)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downloaded {
    pub zip: PathBuf,
    /// The unpacked `Supraman\` folder.
    pub release: PathBuf,
}

/// The release's zip into [`version_dir`], checked against the signed manifest and unpacked; a mismatch or `cancel` deletes it.
pub fn download(
    home: &Path,
    available: &Available,
    running: &Version,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Downloaded, String> {
    let manifest = &available.manifest;
    let Some(url) = &available.zip_url else { return Err(format!("release {} has no {}", manifest.version, manifest.zip)) };
    let folder = version_dir(home, &manifest.version);
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let zip = folder.join(&manifest.zip);
    if manifest.check_zip(&zip).is_err() {
        fetch(url, &zip, manifest.size, running, cancel, progress)?;
        if let Err(e) = manifest.check_zip(&zip) {
            let _ = std::fs::remove_file(&zip);
            let why = e.to_string().replacen(&format!("{}: ", zip.display()), "", 1);
            return Err(format!("the download does not match the signed manifest, so it was deleted ({why})"));
        }
    }
    progress(manifest.size, manifest.size);
    let release = supraman_core::install::unpack(&zip, &folder)?;
    let unpacked = running_version("0.0.0", Some(&release));
    if unpacked != manifest.semver() {
        return Err(format!("the unpacked release says version {unpacked}, its manifest {}", manifest.version));
    }
    Ok(Downloaded { zip, release })
}

fn fetch(url: &str, zip: &Path, size: u64, running: &Version, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
    let part = zip.with_extension("zip.part");
    let agent = agent_following(DOWNLOAD_TIMEOUT, REDIRECTS);
    let req = agent.get(url).header("User-Agent", format!("Supraman/{running}")).header("Accept", "application/octet-stream");
    let res = req.call().map_err(|e| format!("cannot download {url}: {e}"))?;
    if res.status() != 200 {
        return Err(format!("{url} answered {}", res.status().as_u16()));
    }
    // the reads run on their own thread, so a stalled connection never keeps Cancel waiting
    let mut body = res.into_body().into_reader();
    let (tx, chunks) = std::sync::mpsc::sync_channel::<std::io::Result<Vec<u8>>>(4);
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let read = body.read(&mut buf).map(|n| buf[..n].to_vec());
            let last = !matches!(&read, Ok(chunk) if !chunk.is_empty());
            if tx.send(read).is_err() || last {
                break;
            }
        }
    });
    let written = (|| {
        let mut file = std::fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
        let mut done = 0u64;
        let mut heard = std::time::Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("the download was cancelled".to_string());
            }
            let chunk = match chunks.recv_timeout(Duration::from_millis(200)) {
                Ok(Ok(chunk)) if chunk.is_empty() => break,
                Ok(Ok(chunk)) => chunk,
                Ok(Err(e)) => return Err(format!("cannot download {url}: {e}")),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if heard.elapsed() < DOWNLOAD_STALL => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    return Err(format!("cannot download {url}: nothing arrived for {} s", DOWNLOAD_STALL.as_secs()));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err(format!("cannot download {url}: the connection ended")),
            };
            heard = std::time::Instant::now();
            done += chunk.len() as u64;
            if done > size {
                return Err(format!("{url} sends more than the {size} bytes its manifest says"));
            }
            file.write_all(&chunk).map_err(|e| format!("{}: {e}", part.display()))?;
            progress(done, size);
        }
        file.sync_all().map_err(|e| format!("{}: {e}", part.display()))
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, zip).map_err(|e| format!("{}: {e}", zip.display()))
}

/// A release downloaded, verified, unpacked and its `sm-update.exe` staged: what the apply needs, nothing fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    pub manifest: Manifest,
    /// [`version_dir`].
    pub dir: PathBuf,
    pub zip: PathBuf,
    /// The unpacked `Supraman\` folder.
    pub release: PathBuf,
    /// The new `sm.exe`'s copy outside the install, which runs `sm update apply`.
    pub helper: PathBuf,
}

impl Ready {
    pub fn version(&self) -> &str {
        &self.manifest.version
    }
}

/// [`READY_FILE`]: the signed manifest, the names in [`version_dir`] and the sha256 of every unpacked file.
#[derive(Debug, Serialize, Deserialize)]
struct Marker {
    signed: Signed,
    zip: String,
    release: String,
    helper: String,
    files: BTreeMap<String, String>,
}

fn helper_name() -> String {
    supraman_core::platform::fs::exe_name("sm-update")
}

fn hashes(release: &Path) -> Result<BTreeMap<String, String>, String> {
    let files = supraman_core::install::file_list(release).map_err(|e| format!("{}: {e}", release.display()))?;
    files
        .into_iter()
        .map(|rel| supraman_core::update::sha256_file(&release.join(&rel)).map(|(sha, _)| (rel, sha)).map_err(|e| e.to_string()))
        .collect()
}

/// The marker in `folder` checked as the apply would need it: its signature, the zip, every unpacked file and the helper.
fn verify_ready(folder: &Path, keys: &[VerifyingKey]) -> Result<Ready, String> {
    let path = folder.join(READY_FILE);
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let marker: Marker = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let manifest = marker.signed.verified(keys)?;
    let names = (manifest.zip.as_str(), supraman_core::install::ROOT, helper_name());
    if folder.file_name().and_then(|n| n.to_str()) != Some(manifest.version.as_str()) || (marker.zip.as_str(), marker.release.as_str(), marker.helper.clone()) != names {
        return Err(format!("{} names another release than its folder", path.display()));
    }
    let ready = Ready { dir: folder.to_path_buf(), zip: folder.join(&marker.zip), release: folder.join(&marker.release), helper: folder.join(&marker.helper), manifest };
    ready.manifest.check_zip(&ready.zip).map_err(|e| e.to_string())?;
    if hashes(&ready.release)? != marker.files {
        return Err(format!("the unpacked {} changed since it was verified", ready.release.display()));
    }
    let (helper, _) = supraman_core::update::sha256_file(&ready.helper).map_err(|e| e.to_string())?;
    if marker.files.get(&supraman_core::hook_exe()) != Some(&helper) {
        return Err(format!("{} is not the release's {}", ready.helper.display(), supraman_core::hook_exe()));
    }
    Ok(ready)
}

/// The version folders newer than `running` that hold a [`READY_FILE`], newest first.
fn marked(home: &Path, running: &Version) -> Vec<(Version, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir(home)) else { return Vec::new() };
    let mut found: Vec<_> = entries
        .flatten()
        .filter_map(|e| Some((Version::parse(e.file_name().to_str()?).ok().filter(|v| v > running)?, e.path())))
        .filter(|(_, path)| path.join(READY_FILE).is_file())
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found
}

/// The newest release newer than `source.running` that [`prepare`] readied and whose files still verify; a marker that
/// no longer does is removed.
pub fn ready(home: &Path, source: &Source) -> Option<Ready> {
    let keys = source.keys.as_ref().ok()?;
    marked(home, &source.running).into_iter().find_map(|(version, folder)| match verify_ready(&folder, keys) {
        Ok(ready) => Some(ready),
        Err(why) => {
            log::warn!("update {version}: the ready release is discarded: {why}");
            let _ = std::fs::remove_file(folder.join(READY_FILE));
            None
        }
    })
}

/// [`prepare`] when it may run unasked: `[updates] check` and `download` on, `available` newer than `source.running`
/// and not dismissed, and `install` an installed release (its `VERSION`); else `None`, with nothing sent.
pub fn prepare_if_on(
    home: &Path,
    available: &Available,
    source: &Source,
    install: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Option<Result<Ready, String>> {
    let on = Settings::load(home).map_or(true, |s| s.updates.check && s.updates.download);
    let wanted = available.manifest.semver() > source.running && shows(available, dismissed(home).as_ref());
    if !on || !wanted || available.zip_url.is_none() || !install.join(supraman_core::install::VERSION).is_file() {
        return None;
    }
    Some(prepare(home, available, source, cancel, progress))
}

/// `available` ready to apply: a marker that still verifies is taken as it is; else the zip is downloaded (a verified one
/// already there is kept), checked, unpacked, `sm-update.exe` staged and [`READY_FILE`] written last. Older ready
/// versions are pruned.
pub fn prepare(home: &Path, available: &Available, source: &Source, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Result<Ready, String> {
    let keys = source.keys.as_ref().map_err(|why| format!("no release key to verify a release with: {why}"))?;
    let folder = version_dir(home, available.version());
    let marker = folder.join(READY_FILE);
    if marker.is_file() {
        match verify_ready(&folder, keys) {
            Ok(ready) if ready.manifest == available.manifest => return Ok(ready),
            Ok(_) => log::warn!("update {}: the ready release is another manifest's", available.version()),
            Err(why) => log::warn!("update {}: the ready release is discarded: {why}", available.version()),
        }
        std::fs::remove_file(&marker).map_err(|e| format!("{}: {e}", marker.display()))?;
    }
    let signed = load(home)
        .signed
        .filter(|s| s.verified(keys).is_ok_and(|m| m == available.manifest))
        .ok_or_else(|| format!("the signed manifest of {} is not kept; the next check fetches it", available.version()))?;
    let downloaded = download(home, available, &source.running, cancel, progress)?;
    let helper = folder.join(helper_name());
    let sm = downloaded.release.join(supraman_core::hook_exe());
    std::fs::copy(&sm, &helper).map_err(|e| format!("cannot copy {} to {}: {e}", sm.display(), helper.display()))?;
    let files = hashes(&downloaded.release)?;
    let written = Marker { signed, zip: available.manifest.zip.clone(), release: supraman_core::install::ROOT.into(), helper: helper_name(), files };
    let bytes = serde_json::to_vec_pretty(&written).map_err(|e| e.to_string())?;
    supraman_core::fs::write_atomic(&marker, bytes).map_err(|e| format!("{}: {e}", marker.display()))?;
    prune_downloads(home, &source.running);
    Ok(Ready { manifest: available.manifest.clone(), dir: folder, zip: downloaded.zip, release: downloaded.release, helper })
}

/// Removes the `<home>/updates/<version>` folders of versions older than `running`, and those older than the newest
/// version with a [`READY_FILE`].
pub fn prune_downloads(home: &Path, running: &Version) {
    let Ok(entries) = std::fs::read_dir(dir(home)) else { return };
    let newest = marked(home, running).into_iter().next().map(|(v, _)| v);
    for entry in entries.flatten() {
        let Some(version) = entry.file_name().to_str().and_then(|n| Version::parse(n).ok()) else { continue };
        let older = version < *running || (version > *running && newest.as_ref().is_some_and(|n| version < *n));
        if older && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Why the last apply of a version newer than `running` failed, from its [`APPLY_LOG`].
pub fn failed_apply(home: &Path, running: &Version) -> Option<(Version, String)> {
    let entries = std::fs::read_dir(dir(home)).ok()?;
    let mut failed: Vec<(Version, String)> = entries
        .flatten()
        .filter_map(|e| {
            let version = Version::parse(e.file_name().to_str()?).ok().filter(|v| v > running)?;
            let log = std::fs::read_to_string(e.path().join(APPLY_LOG)).ok()?;
            let why = log.lines().rev().find_map(|l| l.split_once(" failed: ").map(|(_, why)| why.to_string()))?;
            let after = log.lines().rev().take_while(|l| !l.contains(" failed: ")).any(|l| l.ends_with(" done"));
            (!after).then_some((version, why))
        })
        .collect();
    failed.sort();
    failed.pop()
}

#[cfg(test)]
mod tests {
    use supraman_core::update::{SigningKey, sign};

    use super::*;
    use crate::fake::{Answer, FakeWorkman};

    const LATEST: &str = "/repos/getsupraman/supraman/releases/latest";
    const MANIFEST_AT: &str = "/download/supraman-update.json";
    const SIG_AT: &str = "/download/supraman-update.json.sig";

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn manifest(version: &str) -> Manifest {
        Manifest {
            version: version.into(),
            commit: "c52996b".into(),
            zip: format!("Supraman-{version}.zip"),
            sha256: "ab".repeat(32),
            size: 9,
            published: "2026-11-02T10:00:00Z".into(),
            notes_url: Some("https://example.test/notes".into()),
        }
    }

    fn release(base: &str, tag: &str) -> String {
        serde_json::json!({
            "tag_name": tag,
            "html_url": format!("{base}/releases/{tag}"),
            "body": "notes",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "supraman-update.json", "browser_download_url": format!("{base}{MANIFEST_AT}")},
                {"name": "supraman-update.json.sig", "browser_download_url": format!("{base}{SIG_AT}")},
                {"name": format!("Supraman-{}.zip", tag.trim_start_matches('v')), "browser_download_url": format!("{base}/download/zip")},
            ],
        })
        .to_string()
    }

    /// A fake serving release `tag` with a manifest of `version` signed by `signer`.
    fn serve(tag: &str, version: &str, signer: &SigningKey) -> FakeWorkman {
        let fake = FakeWorkman::start(Vec::new());
        let base = fake.base().to_string();
        let bytes = manifest(version).to_bytes();
        fake.set(LATEST, Answer::json(release(&base, tag)).api(None).header("ETag", "\"e1\""));
        fake.set(MANIFEST_AT, Answer::text(String::from_utf8(bytes.clone()).unwrap()).api(None));
        fake.set(SIG_AT, Answer::text(String::from_utf8(sign(&bytes, signer)).unwrap()).api(None));
        fake
    }

    fn source(fake: &FakeWorkman, running: &str) -> Source {
        Source { api: fake.base().into(), repo: REPO.into(), keys: Ok(vec![key(1).verifying_key()]), running: Version::parse(running).unwrap() }
    }

    fn failed(outcome: &Outcome) -> &str {
        match outcome {
            Outcome::Failed { reason } => reason,
            other => panic!("not a failure: {other:?}"),
        }
    }

    #[test]
    fn a_newer_signed_release_is_available() {
        let home = tempfile::tempdir().unwrap();
        let fake = serve("v0.2.0", "0.2.0", &key(1));
        let checked = check(home.path(), &source(&fake, "0.1.0"));
        let Outcome::Available(a) = &checked.outcome else { panic!("{checked:?}") };
        assert_eq!(a.version(), "0.2.0");
        assert_eq!(a.notes_url, "https://example.test/notes");
        assert_eq!(a.page_url, format!("{}/releases/v0.2.0", fake.base()));
        assert_eq!(a.zip_url.as_deref(), Some(format!("{}/download/zip", fake.base()).as_str()));
        assert_eq!(last(home.path()), Some(checked));

        let seen = fake.seen();
        assert_eq!(seen.iter().map(|s| s.target.as_str()).collect::<Vec<_>>(), [LATEST, MANIFEST_AT, SIG_AT]);
        assert_eq!(seen[0].header("user-agent"), Some("Supraman/0.1.0"));
        assert_eq!(seen[0].header("accept"), Some("application/vnd.github+json"));
        assert_eq!(seen[0].header("if-none-match"), None);
    }

    #[test]
    fn an_asset_behind_a_redirect_is_followed() {
        let home = tempfile::tempdir().unwrap();
        let fake = serve("v0.2.0", "0.2.0", &key(1));
        let bytes = manifest("0.2.0").to_bytes();
        fake.set("/cdn/manifest", Answer::text(String::from_utf8(bytes).unwrap()).api(None));
        fake.set(MANIFEST_AT, Answer::status(302, "").api(None).header("Location", format!("{}/cdn/manifest", fake.base())));
        assert!(matches!(check(home.path(), &source(&fake, "0.1.0")).outcome, Outcome::Available(_)));
        assert!(fake.seen().iter().any(|s| s.target == "/cdn/manifest"));
    }

    #[test]
    fn the_same_or_an_older_release_is_up_to_date() {
        for running in ["0.2.0", "0.3.1"] {
            let home = tempfile::tempdir().unwrap();
            let fake = serve("v0.2.0", "0.2.0", &key(1));
            assert_eq!(check(home.path(), &source(&fake, running)).outcome, Outcome::UpToDate, "running {running}");
        }
    }

    #[test]
    fn a_manifest_of_another_version_than_the_tag_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let fake = serve("v0.2.0", "0.3.0", &key(1));
        let checked = check(home.path(), &source(&fake, "0.1.0"));
        assert!(failed(&checked.outcome).contains("its manifest is version 0.3.0"), "{checked:?}");
    }

    #[test]
    fn a_release_signed_by_another_key_is_not_offered() {
        let home = tempfile::tempdir().unwrap();
        let fake = serve("v0.2.0", "0.2.0", &key(2));
        let checked = check(home.path(), &source(&fake, "0.1.0"));
        assert!(failed(&checked.outcome).contains("not offered"), "{checked:?}");
    }

    #[test]
    fn a_draft_or_a_release_without_its_manifest_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let fake = serve("v0.2.0", "0.2.0", &key(1));
        let mut draft: serde_json::Value = serde_json::from_str(&release(fake.base(), "v0.2.0")).unwrap();
        draft["prerelease"] = true.into();
        fake.set(LATEST, Answer::json(draft.to_string()).api(None));
        assert!(failed(&check(home.path(), &source(&fake, "0.1.0")).outcome).contains("pre-release"));

        draft["prerelease"] = false.into();
        draft["assets"] = serde_json::json!([]);
        fake.set(LATEST, Answer::json(draft.to_string()).api(None));
        assert!(failed(&check(home.path(), &source(&fake, "0.1.0")).outcome).contains("has no supraman-update.json"));
    }

    #[test]
    fn an_unchanged_answer_reuses_the_kept_release_without_a_download() {
        let home = tempfile::tempdir().unwrap();
        let fake = serve("v0.2.0", "0.2.0", &key(1));
        check(home.path(), &source(&fake, "0.2.0"));
        fake.set(LATEST, Answer::status(304, "").api(None));
        let before = fake.seen().len();

        assert_eq!(check(home.path(), &source(&fake, "0.2.0")).outcome, Outcome::UpToDate);
        let Outcome::Available(a) = check(home.path(), &source(&fake, "0.1.0")).outcome else { panic!("the kept release is newer than 0.1.0") };
        assert_eq!(a.version(), "0.2.0");

        let seen = &fake.seen()[before..];
        assert_eq!(seen.iter().map(|s| s.target.as_str()).collect::<Vec<_>>(), [LATEST, LATEST]);
        assert!(seen.iter().all(|s| s.header("if-none-match") == Some("\"e1\"")), "{seen:?}");
    }

    #[test]
    fn checking_off_sends_no_request() {
        let home = tempfile::tempdir().unwrap();
        let fake = serve("v0.2.0", "0.2.0", &key(1));
        Settings::update(home.path(), |s| s.updates.check = false).unwrap();
        assert_eq!(check_if_on(home.path(), &source(&fake, "0.1.0")), None);
        assert_eq!(fake.seen().len(), 0);

        Settings::update(home.path(), |s| s.updates.check = true).unwrap();
        assert!(matches!(check_if_on(home.path(), &source(&fake, "0.1.0")).map(|c| c.outcome), Some(Outcome::Available(_))));
        assert_eq!(fake.seen().len(), 3);
    }

    #[test]
    fn no_release_key_sends_no_request() {
        let home = tempfile::tempdir().unwrap();
        let fake = serve("v0.2.0", "0.2.0", &key(1));
        let source = Source { keys: Err("the placeholder".into()), ..source(&fake, "0.1.0") };
        assert!(failed(&check(home.path(), &source).outcome).contains("the placeholder"));
        assert_eq!(fake.seen().len(), 0);
    }

    #[test]
    fn an_unreachable_server_is_a_failure() {
        let home = tempfile::tempdir().unwrap();
        let source = Source {
            api: crate::closed_base(),
            repo: REPO.into(),
            keys: Ok(vec![key(1).verifying_key()]),
            running: Version::new(0, 1, 0),
        };
        let checked = check(home.path(), &source);
        assert!(failed(&checked.outcome).starts_with("cannot reach"), "{checked:?}");
        assert_eq!(last(home.path()), Some(checked));
    }

    #[test]
    fn a_dismissed_version_hides_until_a_newer_one() {
        let home = tempfile::tempdir().unwrap();
        let fake = serve("v0.2.0", "0.2.0", &key(1));
        let Outcome::Available(a) = check(home.path(), &source(&fake, "0.1.0")).outcome else { panic!() };
        assert!(shows(&a, dismissed(home.path()).as_ref()));
        dismiss(home.path(), "0.2.0").unwrap();
        assert!(!shows(&a, dismissed(home.path()).as_ref()));
        let newer = Available { manifest: manifest("0.2.1"), ..a };
        assert!(shows(&newer, dismissed(home.path()).as_ref()));
    }

    #[test]
    fn the_running_version_is_the_install_s_else_the_crate_s() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(running_version("0.1.0", Some(dir.path())), Version::new(0, 1, 0));
        std::fs::write(dir.path().join("VERSION"), "\u{feff}version 0.4.2\r\ncommit abc\r\n").unwrap();
        assert_eq!(running_version("0.1.0", Some(dir.path())), Version::new(0, 4, 2));
        std::fs::write(dir.path().join("VERSION"), "version 0.1.0-20261102-c52996bdeadb-dirty\n").unwrap();
        assert_eq!(running_version("0.1.0", Some(dir.path())), Version::new(0, 1, 0));
    }

    fn release_zip(version: &str) -> Vec<u8> {
        use std::io::Write as _;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in [("Supraman/VERSION", format!("version {version}\n").into_bytes()), ("Supraman/sm.exe", vec![7u8; 200_000])] {
            w.start_file(name, options).unwrap();
            w.write_all(&bytes).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// Release `version`'s zip served at `/download/zip` (behind a redirect), and what the check would offer.
    fn offered(fake: &FakeWorkman, version: &str, zip: &[u8]) -> Available {
        let (sha256, size) = {
            let tmp = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(tmp.path(), zip).unwrap();
            supraman_core::update::sha256_file(tmp.path()).unwrap()
        };
        fake.set("/cdn/zip", Answer::bytes(zip.to_vec()));
        fake.set("/download/zip", Answer::status(302, "").api(None).header("Location", format!("{}/cdn/zip", fake.base())));
        Available {
            manifest: Manifest { sha256, size, ..manifest(version) },
            page_url: format!("{}/releases/v{version}", fake.base()),
            notes_url: String::new(),
            zip_url: Some(format!("{}/download/zip", fake.base())),
        }
    }

    #[test]
    fn a_download_is_checked_against_the_manifest_and_unpacked_with_progress() {
        let home = tempfile::tempdir().unwrap();
        let fake = FakeWorkman::start(Vec::new());
        let available = offered(&fake, "0.2.0", &release_zip("0.2.0"));
        let mut seen = Vec::new();
        let got = download(home.path(), &available, &Version::new(0, 1, 0), &AtomicBool::new(false), &mut |d, t| seen.push((d, t))).unwrap();
        assert_eq!(got.release, version_dir(home.path(), "0.2.0").join("Supraman"));
        assert_eq!(std::fs::read(got.release.join("sm.exe")).unwrap().len(), 200_000);
        assert!(seen.len() > 1 && seen.windows(2).all(|w| w[0].0 <= w[1].0), "{seen:?}");
        assert_eq!(seen.last(), Some(&(available.manifest.size, available.manifest.size)));
        let get = fake.seen().into_iter().find(|s| s.target == "/download/zip").unwrap();
        assert_eq!(get.header("user-agent"), Some("Supraman/0.1.0"));

        let before = fake.seen().len();
        download(home.path(), &available, &Version::new(0, 1, 0), &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        assert_eq!(fake.seen().len(), before, "a verified zip already there is not downloaded again");
    }

    #[test]
    fn a_zip_that_does_not_match_the_signed_manifest_is_deleted_and_refused() {
        let home = tempfile::tempdir().unwrap();
        let fake = FakeWorkman::start(Vec::new());
        let mut available = offered(&fake, "0.2.0", &release_zip("0.2.0"));
        available.manifest.sha256 = "cd".repeat(32);
        let err = download(home.path(), &available, &Version::new(0, 1, 0), &AtomicBool::new(false), &mut |_, _| {}).unwrap_err();
        assert!(err.contains("does not match the signed manifest") && err.contains("sha256"), "{err}");
        let dir = version_dir(home.path(), "0.2.0");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "neither the zip nor an unpacked folder is kept");

        available.manifest.sha256 = offered(&fake, "0.2.0", &release_zip("0.2.0")).manifest.sha256;
        available.manifest.size -= 1;
        let err = download(home.path(), &available, &Version::new(0, 1, 0), &AtomicBool::new(false), &mut |_, _| {}).unwrap_err();
        assert!(err.contains("more than"), "{err}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn a_release_whose_version_file_differs_from_its_manifest_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let fake = FakeWorkman::start(Vec::new());
        let mut available = offered(&fake, "0.2.0", &release_zip("0.3.0"));
        available.manifest.version = "0.2.0".into();
        let err = download(home.path(), &available, &Version::new(0, 1, 0), &AtomicBool::new(false), &mut |_, _| {}).unwrap_err();
        assert!(err.contains("says version 0.3.0"), "{err}");
    }

    #[test]
    fn a_cancelled_download_keeps_nothing() {
        let home = tempfile::tempdir().unwrap();
        let fake = FakeWorkman::start(Vec::new());
        let zip = release_zip("0.2.0");
        let available = offered(&fake, "0.2.0", &zip);
        fake.set("/cdn/zip", Answer::bytes(zip).paced(16 * 1024, Duration::from_millis(20)));
        let cancel = AtomicBool::new(false);
        let err = download(home.path(), &available, &Version::new(0, 1, 0), &cancel, &mut |done, _| {
            if done > 0 {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(std::fs::read_dir(version_dir(home.path(), "0.2.0")).unwrap().count(), 0);
    }

    #[test]
    fn older_downloads_go_and_a_failed_apply_of_a_newer_one_is_reported() {
        let home = tempfile::tempdir().unwrap();
        for v in ["0.1.0", "0.2.0", "0.3.0", "notes"] {
            std::fs::create_dir_all(version_dir(home.path(), v)).unwrap();
        }
        let log = |v: &str, text: &str| std::fs::write(version_dir(home.path(), v).join(APPLY_LOG), text).unwrap();
        log("0.3.0", "t apply a over b\nt failed: supraman.exe is locked and cannot be renamed aside: denied\nt undid Added\n");
        log("0.2.0", "t failed: x\nt apply again\nt done\n");
        prune_downloads(home.path(), &Version::new(0, 2, 0));
        let left: Vec<String> = std::fs::read_dir(dir(home.path())).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["0.2.0", "0.3.0", "notes"]);
        let (v, why) = failed_apply(home.path(), &Version::new(0, 2, 0)).unwrap();
        assert_eq!(v, Version::new(0, 3, 0));
        assert!(why.starts_with("supraman.exe is locked"), "{why}");
        assert_eq!(failed_apply(home.path(), &Version::new(0, 3, 0)), None);
        assert_eq!(failed_apply(home.path(), &Version::new(0, 1, 0)).map(|(v, _)| v), Some(Version::new(0, 3, 0)));
    }

    /// Release `version` of `zip` on `fake` as a check finds it, its manifest signed by `key(1)`.
    fn serve_zip(fake: &FakeWorkman, version: &str, zip: &[u8]) {
        let base = fake.base().to_string();
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), zip).unwrap();
        let (sha256, size) = supraman_core::update::sha256_file(tmp.path()).unwrap();
        let bytes = Manifest { sha256, size, ..manifest(version) }.to_bytes();
        fake.set(LATEST, Answer::json(release(&base, &format!("v{version}"))).api(None));
        fake.set(MANIFEST_AT, Answer::text(String::from_utf8(bytes.clone()).unwrap()).api(None));
        fake.set(SIG_AT, Answer::text(String::from_utf8(sign(&bytes, &key(1))).unwrap()).api(None));
        fake.set("/download/zip", Answer::bytes(zip.to_vec()));
    }

    fn found(home: &Path, source: &Source) -> Available {
        match check(home, source).outcome {
            Outcome::Available(a) => a,
            other => panic!("{other:?}"),
        }
    }

    fn installed() -> tempfile::TempDir {
        let install = tempfile::tempdir().unwrap();
        std::fs::write(install.path().join("VERSION"), "version 0.1.0\n").unwrap();
        install
    }

    fn zips_fetched(fake: &FakeWorkman) -> usize {
        fake.seen().iter().filter(|s| s.target == "/download/zip").count()
    }

    fn prepared(home: &Path, available: &Available, source: &Source, install: &Path) -> Option<Result<Ready, String>> {
        prepare_if_on(home, available, source, install, &AtomicBool::new(false), &mut |_, _| {})
    }

    #[test]
    fn a_newer_release_found_is_downloaded_verified_unpacked_and_marked_ready() {
        let (home, install) = (tempfile::tempdir().unwrap(), installed());
        let fake = FakeWorkman::start(Vec::new());
        serve_zip(&fake, "0.2.0", &release_zip("0.2.0"));
        let source = source(&fake, "0.1.0");
        let available = found(home.path(), &source);

        let got = prepared(home.path(), &available, &source, install.path()).unwrap().unwrap();
        let folder = version_dir(home.path(), "0.2.0");
        assert_eq!((got.version(), &got.release, &got.helper), ("0.2.0", &folder.join("Supraman"), &folder.join(helper_name())));
        assert_eq!(std::fs::read(&got.helper).unwrap(), std::fs::read(got.release.join("sm.exe")).unwrap());
        let marker: serde_json::Value = serde_json::from_slice(&std::fs::read(folder.join(READY_FILE)).unwrap()).unwrap();
        assert_eq!(serde_json::from_str::<Manifest>(marker["signed"]["manifest"].as_str().unwrap()).unwrap().version, "0.2.0");
        assert_eq!((marker["zip"].as_str(), marker["release"].as_str()), (Some("Supraman-0.2.0.zip"), Some("Supraman")));
        assert_eq!(ready(home.path(), &source), Some(got));
        assert_eq!(zips_fetched(&fake), 1);
    }

    #[test]
    fn a_ready_release_is_taken_with_no_request_and_no_unpack() {
        let (home, install) = (tempfile::tempdir().unwrap(), installed());
        let fake = FakeWorkman::start(Vec::new());
        serve_zip(&fake, "0.2.0", &release_zip("0.2.0"));
        let source = source(&fake, "0.1.0");
        let available = found(home.path(), &source);
        let first = prepared(home.path(), &available, &source, install.path()).unwrap().unwrap();
        let unpacked = std::fs::metadata(first.release.join("sm.exe")).unwrap().modified().unwrap();
        let before = fake.seen().len();

        let again = prepare(home.path(), &available, &source, &AtomicBool::new(false), &mut |_, _| panic!("no download")).unwrap();
        assert_eq!(again, first);
        assert_eq!(fake.seen().len(), before, "nothing is requested for a ready release");
        assert_eq!(std::fs::metadata(first.release.join("sm.exe")).unwrap().modified().unwrap(), unpacked, "nothing is unpacked again");
    }

    #[test]
    fn a_ready_release_whose_files_changed_is_discarded_and_prepared_again() {
        let (home, install) = (tempfile::tempdir().unwrap(), installed());
        let fake = FakeWorkman::start(Vec::new());
        serve_zip(&fake, "0.2.0", &release_zip("0.2.0"));
        let source = source(&fake, "0.1.0");
        let available = found(home.path(), &source);
        let first = prepared(home.path(), &available, &source, install.path()).unwrap().unwrap();
        let marker = first.dir.join(READY_FILE);

        let tamper: [(&str, fn(&Ready) -> PathBuf); 4] = [
            ("an unpacked file", |r| r.release.join("sm.exe")),
            ("an extra unpacked file", |r| r.release.join("extra.dll")),
            ("the helper", |r| r.helper.clone()),
            ("the zip", |r| r.zip.clone()),
        ];
        for (what, path) in tamper {
            std::fs::write(path(&first), b"changed").unwrap();
            assert_eq!(ready(home.path(), &source), None, "{what}");
            assert!(!marker.exists(), "{what}: the marker is removed");
            let fetched = zips_fetched(&fake);
            let again = prepared(home.path(), &available, &source, install.path()).unwrap().unwrap();
            assert_eq!(again, first, "{what}");
            assert_eq!(zips_fetched(&fake), fetched + usize::from(what == "the zip"), "{what}");
            assert_eq!(ready(home.path(), &source), Some(first.clone()), "{what}");
        }
    }

    #[test]
    fn nothing_is_downloaded_when_off_dismissed_not_newer_or_not_installed() {
        let fake = FakeWorkman::start(Vec::new());
        serve_zip(&fake, "0.2.0", &release_zip("0.2.0"));
        let source = source(&fake, "0.1.0");
        let install = installed();
        let cases: [(&str, fn(&Path)); 3] = [
            ("check off", |home| drop(Settings::update(home, |s| s.updates.check = false).unwrap())),
            ("download off", |home| drop(Settings::update(home, |s| s.updates.download = false).unwrap())),
            ("dismissed", |home| dismiss(home, "0.2.0").unwrap()),
        ];
        for (what, set) in cases {
            let home = tempfile::tempdir().unwrap();
            let available = found(home.path(), &source);
            set(home.path());
            assert_eq!(prepared(home.path(), &available, &source, install.path()), None, "{what}");
        }
        let home = tempfile::tempdir().unwrap();
        let available = found(home.path(), &source);
        let dev = tempfile::tempdir().unwrap();
        assert_eq!(prepared(home.path(), &available, &source, dev.path()), None, "no VERSION");
        let same = Source { running: Version::new(0, 2, 0), ..source.clone() };
        assert_eq!(prepared(home.path(), &available, &same, install.path()), None, "not newer");
        assert_eq!(zips_fetched(&fake), 0);
        assert!(!version_dir(home.path(), "0.2.0").exists());
    }

    #[test]
    fn an_older_ready_release_goes_when_a_newer_one_is_ready() {
        let (home, install) = (tempfile::tempdir().unwrap(), installed());
        let fake = FakeWorkman::start(Vec::new());
        let source = source(&fake, "0.1.0");
        serve_zip(&fake, "0.2.0", &release_zip("0.2.0"));
        let older = prepared(home.path(), &found(home.path(), &source), &source, install.path()).unwrap().unwrap();
        std::fs::create_dir_all(version_dir(home.path(), "0.1.0")).unwrap();

        serve_zip(&fake, "0.3.0", &release_zip("0.3.0"));
        let newer = prepared(home.path(), &found(home.path(), &source), &source, install.path()).unwrap().unwrap();
        assert!(!older.dir.exists(), "the older ready version is pruned");
        assert!(version_dir(home.path(), "0.1.0").exists(), "the running version's folder stays");
        assert_eq!(ready(home.path(), &source), Some(newer));
    }
}
