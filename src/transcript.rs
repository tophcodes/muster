//! What a Claude Code transcript says about work still running in the
//! background of its conversation.
//!
//! Background agents and background shells live inside the Claude Code
//! process. Closing its pane ends them with it, so a conversation that hands
//! over while one runs loses that work, and the resumed conversation opens on
//! the notices of what was cut off.
//!
//! The transcript is the only record of them: a launch leaves a tool result
//! carrying the task's id, and every end of a task, whether it finished,
//! failed or was stopped, leaves a `<task-notification>` naming that id.

use std::fs;
use std::path::PathBuf;

use crate::paths;

/// A background task the transcript launched and never saw end.
#[derive(Debug, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub description: Option<String>,
}

/// The directory Claude Code keeps its state in.
fn config_dir() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => paths::home().join(".claude"),
    }
}

/// The transcript of a conversation. Transcripts sit in one directory per
/// project, named after the directory the conversation started in, so the id
/// is looked up across all of them.
fn find(session: &str) -> Option<PathBuf> {
    let file = format!("{session}.jsonl");
    fs::read_dir(config_dir().join("projects"))
        .ok()?
        .flatten()
        .map(|entry| entry.path().join(&file))
        .find(|path| path.is_file())
}

/// The background tasks of a conversation that are still running. Empty when
/// the transcript cannot be found, because nothing is known to be lost then.
pub fn running(session: &str) -> Vec<Task> {
    find(session)
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|text| running_in(&text))
        .unwrap_or_default()
}

/// The tasks a transcript launched that no notification has ended yet.
pub fn running_in(text: &str) -> Vec<Task> {
    text.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|entry| launched(entry.get("toolUseResult")?))
        .filter(|task| !text.contains(&format!("<task-id>{}</task-id>", task.id)))
        .collect()
}

/// The task a tool result started, if it started one: an agent sent to the
/// background, or a shell command run in it.
fn launched(result: &serde_json::Value) -> Option<Task> {
    let text = |key: &str| result.get(key)?.as_str().map(str::to_string);
    if let Some(id) = text("backgroundTaskId") {
        return Some(Task {
            id,
            description: None,
        });
    }
    if result.get("status")?.as_str() == Some("async_launched") {
        return Some(Task {
            id: text("agentId")?,
            description: text("description"),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGENT: &str = r#"{"type":"user","toolUseResult":{"isAsync":true,"status":"async_launched","agentId":"a1","description":"review the diff"}}"#;
    const SHELL: &str = r#"{"type":"user","toolUseResult":{"stdout":"","backgroundTaskId":"b2"}}"#;

    fn notice(id: &str) -> String {
        format!(
            r#"{{"type":"queue-operation","operation":"enqueue","content":"<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>"}}"#
        )
    }

    #[test]
    fn a_launched_agent_without_a_notice_is_running() {
        assert_eq!(
            running_in(AGENT),
            vec![Task {
                id: "a1".into(),
                description: Some("review the diff".into()),
            }]
        );
    }

    #[test]
    fn a_background_shell_without_a_notice_is_running() {
        assert_eq!(
            running_in(SHELL),
            vec![Task {
                id: "b2".into(),
                description: None,
            }]
        );
    }

    #[test]
    fn a_notice_ends_the_task_it_names() {
        let text = [AGENT, SHELL, &notice("a1"), &notice("b2")].join("\n");
        assert_eq!(running_in(&text), vec![]);
    }

    #[test]
    fn a_notice_for_another_task_ends_nothing_else() {
        let text = [AGENT, SHELL, &notice("b2")].join("\n");
        assert_eq!(running_in(&text).len(), 1);
        assert_eq!(running_in(&text)[0].id, "a1");
    }

    #[test]
    fn lines_that_are_not_json_are_skipped() {
        let text = ["not json", AGENT].join("\n");
        assert_eq!(running_in(&text).len(), 1);
    }
}
