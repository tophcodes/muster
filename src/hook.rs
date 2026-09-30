//! The PreToolUse gate that turns the first write into an isolated session.
//!
//! Claude Code hands a hook the tool call on stdin and reads a decision on
//! stdout. A write aimed at one of the human's own checkouts is denied, and
//! the denial carries the remedy, because the agent that reads it is the one
//! that has to perform it. Anything else produces no decision at all, so the
//! normal permission flow runs untouched.
//!
//! `allow` is never emitted. It would override the user's own permission
//! settings for that call, which is not this gate's business.
//!
//! The gate reads the file a tool names. A `Bash` command names none, so a
//! write performed through the shell passes; see the README on why the shell
//! is not parsed here.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::backend;
use crate::paths;

/// The part of a tool call the gate reads.
#[derive(Debug, PartialEq, Eq)]
pub struct Call {
    pub tool_name: String,
    /// Where the session runs, which a relative target is resolved against.
    pub cwd: Option<PathBuf>,
    /// The file the tool is about to write. Absent for every tool that names
    /// none, `Bash` among them.
    pub target: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// No decision is reported, and the tool call continues through the
    /// normal permission flow.
    Silent,
    Deny(String),
}

/// Reads the fields the gate needs out of a hook payload.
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
        cwd: text("/cwd").map(PathBuf::from),
        target: text("/tool_input/file_path")
            .or_else(|| text("/tool_input/notebook_path"))
            .or_else(|| text("/tool_input/path"))
            .map(PathBuf::from),
    }
}

/// The checkouts the gate reserves for the human, and the directories sessions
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
        Decision::Deny(reason(&target, root, &sessions, repo.as_deref()))
    }
}

/// The denial text, which is the only thing the blocked agent sees. It has to
/// carry the whole remedy: the command, who chooses the bookmark, and where
/// the write goes once the session exists.
fn reason(target: &Path, root: &Path, sessions: &Path, repo: Option<&Path>) -> String {
    let head = format!(
        "Writes under {} belong to the checkout the human is working in. \
         Isolate this session first; no human needs to answer.\n\n",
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
                 Retry this write at {workspace}/{rest} and keep working there.",
                repo.display()
            )
        }
        None => format!(
            "{head}  muster adopt <bookmark> <repository>\n\n\
             {pick} It prints the workspace path it created under {}. \
             Retry this write there and keep working there.",
            sessions.display()
        ),
    }
}

/// The decision as Claude Code reads it. A silent decision prints nothing.
pub fn render(decision: &Decision) -> Option<String> {
    match decision {
        Decision::Silent => None,
        Decision::Deny(why) => Some(
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": why,
                }
            })
            .to_string(),
        ),
    }
}

/// `muster hook pretooluse`
pub fn pretooluse() -> Result<(), String> {
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .map_err(|e| format!("cannot read the hook payload: {e}"))?;
    if let Some(out) = render(&Gate::from_env().decide(&parse(&raw))) {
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
            cwd: cwd.map(PathBuf::from),
            target: Some(PathBuf::from(target)),
        }
    }

    #[test]
    fn a_write_payload_yields_its_file() {
        let call = parse(
            r#"{"session_id":"s","cwd":"/home/toph/code/erker","hook_event_name":"PreToolUse",
                "tool_name":"Write","tool_input":{"file_path":"/home/toph/code/erker/src/a.rs",
                "content":"x"}}"#,
        );
        assert_eq!(call.tool_name, "Write");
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
    fn a_denial_in_a_place_points_at_that_place_s_sessions() {
        let call = write_to("/home/toph/code/hausgold/workspaces/main/a.rb", None);
        let Decision::Deny(why) = gate().decide(&call) else {
            panic!("a write into the checkout is denied");
        };
        assert!(why.contains("/home/toph/code/hausgold/sessions"), "{why}");
    }

    #[test]
    fn a_write_into_a_checkout_is_denied() {
        let call = write_to("/home/toph/code/erker/src/a.rs", None);
        assert!(matches!(gate().decide(&call), Decision::Deny(_)));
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
            cwd: Some(PathBuf::from("/home/toph/code/erker")),
            target: None,
        };
        assert_eq!(gate().decide(&call), Decision::Silent);
    }

    #[test]
    fn a_relative_target_is_resolved_against_the_working_directory() {
        let call = write_to("src/a.rs", Some("/home/toph/code/erker"));
        assert!(matches!(gate().decide(&call), Decision::Deny(_)));
    }

    #[test]
    fn dot_dot_cannot_walk_out_of_a_session_and_stay_unnoticed() {
        let call = write_to(
            "../../../code/erker/src/a.rs",
            Some("/home/toph/sessions/feat/erker-feat"),
        );
        assert!(matches!(gate().decide(&call), Decision::Deny(_)));
    }

    #[test]
    fn the_denial_names_the_command_the_bookmark_and_the_retry_path() {
        let why = reason(
            Path::new("/home/toph/code/erker/src/a.rs"),
            Path::new("/home/toph/code"),
            Path::new("/home/toph/sessions"),
            Some(Path::new("/home/toph/code/erker")),
        );
        assert!(
            why.contains("cd /home/toph/code/erker && muster adopt <bookmark>"),
            "{why}"
        );
        assert!(why.contains("Pick <bookmark> yourself"), "{why}");
        assert!(
            why.contains("/home/toph/sessions/<bookmark>/erker-<bookmark>/src/a.rs"),
            "{why}"
        );
    }

    #[test]
    fn a_denial_outside_any_repository_still_names_the_command() {
        let why = reason(
            Path::new("/home/toph/code/notes.txt"),
            Path::new("/home/toph/code"),
            Path::new("/home/toph/sessions"),
            None,
        );
        assert!(
            why.contains("muster adopt <bookmark> <repository>"),
            "{why}"
        );
        assert!(why.contains("/home/toph/sessions"), "{why}");
    }

    #[test]
    fn only_a_denial_produces_output() {
        assert_eq!(render(&Decision::Silent), None);
        let out = render(&Decision::Deny("because".into())).unwrap();
        let body: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(body["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(body["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(
            body["hookSpecificOutput"]["permissionDecisionReason"],
            "because"
        );
    }
}
