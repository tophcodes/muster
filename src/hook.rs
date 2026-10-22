//! The PreToolUse hook that tells a conversation when it writes into one of
//! the human's own checkouts.
//!
//! Claude Code hands a hook the tool call on stdin and reads what it says on
//! stdout. A write aimed at a checkout the human works in directly gets a
//! note next to the tool result: that this is fine for a conversation working
//! there alone, and how to isolate when another one works in the same
//! checkout. The note carries the whole remedy, because the agent that reads
//! it is the one that has to perform it. The write itself goes ahead.
//!
//! One note per conversation. The first write records a marker under the
//! state directory, and every later write in the same conversation passes in
//! silence.
//!
//! No permission decision is ever emitted. `allow` would override the user's
//! own permission settings for that call, and `deny` turns a tool the human
//! wants used into one the agent routes around.
//!
//! The hook reads the file a tool names. A `Bash` command names none, so a
//! write performed through the shell passes; see the README on why the shell
//! is not parsed here.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::backend;
use crate::paths;

/// The part of a tool call the hook reads.
#[derive(Debug, PartialEq, Eq)]
pub struct Call {
    pub tool_name: String,
    /// The conversation, which is what the note is counted per.
    pub session: Option<String>,
    /// Where the session runs, which a relative target is resolved against.
    pub cwd: Option<PathBuf>,
    /// The file the tool is about to write. Absent for every tool that names
    /// none, `Bash` among them.
    pub target: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nothing is said, and the tool call continues through the normal
    /// permission flow.
    Silent,
    /// The call continues, and the agent reads this next to the tool result.
    Hint(String),
}

/// Reads the fields the hook needs out of a hook payload.
///
/// Write and Edit carry `file_path`, NotebookEdit carries `notebook_path`.
/// A payload that names no file leaves `target` empty.
pub fn parse(raw: &str) -> Call {
    let body: serde_json::Value = serde_json::from_str(raw).unwrap_or(serde_json::Value::Null);
    let text = |pointer: &str| {
        body.pointer(pointer)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Call {
        tool_name: text("/tool_name").unwrap_or_default(),
        session: text("/session_id"),
        cwd: text("/cwd").map(PathBuf::from),
        target: text("/tool_input/file_path")
            .or_else(|| text("/tool_input/notebook_path"))
            .or_else(|| text("/tool_input/path"))
            .map(PathBuf::from),
    }
}

/// The checkouts the human works in directly, and the directories sessions
/// are allowed to write in: the default sessions root and the one of every
/// place, as `(repositories, sessions)` pairs.
pub struct Gate {
    pub roots: Vec<PathBuf>,
    pub sessions: PathBuf,
    pub places: Vec<(PathBuf, PathBuf)>,
}

impl Gate {
    pub fn from_env() -> Gate {
        Gate {
            roots: paths::repo_roots()
                .iter()
                .map(|r| paths::resolve(r))
                .collect(),
            sessions: paths::resolve(&paths::sessions_root()),
            places: paths::session_places()
                .iter()
                .map(|(repos, sessions)| (paths::resolve(repos), paths::resolve(sessions)))
                .collect(),
        }
    }

    pub fn decide(&self, call: &Call) -> Decision {
        let Some(target) = &call.target else {
            return Decision::Silent;
        };
        let absolute = if target.is_absolute() {
            target.clone()
        } else {
            match &call.cwd {
                Some(cwd) => cwd.join(target),
                None => return Decision::Silent,
            }
        };
        let target = paths::resolve(&absolute);

        let in_a_session = std::iter::once(&self.sessions)
            .chain(self.places.iter().map(|(_, sessions)| sessions))
            .any(|sessions| paths::is_under(&target, sessions));
        if in_a_session {
            return Decision::Silent;
        }
        let Some(root) = self.roots.iter().find(|r| paths::is_under(&target, r)) else {
            return Decision::Silent;
        };
        let repo = paths::enclosing_repo(&target, &|p: &Path| backend::detect(p).is_some());
        let sessions = paths::place_for(repo.as_deref().unwrap_or(&target), &self.places)
            .unwrap_or_else(|| self.sessions.clone());
        Decision::Hint(reason(&target, root, &sessions, repo.as_deref()))
    }
}

/// The note, which is the only thing the agent reads. It has to carry the
/// whole remedy: when it applies, the command, who chooses the bookmark, and
/// where the work goes once the session exists.
fn reason(target: &Path, root: &Path, sessions: &Path, repo: Option<&Path>) -> String {
    let head = format!(
        "This write lands in {}, a checkout the human works in directly. That is \
         fine while this conversation is the only one changing it. If another \
         conversation works in the same checkout at the same time, isolate \
         first:\n\n",
        root.display()
    );
    let pick = "Pick <bookmark> yourself from the task you are working on: short, \
                lowercase, hyphenated, no slash.";

    match repo {
        Some(repo) => {
            let name = repo
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rest = target.strip_prefix(repo).unwrap_or(target).display();
            let workspace = format!("{}/<bookmark>/{name}-<bookmark>", sessions.display());
            format!(
                "{head}  cd {} && muster adopt <bookmark>\n\n\
                 {pick} That creates {workspace}/ on that bookmark and prints the path. \
                 This file is then {workspace}/{rest}; keep working there.",
                repo.display()
            )
        }
        None => format!(
            "{head}  muster adopt <bookmark> <repository>\n\n\
             {pick} It prints the workspace path it created under {}; keep working there.",
            sessions.display()
        ),
    }
}

/// The decision as Claude Code reads it. A silent decision prints nothing.
pub fn render(decision: &Decision) -> Option<String> {
    match decision {
        Decision::Silent => None,
        Decision::Hint(note) => Some(
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "additionalContext": note,
                }
            })
            .to_string(),
        ),
    }
}

