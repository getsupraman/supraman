//! The sessions Supraman started for a tab in claude's background host, by claude's session id: what labels them
//! interactive whatever claude's `kind`, tells asleep from stopped, and reopens their tabs by a bare attach.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use supraman_claude::{Claude, ClaudeError, LaunchSpec, Session};
use supraman_core::store::{JsonStore, Save};

/// How long a launched session may take to show in claude's listing.
const LISTED_WITHIN: Duration = Duration::from_secs(10);

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct File {
    sessions: BTreeMap<String, Started>,
}

/// One session Supraman started: its attach id, its name, and the [+] tab's key in `hands.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand: Option<String>,
    /// Supraman stopped it: not asleep.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
}

#[derive(Debug, Default)]
pub struct Hosted(JsonStore<File>);

impl Hosted {
    pub fn path(home: &Path) -> PathBuf {
        home.join("hosted.json")
    }

    pub fn load(home: Option<&Path>) -> (Self, Option<String>) {
        let (store, notice) = JsonStore::load(home.map(Self::path), "Supraman's background sessions show as background ones and reopen as resumes");
        (Self(store), notice)
    }

    pub fn get(&self, session_id: &str) -> Option<&Started> {
        self.0.get().sessions.get(session_id)
    }

    pub fn session_ids(&self) -> std::collections::HashSet<String> {
        self.0.get().sessions.keys().cloned().collect()
    }

    pub fn started(&self, session_id: &str) -> bool {
        self.get(session_id).is_some()
    }

    pub fn stopped(&self, session_id: &str) -> bool {
        self.get(session_id).is_some_and(|s| s.stopped)
    }

    /// The [+] tabs' keys of every session here: their tokens and configs outlive the tab.
    pub fn hands(&self) -> Vec<String> {
        self.0.get().sessions.values().filter_map(|s| s.hand.clone()).collect()
    }

    pub fn add(&mut self, session_id: &str, started: Started) -> Option<Save> {
        self.0.edit(|f| f.sessions.insert(session_id.to_string(), started.clone()).as_ref() != Some(&started))
    }

    /// The sessions recorded before this store was read join the file's.
    pub fn absorb(&mut self, early: &Hosted) -> Option<Save> {
        self.0.edit(|f| {
            let before = f.sessions.clone();
            f.sessions.extend(early.0.get().sessions.clone());
            f.sessions != before
        })
    }

    /// Supraman stopped `session_id`, or woke it again.
    pub fn set_stopped(&mut self, session_id: &str, stopped: bool) -> Option<Save> {
        self.0.edit(|f| f.sessions.get_mut(session_id).is_some_and(|s| std::mem::replace(&mut s.stopped, stopped) != stopped))
    }
}

/// Why the host did not take a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub why: String,
    /// The folder claude has to trust first ([`supraman_claude::trust_root`]).
    pub untrusted: Option<PathBuf>,
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Self { why, untrusted: None }
    }
}

fn refused(e: ClaudeError) -> Refused {
    let untrusted = match &e {
        ClaudeError::TrustNeeded { cwd } => Some(supraman_claude::trust_root(cwd).unwrap_or_else(|_| cwd.clone())),
        _ => None,
    };
    Refused { why: e.to_string(), untrusted }
}

/// `spec` started in claude's background host (blocks), under a name no row holds, and its row once the host lists it.
pub fn launch(claude: &Claude, mut spec: LaunchSpec) -> Result<Session, Refused> {
    let rows = claude.list_sessions().map_err(refused)?;
    if supraman_claude::name_taken(&rows, &spec.name) {
        spec.name = format!("{}-{}", spec.name, supraman_core::time::hex6());
    }
    claude.launch_unchecked(&spec).map_err(refused)?;
    let listed = claude.find_by_name(&spec.name, LISTED_WITHIN).map_err(refused)?;
    listed.into_iter().next().ok_or_else(|| format!("claude's background host never listed {} within {} s", spec.name, LISTED_WITHIN.as_secs()).into())
}

/// The PowerShell command a hosted [+] tab runs (C113): `claude attach <id>`, nothing else.
pub fn attach_command(claude: &Claude, id: &str) -> String {
    let quote = supraman_core::platform::shell::quote;
    let argv: Vec<String> = supraman_claude::attach_argv(id).iter().map(|a| quote(a)).collect();
    format!("& {} {}", quote(&claude.program.to_string_lossy()), argv.join(" "))
}

#[cfg(test)]
mod tests;
