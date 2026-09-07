//! Registration of a workspace with herdr.
//!
//! herdr owns panes, agent processes and agent state; muster owns directories
//! and bookmarks. The label is the join key between them, so herdr shows agent
//! state under the same name `muster ls` shows content under.
//!
//! Every call here is best effort. muster runs without herdr.
//!
//! `herdr worktree` is never used: it is git specific and fails against a jj
//! workspace, which has no `.git`.

use std::path::Path;
use std::process::Command;

/// The herdr command line. Named through the environment so a test run can
/// point muster at a binary that is not there and exercise the absent-herdr
/// path.
fn binary() -> String {
    std::env::var("MUSTER_HERDR").unwrap_or_else(|_| "herdr".to_string())
}

/// Registers a workspace and returns the herdr workspace id when herdr
/// answered with one.
pub fn register(path: &Path, label: &str) -> Option<String> {
    let out = Command::new(binary())
        .args(["workspace", "create"])
        .arg("--cwd")
        .arg(path)
        .arg("--label")
        .arg(label)
        // A workspace is created for an agent that is already running
        // somewhere else; stealing the human's focus is not part of that.
        .arg("--no-focus")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let body: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    body.pointer("/result/workspace/workspace_id")?
        .as_str()
        .map(str::to_string)
}

/// Closes a registered workspace, so a discarded session leaves no pane
/// behind. Silent when herdr is absent or the workspace is already gone.
pub fn close(id: &str) {
    let _ = Command::new(binary())
        .args(["workspace", "close", id])
        .output();
}