/// Where the hook remembers that a conversation has had its note.
fn marker(session: &str) -> PathBuf {
    paths::state_dir().join("hinted").join(session)
}

/// Whether the conversation has had its note, recording that it now has.
///
/// A call without a conversation id is noted every time, since nothing could
/// remember it.
fn already_hinted(session: Option<&str>) -> bool {
    let Some(session) = session else {
        return false;
    };
    let path = marker(session);
    if path.exists() {
        return true;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, b"");
    false
}

/// `muster hook pretooluse`
pub fn pretooluse() -> Result<(), String> {
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .map_err(|e| format!("cannot read the hook payload: {e}"))?;
    let call = parse(&raw);
    let decision = Gate::from_env().decide(&call);
    if matches!(decision, Decision::Hint(_)) && already_hinted(call.session.as_deref()) {
        return Ok(());
    }
    if let Some(out) = render(&decision) {
        println!("{out}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate() -> Gate {
        Gate {
            roots: vec![PathBuf::from("/home/toph/code")],
            sessions: PathBuf::from("/home/toph/sessions"),
            places: vec![(
                PathBuf::from("/home/toph/code/hausgold"),
                PathBuf::from("/home/toph/code/hausgold/sessions"),
            )],
        }
    }

    fn write_to(target: &str, cwd: Option<&str>) -> Call {
        Call {
            tool_name: "Write".into(),
            session: None,
            cwd: cwd.map(PathBuf::from),
            target: Some(PathBuf::from(target)),
        }
    }

    #[test]
    fn a_write_payload_yields_its_file_and_conversation() {
        let call = parse(
            r#"{"session_id":"s","cwd":"/home/toph/code/erker","hook_event_name":"PreToolUse",
                "tool_name":"Write","tool_input":{"file_path":"/home/toph/code/erker/src/a.rs",
                "content":"x"}}"#,
        );
        assert_eq!(call.tool_name, "Write");
        assert_eq!(call.session, Some("s".into()));
        assert_eq!(call.cwd, Some(PathBuf::from("/home/toph/code/erker")));
        assert_eq!(
            call.target,
            Some(PathBuf::from("/home/toph/code/erker/src/a.rs"))
        );
    }

    #[test]
    fn a_notebook_payload_yields_its_notebook() {
        let call =
            parse(r#"{"tool_name":"NotebookEdit","tool_input":{"notebook_path":"/c/n.ipynb"}}"#);
        assert_eq!(call.target, Some(PathBuf::from("/c/n.ipynb")));
    }

    #[test]
    fn a_bash_payload_names_no_file() {
        let call = parse(
            r#"{"cwd":"/home/toph/code/erker","tool_name":"Bash",
                "tool_input":{"command":"sed -i s/a/b/ src/a.rs"}}"#,
        );
        assert_eq!(call.tool_name, "Bash");
        assert_eq!(call.target, None);
    }

    #[test]
    fn a_payload_that_is_not_json_decides_nothing() {
        assert_eq!(parse("not json").target, None);
    }

    #[test]
    fn a_write_inside_a_place_s_sessions_passes() {
        let call = write_to(
            "/home/toph/code/hausgold/sessions/feat/crm-feat/app/a.rb",
            None,
        );
        assert_eq!(gate().decide(&call), Decision::Silent);
    }

    #[test]
    fn a_note_in_a_place_points_at_that_place_s_sessions() {
        let call = write_to("/home/toph/code/hausgold/workspaces/main/a.rb", None);
        let Decision::Hint(note) = gate().decide(&call) else {
            panic!("a write into the checkout gets a note");
        };
        assert!(note.contains("/home/toph/code/hausgold/sessions"), "{note}");
    }

    #[test]
    fn a_write_into_a_checkout_gets_a_note() {
        let call = write_to("/home/toph/code/erker/src/a.rs", None);
        assert!(matches!(gate().decide(&call), Decision::Hint(_)));
    }

    #[test]
    fn a_write_inside_a_session_is_left_alone() {
        let call = write_to("/home/toph/sessions/feat/erker-feat/src/a.rs", None);
        assert_eq!(gate().decide(&call), Decision::Silent);
    }

    #[test]
    fn a_write_outside_every_root_is_left_alone() {
        let call = write_to("/home/toph/.config/foo.toml", None);
        assert_eq!(gate().decide(&call), Decision::Silent);
    }

    #[test]
    fn a_sibling_of_a_root_is_not_under_it() {
        let call = write_to("/home/toph/code-scratch/a.rs", None);
        assert_eq!(gate().decide(&call), Decision::Silent);
    }

    #[test]
    fn a_tool_that_names_no_file_is_left_alone() {
        let call = Call {
            tool_name: "Bash".into(),
            session: None,
            cwd: Some(PathBuf::from("/home/toph/code/erker")),
            target: None,
        };
        assert_eq!(gate().decide(&call), Decision::Silent);
    }

    #[test]
    fn a_relative_target_is_resolved_against_the_working_directory() {
        let call = write_to("src/a.rs", Some("/home/toph/code/erker"));
        assert!(matches!(gate().decide(&call), Decision::Hint(_)));
    }

    #[test]
    fn dot_dot_cannot_walk_out_of_a_session_and_stay_unnoticed() {
        let call = write_to(
            "../../../code/erker/src/a.rs",
            Some("/home/toph/sessions/feat/erker-feat"),
        );
        assert!(matches!(gate().decide(&call), Decision::Hint(_)));
    }

    #[test]
    fn the_note_names_when_it_applies_the_command_the_bookmark_and_the_path() {
        let note = reason(
            Path::new("/home/toph/code/erker/src/a.rs"),
            Path::new("/home/toph/code"),
            Path::new("/home/toph/sessions"),
            Some(Path::new("/home/toph/code/erker")),
        );
        assert!(note.contains("only one changing it"), "{note}");
        assert!(
            note.contains("cd /home/toph/code/erker && muster adopt <bookmark>"),
            "{note}"
        );
        assert!(note.contains("Pick <bookmark> yourself"), "{note}");
        assert!(
            note.contains("/home/toph/sessions/<bookmark>/erker-<bookmark>/src/a.rs"),
            "{note}"
        );
    }

    #[test]
    fn a_note_outside_any_repository_still_names_the_command() {
        let note = reason(
            Path::new("/home/toph/code/notes.txt"),
            Path::new("/home/toph/code"),
            Path::new("/home/toph/sessions"),
            None,
        );
        assert!(
            note.contains("muster adopt <bookmark> <repository>"),
            "{note}"
        );
        assert!(note.contains("/home/toph/sessions"), "{note}");
    }

    #[test]
    fn only_a_note_produces_output_and_it_decides_nothing() {
        assert_eq!(render(&Decision::Silent), None);
        let out = render(&Decision::Hint("because".into())).unwrap();
        let body: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(body["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(body["hookSpecificOutput"]["additionalContext"], "because");
        assert!(
            body["hookSpecificOutput"]
                .get("permissionDecision")
                .is_none()
        );
    }
}
