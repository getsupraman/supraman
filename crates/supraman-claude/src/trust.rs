//! A folder's trust, read and recorded only through claude itself (docs/LEARNINGS.md "how claude records a folder's trust").

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use supraman_core::paths::{git_at, main_checkout, on_disk, path_key};
use supraman_core::process::{self, Kill};

use crate::launch::{classify, not_run};
use crate::{Claude, ClaudeError, Result};

const TRUST_TIMEOUT: Duration = Duration::from_secs(20);

/// `--setting-sources user` and `--strict-mcp-config` keep the folder's own hooks and servers from running before it is trusted.
const HANDSHAKE: [&str; 10] = [
    "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--setting-sources", "user", "--strict-mcp-config",
    "--no-session-persistence",
];

/// Whether claude trusts `root`, the folder whose trust counts for the one asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trust {
    pub root: PathBuf,
    pub trusted: bool,
}

#[derive(Deserialize)]
struct Answer {
    trusted: bool,
    root: PathBuf,
}

/// The folder claude keys `folder`'s trust by, as the disk spells it: its git root, a linked worktree's main checkout,
/// else `folder` itself.
pub fn trust_root(folder: &Path) -> Result<PathBuf> {
    let spelled = |path: &Path| on_disk(path).map_err(|source| ClaudeError::NoFolder { folder: path.to_path_buf(), source });
    let folder = spelled(folder)?;
    let root = main_checkout(&folder).or_else(|| Some(git_at(&folder)?.parent()?.to_path_buf()));
    root.map_or(Ok(folder), |root| spelled(&root))
}

impl Claude {
    /// What `claude workspace-trust --json` says of `folder`'s [`trust_root`]; blocks, starts no session.
    pub fn trust_state(&self, folder: &Path) -> Result<Trust> {
        let root = trust_root(folder)?;
        let out = self.run_in(&["workspace-trust", "--json"], Some(&root), TRUST_TIMEOUT)?;
        let answer: Answer = serde_json::from_str(out.trim()).map_err(|_| ClaudeError::BadTrustAnswer(out.trim().to_string()))?;
        if path_key(&answer.root) != path_key(&root) {
            return Err(ClaudeError::OtherTrustRoot { asked: root, root: answer.root });
        }
        Ok(Trust { root, trusted: answer.trusted })
    }

    /// Has claude record trust of `root`, a [`trust_root`] the user confirmed, then reads it back; blocks.
    pub fn trust(&self, root: &Path) -> Result<()> {
        let before = self.trust_state(root)?;
        if path_key(&before.root) != path_key(root) {
            return Err(ClaudeError::OtherTrustRoot { asked: root.to_path_buf(), root: before.root });
        }
        if before.trusted {
            return Ok(());
        }
        let root = before.root;
        let not_recorded = |why: &str| ClaudeError::TrustNotRecorded { root: root.clone(), why: why.to_string() };
        if !self.attest(&root)? {
            return Err(not_recorded("its handshake did not say so"));
        }
        if !self.trust_state(&root)?.trusted {
            return Err(not_recorded("it still reads as not trusted"));
        }
        Ok(())
    }

    /// The SDK's `initialize` with `workspaceTrust`, run in `root`; whether claude answered that it recorded it.
    fn attest(&self, root: &Path) -> Result<bool> {
        let mut line = serde_json::json!({
            "type": "control_request",
            "request_id": "r1",
            "request": { "subtype": "initialize", "workspaceTrust": { "accepted": true, "directory": root.to_string_lossy() } },
        })
        .to_string();
        line.push('\n');
        let mut cmd = process::command(&self.program);
        cmd.args(HANDSHAKE).current_dir(root);
        let mut answered = |stdout: &[u8]| response(&String::from_utf8_lossy(stdout)).is_some();
        let out = process::run_asked(&mut cmd, line.into_bytes(), &mut answered, TRUST_TIMEOUT, Kill::Child)
            .map_err(|e| not_run(format!("{} -p", self.program.display()), e))?;
        match classify(&out) {
            Some(e) => Err(e),
            None => Ok(response(&out.stdout).is_some_and(|r| recorded(&r))),
        }
    }
}

/// The `control_response` among the stream's whole lines.
fn response(stdout: &str) -> Option<Value> {
    stdout.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|v| v["type"] == "control_response")
}

/// `"workspace_trust_recorded": true` at any depth of the answer.
fn recorded(answer: &Value) -> bool {
    match answer {
        Value::Object(fields) => fields.iter().any(|(k, v)| (k == "workspace_trust_recorded" && *v == Value::Bool(true)) || recorded(v)),
        Value::Array(items) => items.iter().any(recorded),
        _ => false,
    }
}
