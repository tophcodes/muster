//! The last turn end of each conversation, as Claude Code reported it.
//!
//! Background agents and background shells run inside the Claude Code
//! process, so closing its pane ends them. Claude Code hands every Stop hook a
//! `background_tasks` array listing the work still in flight, and `muster hook
//! stop` keeps the latest one per conversation here. The handoff reads it to
//! move a conversation only once a turn has ended with nothing left running.
//!
//! The array is absent when Claude Code cannot reach its task registry. That
//! is kept apart from an empty array, because it means the work cannot be
//! seen, not that there is none.

use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::paths;

/// One turn end.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    /// When the hook recorded it, in milliseconds since the epoch.
    pub at_ms: u64,
    /// The work still in flight, or `None` when Claude Code sent no list.
    pub background_tasks: Option<Vec<serde_json::Value>>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

fn path(session: &str) -> PathBuf {
    paths::state_dir()
        .join("stops")
        .join(format!("{session}.json"))
}

/// The latest turn end recorded for a conversation.
pub fn read(session: &str) -> Option<Stop> {
    serde_json::from_str(&fs::read_to_string(path(session)).ok()?).ok()
}

/// Records a Stop payload. A payload without a session id is ignored, since
/// nothing could ever look it up.
pub fn record(payload: &str) -> Result<(), String> {
    let body: serde_json::Value =
        serde_json::from_str(payload).map_err(|e| format!("unreadable Stop payload: {e}"))?;
    let Some(session) = body.get("session_id").and_then(|v| v.as_str()) else {
        return Ok(());
    };
    let stop = Stop {
        at_ms: now_ms(),
        background_tasks: body
            .get("background_tasks")
            .and_then(|v| v.as_array())
            .cloned(),
    };

    let target = path(session);
    let dir = target.parent().expect("a ledger file sits in a directory");
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    // Written aside and renamed, so a reader never sees half a file.
    let partial = target.with_extension("json.partial");
    let text = serde_json::to_string(&stop).map_err(|e| e.to_string())?;
    fs::write(&partial, text).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
    fs::rename(&partial, &target).map_err(|e| format!("cannot write {}: {e}", target.display()))
}

/// `muster hook stop`
pub fn stop_hook() -> Result<(), String> {
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .map_err(|e| format!("cannot read the hook payload: {e}"))?;
    record(&raw)
}

/// What a task in the list is called in a message: its description when it
/// has one, its id otherwise.
pub fn describe(task: &serde_json::Value) -> String {
    let text = |key: &str| task.get(key).and_then(|v| v.as_str());
    match (text("id"), text("description")) {
        (Some(id), Some(description)) => format!("{id} ({description})"),
        (Some(id), None) => id.to_string(),
        (None, Some(description)) => description.to_string(),
        (None, None) => task.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_is_named_by_id_and_description() {
        let task = serde_json::json!({"id": "a1", "type": "subagent", "description": "review"});
        assert_eq!(describe(&task), "a1 (review)");
    }

    #[test]
    fn a_task_without_a_description_is_named_by_id() {
        assert_eq!(describe(&serde_json::json!({"id": "b2"})), "b2");
    }
}
