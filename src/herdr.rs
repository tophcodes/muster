//! Registration of a workspace with herdr.
//!
//! herdr owns panes, agent processes and agent state; muster owns directories
//! and bookmarks. The label is the join key between them, so herdr shows agent
//! state under the same name `muster ls` shows content under.
//!
//! Every call here is best effort. muster runs without herdr.
//!
//! `herdr worktree` is never used: it is git specific and fails against a jj
//! workspace that is not a git worktree as well.

use std::path::Path;
use std::process::Command;

/// The herdr command line. Named through the environment so a test run can
/// point muster at a binary that is not there and exercise the absent-herdr
/// path.
fn binary() -> String {
    std::env::var("MUSTER_HERDR").unwrap_or_else(|_| "herdr".to_string())
}

/// A workspace herdr made, and the pane sitting in it at a shell prompt.
pub struct Registered {
    pub workspace_id: String,
    pub pane_id: String,
}

/// Registers a workspace and reports what herdr made of it.
pub fn register(path: &Path, label: &str) -> Option<Registered> {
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
    let text = |pointer: &str| {
        body.pointer(pointer)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    Some(Registered {
        workspace_id: text("/result/workspace/workspace_id")?,
        pane_id: text("/result/root_pane/pane_id")?,
    })
}

/// The process id of the Claude Code that owns a pane.
///
/// `None` for a shell prompt and for every other agent, which is what keeps
/// `--resume` away from a kind that has no such flag.
pub fn claude_pid(pane: &str) -> Option<u32> {
    let out = Command::new(binary())
        .args(["pane", "process-info", "--pane", pane])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let body: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let processes = body
        .pointer("/result/process_info/foreground_processes")?
        .as_array()?;
    processes.iter().find_map(|process| {
        let argv0 = process.pointer("/argv/0")?.as_str()?;
        let program = Path::new(argv0).file_name()?.to_str()?;
        (program == "claude").then(|| process.get("pid")?.as_u64().map(|p| p as u32))?
    })
}

/// Whether a pane sits at its shell prompt, which is the only state herdr
/// starts an agent in.
///
/// A pane herdr has just made is not there yet: the shell is still coming up,
/// and whatever it runs on the way counts as a foreground process. fish parks
/// a seven-second `sleep` behind its upgrade notice, for one, and the refusal
/// that follows costs the conversation its move.
pub fn pane_at_prompt(pane: &str) -> bool {
    let Ok(out) = Command::new(binary())
        .args(["pane", "process-info", "--pane", pane])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return false;
    };
    let Some(info) = body.pointer("/result/process_info") else {
        return false;
    };
    let Some(processes) = info.get("foreground_processes").and_then(|v| v.as_array()) else {
        return false;
    };
    match info.get("shell_pid").and_then(|v| v.as_u64()) {
        Some(shell) => processes
            .iter()
            .all(|p| p.get("pid").and_then(|v| v.as_u64()) == Some(shell)),
        // Without a shell to compare against, a single process is taken for it.
        None => processes.len() <= 1,
    }
}

/// Types a line into a pane without running it, so a resume the handoff could
/// not finish waits where the human is looking rather than in a log.
pub fn send_text(pane: &str, text: &str) {
    let _ = Command::new(binary())
        .args(["pane", "send-text", pane, text])
        .output();
}

/// Closes a pane, which hangs up whatever runs in it. Closing the last pane of
/// a workspace takes the workspace with it.
pub fn pane_close(pane: &str) {
    let _ = Command::new(binary())
        .args(["pane", "close", pane])
        .output();
}

/// Resumes a Claude Code conversation in a pane sitting at a shell prompt,
/// with `prompt` as its next turn, so it goes back to work on arrival instead
/// of waiting for the human to tell it to.
pub fn agent_start(name: &str, pane: &str, session: &str, prompt: &str) -> Result<(), String> {
    let out = Command::new(binary())
        .args(["agent", "start", name, "--kind", "claude", "--pane", pane])
        .args(["--", "--resume", session, prompt])
        .output()
        .map_err(|e| format!("herdr could not be run: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "herdr agent start failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Brings a workspace to the front. The conversation the human was looking at
/// has just moved there, so the view follows it.
pub fn workspace_focus(id: &str) {
    let _ = Command::new(binary())
        .args(["workspace", "focus", id])
        .output();
}

/// Closes a registered workspace, so a discarded session leaves no pane
/// behind. Silent when herdr is absent or the workspace is already gone.
pub fn close(id: &str) {
    let _ = Command::new(binary())
        .args(["workspace", "close", id])
        .output();
}
