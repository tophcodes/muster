//! End to end runs of the binary against throwaway repositories.
//!
//! Every run gets its own temporary directory, its own sessions root and a
//! `HOME` of its own, so nothing here can reach the repositories or sessions
//! on the machine it runs on.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct Sandbox {
    root: PathBuf,
    /// What muster calls as herdr. A stand-in by default, so a test can read
    /// back what muster asked herdr to do.
    herdr: PathBuf,
    /// What the caller looks like to the handoff. Empty means a plain shell,
    /// which is what keeps the rest of the suite out of the handoff path.
    agent_env: Vec<(String, String)>,
}

impl Sandbox {
    fn new(label: &str) -> Sandbox {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "muster-test-{label}-{}-{nanos}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("code")).unwrap();
        fs::create_dir_all(root.join("sessions")).unwrap();
        fs::create_dir_all(root.join("home/.config/jj")).unwrap();
        fs::write(
            root.join("home/.gitconfig"),
            "[user]\n\tname = muster test\n\temail = muster@localhost\n[init]\n\tdefaultBranch = main\n",
        )
        .unwrap();
        fs::write(
            root.join("home/.config/jj/config.toml"),
            "[user]\nname = \"muster test\"\nemail = \"muster@localhost\"\n",
        )
        .unwrap();

        let herdr = root.join("herdr");
        fs::write(&herdr, include_str!("fake-herdr.sh")).unwrap();
        fs::set_permissions(&herdr, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

        Sandbox {
            root,
            herdr,
            agent_env: Vec::new(),
        }
    }

    /// Makes the sandbox look like a Claude Code conversation in a herdr pane,
    /// with `pid` as the process holding it.
    fn as_claude_pane(&mut self, pid: u32) {
        self.agent_env = vec![
            ("HERDR_PANE_ID".into(), "w0:p1".into()),
            ("CLAUDE_CODE_SESSION_ID".into(), "s-1".into()),
            ("FAKE_CLAUDE_PID".into(), pid.to_string()),
        ];
    }

    /// Points muster at a herdr that is not installed.
    fn without_herdr(&mut self) {
        self.herdr = self.root.join("no-such-herdr");
    }

    fn herdr_log(&self) -> String {
        fs::read_to_string(self.root.join("herdr.log")).unwrap_or_default()
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn sessions(&self) -> PathBuf {
        self.root.join("sessions")
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn code(&self) -> PathBuf {
        self.root.join("code")
    }

    fn vcs(&self, dir: &Path, program: &str, args: &[&str]) -> Output {
        let out = Command::new(program)
            .args(args)
            .current_dir(dir)
            .env("HOME", self.home())
            .env("XDG_CONFIG_HOME", self.home().join(".config"))
            .output()
            .unwrap_or_else(|e| panic!("{program} {args:?}: {e}"));
        assert!(
            out.status.success(),
            "{program} {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    /// A plain git repository with one commit.
    fn git_repo(&self, name: &str) -> PathBuf {
        let dir = self.code().join(name);
        fs::create_dir_all(&dir).unwrap();
        self.vcs(&dir, "git", &["init", "-q", "-b", "main", "."]);
        fs::write(dir.join("a.txt"), "one\n").unwrap();
        self.vcs(&dir, "git", &["add", "a.txt"]);
        self.vcs(&dir, "git", &["commit", "-qm", "init"]);
        dir
    }

    /// A jj repository with no git backing at all.
    fn jj_repo(&self, name: &str) -> PathBuf {
        let dir = self.code().join(name);
        fs::create_dir_all(&dir).unwrap();
        self.vcs(&dir, "jj", &["git", "init"]);
        fs::write(dir.join("a.txt"), "one\n").unwrap();
        self.vcs(&dir, "jj", &["commit", "-m", "init"]);
        self.vcs(&dir, "jj", &["bookmark", "set", "main", "-r", "@-"]);
        dir
    }

    fn muster(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_muster"))
            .args(args)
            .current_dir(cwd)
            .env("HOME", self.home())
            .env("XDG_CONFIG_HOME", self.home().join(".config"))
            .env("MUSTER_SESSIONS_DIR", self.sessions())
            .env("MUSTER_STATE_DIR", self.state())
            .env("MUSTER_REPO_ROOTS", self.code())
            .env("MUSTER_HERDR", &self.herdr)
            .env("HERDR_LOG", self.root.join("herdr.log"))
            // The suite runs inside a herdr pane and inside a Claude Code
            // conversation of its own. Neither may reach the child, or every
            // adopt would try to move this very session.
            .env_remove("HERDR_PANE_ID")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            // The places of the machine running the suite are not the sandbox's.
            .env_remove("MUSTER_SESSION_PLACES")
            .envs(self.agent_env.iter().cloned())
            .output()
            .unwrap()
    }

    /// Runs the detached half in the foreground, where a test can watch it.
    fn handoff(
        &self,
        pid: u32,
        close_kills: bool,
        delay_secs: u32,
        extra: &[(&str, &str)],
    ) -> Output {
        self.handoff_command(pid, close_kills, delay_secs, extra)
            .output()
            .unwrap()
    }

    /// The detached half as a command, for a test that runs it alongside.
    fn handoff_command(
        &self,
        pid: u32,
        close_kills: bool,
        delay_secs: u32,
        extra: &[(&str, &str)],
    ) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_muster"));
        command
            .args([
                "handoff",
                "--after-ms",
                "0",
                "--old-pane",
                "w0:p1",
                "--old-pid",
            ])
            .arg(pid.to_string())
            .args(["--new-pane", "w1:p1", "--new-workspace", "w1", "--dir"])
            .arg(self.sessions().join("feat-x/alpha-feat-x"))
            .args(["--session", "s-1", "--name", "feat-x"])
            .arg("--log")
            .arg(self.root.join("handoff.log"))
            .env("MUSTER_HERDR", &self.herdr)
            .env("HERDR_LOG", self.root.join("herdr.log"))
            .env("FAKE_CLAUDE_PID", pid.to_string())
            .env("FAKE_CLOSE_KILLS", if close_kills { "1" } else { "0" })
            .env("FAKE_CLOSE_DELAY", delay_secs.to_string())
            .env("MUSTER_HANDOFF_TIMEOUT_MS", "6000")
            .env("MUSTER_IDLE_TIMEOUT_MS", "6000")
            .env("MUSTER_STATE_DIR", self.state())
            .envs(extra.iter().copied());
        command
    }

    /// Ends a turn of conversation `s-1` the way Claude Code does: a Stop
    /// payload into `muster hook stop`. `tasks` is the `background_tasks`
    /// JSON, or `None` to leave the field out.
    fn stop(&self, tasks: Option<&str>) {
        let payload = match tasks {
            Some(tasks) => format!(r#"{{"session_id":"s-1","background_tasks":{tasks}}}"#),
            None => r#"{"session_id":"s-1"}"#.to_string(),
        };
        self.feed(&self.root, &["hook", "stop"], &payload);
    }

    fn handoff_log(&self) -> String {
        fs::read_to_string(self.root.join("handoff.log")).unwrap_or_default()
    }

    /// Runs muster with a payload on stdin and returns what it printed.
    fn feed(&self, cwd: &Path, args: &[&str], stdin: &str) -> String {
        use std::io::Write;
        use std::process::Stdio;

        let mut child = Command::new(env!("CARGO_BIN_EXE_muster"))
            .args(args)
            .current_dir(cwd)
            .env("HOME", self.home())
            .env("MUSTER_SESSIONS_DIR", self.sessions())
            .env("MUSTER_STATE_DIR", self.state())
            .env("MUSTER_REPO_ROOTS", self.code())
            .env("MUSTER_HERDR", &self.herdr)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "the hook must always exit 0");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn ok(&self, cwd: &Path, args: &[&str]) -> String {
        let out = self.muster(cwd, args);
        assert!(
            out.status.success(),
            "muster {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn fails(&self, cwd: &Path, args: &[&str]) -> String {
        let out = self.muster(cwd, args);
        assert!(
            !out.status.success(),
            "muster {args:?} should have failed: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8_lossy(&out.stderr).into_owned()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn bookmarks(sandbox: &Sandbox, repo: &Path) -> String {
    String::from_utf8_lossy(
        &sandbox
            .vcs(repo, "jj", &["bookmark", "list", "-T", "name ++ \"\\n\""])
            .stdout,
    )
    .into_owned()
}

#[test]
fn adopting_a_jj_repository_creates_a_workspace_on_the_bookmark() {
    let sandbox = Sandbox::new("jj-adopt");
    let repo = sandbox.jj_repo("alpha");

    sandbox.ok(&repo, &["adopt", "feat-x"]);

    let ws = sandbox.sessions().join("feat-x/alpha-feat-x");
    assert!(ws.join("a.txt").is_file(), "the workspace holds the tree");
    assert!(
        ws.join(".muster/WORKSPACE.md").is_file(),
        "the workspace carries its instructions"
    );
    assert!(bookmarks(&sandbox, &repo).contains("feat-x"));
}

#[test]
fn a_repository_argument_is_optional_and_defaults_to_the_one_below_the_caller() {
    let sandbox = Sandbox::new("implicit");
    let repo = sandbox.jj_repo("alpha");
    fs::create_dir_all(repo.join("deep/deeper")).unwrap();

    sandbox.ok(&repo.join("deep/deeper"), &["adopt", "feat-x"]);

    assert!(sandbox.sessions().join("feat-x/alpha-feat-x").is_dir());
}

/// The jj on PATH as `(major, minor)`.
fn jj_version(sandbox: &Sandbox) -> (u32, u32) {
    let out = sandbox.vcs(&sandbox.code(), "jj", &["--version"]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut parts = text
        .split_whitespace()
        .nth(1)
        .expect("jj --version names a version")
        .split('.')
        .map(|n| n.parse::<u32>().expect("a numeric version"));
    (parts.next().unwrap(), parts.next().unwrap())
}

#[test]
fn a_plain_git_repository_is_colocated_and_its_workspace_gets_a_git_worktree() {
    let sandbox = Sandbox::new("colocate");
    // The workspace follows muster, not the user's default for colocation.
    fs::write(
        sandbox.home().join(".config/jj/config.toml"),
        "[user]\nname = \"muster test\"\nemail = \"muster@localhost\"\n[git]\ncolocate = false\n",
    )
    .unwrap();
    let repo = sandbox.git_repo("beta");
    assert!(!repo.join(".jj").exists());

    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "beta"]);

    assert!(repo.join(".jj").is_dir(), "the repository speaks jj now");
    let ws = sandbox.sessions().join("feat-x/beta-feat-x");
    assert!(ws.join(".jj").exists());
    let note = fs::read_to_string(ws.join(".muster/WORKSPACE.md")).unwrap();

    // jj colocates a workspace besides the default one from 0.46 on.
    if jj_version(&sandbox) < (0, 46) {
        assert!(
            !ws.join(".git").exists(),
            "this jj cannot colocate a workspace"
        );
        assert!(note.contains("no `.git`"));
        return;
    }

    assert!(ws.join(".git").exists(), "the workspace is a git worktree");
    sandbox.vcs(&ws, "git", &["status"]);
    let head = sandbox.vcs(&ws, "git", &["rev-parse", "HEAD"]);
    let parent = sandbox.vcs(
        &ws,
        "jj",
        &["log", "--no-graph", "-r", "@-", "-T", "commit_id"],
    );
    assert_eq!(
        String::from_utf8_lossy(&head.stdout).trim(),
        String::from_utf8_lossy(&parent.stdout).trim(),
        "git sees the commit the workspace stands on"
    );
    assert!(note.contains("git worktree"));
    assert!(!note.contains("no `.git`"));
}

#[test]
fn declining_colocation_leaves_a_plain_git_repository_on_worktrees() {
    let sandbox = Sandbox::new("worktree");
    let repo = sandbox.git_repo("beta");

    sandbox.ok(
        &sandbox.code(),
        &["adopt", "feat-x", "beta", "--no-colocate"],
    );

    assert!(!repo.join(".jj").exists(), "the repository stays plain git");
    let ws = sandbox.sessions().join("feat-x/beta-feat-x");
    assert!(ws.join(".git").exists(), "a git worktree links back");
    let branch = sandbox.vcs(&ws, "git", &["rev-parse", "--abbrev-ref", "HEAD"]);
    assert_eq!(String::from_utf8_lossy(&branch.stdout).trim(), "feat-x");
}

#[test]
fn one_session_spans_several_repositories_under_one_directory() {
    let sandbox = Sandbox::new("multi");
    let alpha = sandbox.jj_repo("alpha");
    let beta = sandbox.jj_repo("beta");

    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha", "beta"]);

    assert!(sandbox.sessions().join("feat-x/alpha-feat-x").is_dir());
    assert!(sandbox.sessions().join("feat-x/beta-feat-x").is_dir());
    assert!(bookmarks(&sandbox, &alpha).contains("feat-x"));
    assert!(bookmarks(&sandbox, &beta).contains("feat-x"));
}

#[test]
fn add_joins_a_repository_to_the_session_the_caller_stands_in() {
    let sandbox = Sandbox::new("add");
    sandbox.jj_repo("alpha");
    sandbox.jj_repo("beta");

    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    let ws = sandbox.sessions().join("feat-x/alpha-feat-x");
    sandbox.ok(&ws, &["add", "beta"]);

    assert!(sandbox.sessions().join("feat-x/beta-feat-x").is_dir());
}

#[test]
fn add_outside_a_session_says_so() {
    let sandbox = Sandbox::new("add-outside");
    let repo = sandbox.jj_repo("alpha");
    let err = sandbox.fails(&repo, &["add", "alpha"]);
    assert!(err.contains("not inside a session"), "{err}");
}

#[test]
fn listing_reports_the_state_of_every_workspace() {
    let sandbox = Sandbox::new("ls");
    sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    let clean = sandbox.ok(&sandbox.code(), &["ls", "--json"]);
    assert!(clean.contains("\"state\": \"clean\""), "{clean}");

    let ws = sandbox.sessions().join("feat-x/alpha-feat-x");
    fs::write(ws.join("b.txt"), "work\n").unwrap();
    let dirty = sandbox.ok(&sandbox.code(), &["ls", "--json"]);
    assert!(dirty.contains("\"state\": \"dirty\""), "{dirty}");
}

#[test]
fn land_refuses_uncommitted_work_and_accepts_it_once_committed() {
    let sandbox = Sandbox::new("land");
    sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    let ws = sandbox.sessions().join("feat-x/alpha-feat-x");
    fs::write(ws.join("b.txt"), "work\n").unwrap();

    let err = sandbox.fails(&sandbox.code(), &["land", "feat-x"]);
    assert!(err.contains("uncommitted work"), "{err}");

    sandbox.vcs(&ws, "jj", &["commit", "-m", "work"]);
    sandbox.ok(&sandbox.code(), &["land", "feat-x"]);

    let listing = sandbox.ok(&sandbox.code(), &["ls", "--json"]);
    assert_eq!(listing.trim(), "[]", "a landed session is gone from ls");
    assert!(ws.is_dir(), "land without --purge leaves the directory");
}

#[test]
fn land_with_purge_removes_the_directory_and_keeps_the_bookmark() {
    let sandbox = Sandbox::new("purge");
    let repo = sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    let session = sandbox.sessions().join("feat-x");
    fs::write(session.join("alpha-feat-x/b.txt"), "work\n").unwrap();
    sandbox.vcs(
        &session.join("alpha-feat-x"),
        "jj",
        &["commit", "-m", "work"],
    );

    sandbox.ok(&sandbox.code(), &["land", "feat-x", "--purge"]);

    assert!(!session.exists(), "the session directory is gone");
    assert!(
        bookmarks(&sandbox, &repo).contains("feat-x"),
        "the bookmark stays behind"
    );
}

#[test]
fn purge_still_works_on_a_session_that_was_landed_earlier() {
    // Letting the workspaces go is a decision of its own, and it is usually
    // made after the landing rather than with it.
    let sandbox = Sandbox::new("purge-later");
    let repo = sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    let session = sandbox.sessions().join("feat-x");
    fs::write(session.join("alpha-feat-x/b.txt"), "work\n").unwrap();
    sandbox.vcs(
        &session.join("alpha-feat-x"),
        "jj",
        &["commit", "-m", "work"],
    );

    sandbox.ok(&sandbox.code(), &["land", "feat-x"]);
    assert!(session.exists(), "landing alone keeps the directory");

    let out = sandbox.ok(&sandbox.code(), &["land", "feat-x", "--purge"]);
    assert!(out.contains("removed the workspaces"), "{out}");
    assert!(!session.exists(), "the session directory is gone");
    assert!(
        bookmarks(&sandbox, &repo).contains("feat-x"),
        "the bookmark stays behind"
    );
}

#[test]
fn landing_twice_without_purge_is_still_refused() {
    let sandbox = Sandbox::new("land-twice");
    sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);

    sandbox.ok(&sandbox.code(), &["land", "feat-x"]);
    let out = sandbox.muster(&sandbox.code(), &["land", "feat-x"]);

    assert!(!out.status.success(), "a second landing says nothing new");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("was already landed"), "{err}");
}

#[test]
fn drop_discards_the_workspace_and_its_bookmark() {
    let sandbox = Sandbox::new("drop");
    let repo = sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    fs::write(
        sandbox.sessions().join("feat-x/alpha-feat-x/b.txt"),
        "work\n",
    )
    .unwrap();

    sandbox.ok(&sandbox.code(), &["drop", "feat-x", "--yes"]);

    assert!(!sandbox.sessions().join("feat-x").exists());
    assert!(!bookmarks(&sandbox, &repo).contains("feat-x"));
}

#[test]
fn drop_without_confirmation_refuses_when_nobody_can_answer() {
    let sandbox = Sandbox::new("drop-unconfirmed");
    sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);

    let err = sandbox.fails(&sandbox.code(), &["drop", "feat-x"]);
    assert!(err.contains("--yes"), "{err}");
    assert!(sandbox.sessions().join("feat-x").is_dir());
}

#[test]
fn a_bookmark_that_no_backend_accepts_is_refused_before_anything_is_created() {
    let sandbox = Sandbox::new("bad-name");
    let repo = sandbox.jj_repo("alpha");

    let err = sandbox.fails(&repo, &["adopt", "feat/x"]);
    assert!(err.contains("invalid bookmark name"), "{err}");
    assert!(!sandbox.sessions().join("feat").exists());
}

fn payload(tool: &str, field: &str, value: &str, cwd: &Path) -> String {
    serde_json::json!({
        "session_id": "s",
        "cwd": cwd,
        "hook_event_name": "PreToolUse",
        "tool_name": tool,
        "tool_input": { field: value },
    })
    .to_string()
}

/// The note the hook attached, which must never come with a decision.
fn hint(out: &str) -> String {
    let body: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(body["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert!(
        body["hookSpecificOutput"]
            .get("permissionDecision")
            .is_none(),
        "the hook decides nothing: {out}"
    );
    body["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn adopt_registers_every_workspace_with_herdr() {
    let sandbox = Sandbox::new("herdr-register");
    sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);

    let log = sandbox.herdr_log();
    assert!(log.contains("workspace create"), "{log}");
    assert!(log.contains("--label feat-x"), "{log}");
    assert!(log.contains("--no-focus"), "{log}");
    assert!(
        !log.contains("worktree"),
        "herdr worktree is git specific and must never be used: {log}"
    );

    let listing = sandbox.ok(&sandbox.code(), &["ls", "--json"]);
    assert!(listing.contains("\"herdr_id\": \"w1\""), "{listing}");
}

#[test]
fn adopt_works_when_herdr_is_not_installed() {
    let mut sandbox = Sandbox::new("herdr-absent");
    sandbox.without_herdr();
    sandbox.jj_repo("alpha");

    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);

    assert!(sandbox.sessions().join("feat-x/alpha-feat-x").is_dir());
    let listing = sandbox.ok(&sandbox.code(), &["ls", "--json"]);
    assert!(listing.contains("\"herdr_id\": null"), "{listing}");
}

#[test]
fn land_leaves_the_pane_open_and_purge_closes_it() {
    let sandbox = Sandbox::new("herdr-land");
    sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);

    sandbox.ok(&sandbox.code(), &["land", "feat-x"]);
    assert!(
        !sandbox.herdr_log().contains("workspace close"),
        "a landed session keeps its pane and the transcript in it"
    );

    let sandbox = Sandbox::new("herdr-purge");
    sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    sandbox.ok(&sandbox.code(), &["land", "feat-x", "--purge"]);
    assert!(
        sandbox.herdr_log().contains("workspace close w1"),
        "{}",
        sandbox.herdr_log()
    );
}

#[test]
fn drop_closes_the_pane() {
    let sandbox = Sandbox::new("herdr-drop");
    sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);

    sandbox.ok(&sandbox.code(), &["drop", "feat-x", "--yes"]);

    assert!(
        sandbox.herdr_log().contains("workspace close w1"),
        "{}",
        sandbox.herdr_log()
    );
}

#[test]
fn the_gate_notes_a_write_into_a_checkout_and_names_the_remedy() {
    let sandbox = Sandbox::new("gate-note");
    let repo = sandbox.jj_repo("alpha");
    let target = repo.join("src/a.rs");

    let out = sandbox.feed(
        &repo,
        &["hook", "pretooluse"],
        &payload("Write", "file_path", &target.display().to_string(), &repo),
    );

    let note = hint(&out);
    assert!(note.contains("only one changing it"), "{note}");
    assert!(note.contains("muster adopt <bookmark>"), "{note}");
    assert!(note.contains(&repo.display().to_string()), "{note}");
    assert!(
        note.contains("<bookmark>/alpha-<bookmark>/src/a.rs"),
        "{note}"
    );
}

#[test]
fn the_gate_notes_a_conversation_once() {
    let sandbox = Sandbox::new("gate-once");
    let repo = sandbox.jj_repo("alpha");
    let first = payload(
        "Write",
        "file_path",
        &repo.join("src/a.rs").display().to_string(),
        &repo,
    );
    let second = payload(
        "Edit",
        "file_path",
        &repo.join("src/b.rs").display().to_string(),
        &repo,
    );

    let out = sandbox.feed(&repo, &["hook", "pretooluse"], &first);
    hint(&out);
    let out = sandbox.feed(&repo, &["hook", "pretooluse"], &second);

    assert_eq!(
        out, "",
        "the second write of a conversation passes in silence"
    );
}

#[test]
fn the_gate_stays_silent_about_a_write_inside_a_session() {
    let sandbox = Sandbox::new("gate-session");
    sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    let ws = sandbox.sessions().join("feat-x/alpha-feat-x");

    let out = sandbox.feed(
        &ws,
        &["hook", "pretooluse"],
        &payload(
            "Write",
            "file_path",
            &ws.join("src/a.rs").display().to_string(),
            &ws,
        ),
    );

    assert_eq!(out, "", "a write in a session must not be decided on");
}

#[test]
fn the_gate_stays_silent_about_a_write_outside_every_root() {
    let sandbox = Sandbox::new("gate-outside");
    let elsewhere = sandbox.home().join("notes.md");

    let out = sandbox.feed(
        &sandbox.home(),
        &["hook", "pretooluse"],
        &payload(
            "Write",
            "file_path",
            &elsewhere.display().to_string(),
            &sandbox.home(),
        ),
    );

    assert_eq!(out, "");
}

#[test]
fn the_gate_stays_silent_about_bash() {
    let sandbox = Sandbox::new("gate-bash");
    let repo = sandbox.jj_repo("alpha");

    let out = sandbox.feed(
        &repo,
        &["hook", "pretooluse"],
        &payload("Bash", "command", "sed -i s/a/b/ src/a.rs", &repo),
    );

    assert_eq!(out, "", "the gate does not parse shell");
}

#[test]
fn a_symlink_into_a_checkout_does_not_evade_the_gate() {
    let sandbox = Sandbox::new("gate-symlink");
    sandbox.jj_repo("alpha");
    let link = sandbox.root.join("shortcut");
    std::os::unix::fs::symlink(sandbox.code(), &link).unwrap();
    let target = link.join("alpha/src/a.rs");

    let out = sandbox.feed(
        &sandbox.home(),
        &["hook", "pretooluse"],
        &payload(
            "Write",
            "file_path",
            &target.display().to_string(),
            &sandbox.home(),
        ),
    );

    assert!(!out.is_empty(), "a symlinked checkout write is seen");
    hint(&out);
}

#[test]
fn a_relative_climb_back_into_a_checkout_does_not_evade_the_gate() {
    let sandbox = Sandbox::new("gate-dotdot");
    sandbox.jj_repo("alpha");
    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    let ws = sandbox.sessions().join("feat-x/alpha-feat-x");

    let out = sandbox.feed(
        &ws,
        &["hook", "pretooluse"],
        &payload("Write", "file_path", "../../../code/alpha/src/a.rs", &ws),
    );

    assert!(!out.is_empty(), "a climb out of the session is seen");
    hint(&out);
}

/// A real process to wait on, so the handoff is tested against the operating
/// system rather than against a mock of it.
fn victim() -> std::process::Child {
    Command::new("sleep").arg("60").spawn().unwrap()
}

/// The order the calls arrived in, one per line.
fn order(log: &str) -> Vec<&str> {
    log.lines().collect()
}

fn position(log: &str, needle: &str) -> Option<usize> {
    order(log).iter().position(|line| line.contains(needle))
}

#[test]
fn the_handoff_closes_the_old_pane_waits_for_it_to_die_then_resumes() {
    let sandbox = Sandbox::new("handoff-order");
    let mut old = victim();
    let started = std::time::Instant::now();

    sandbox.stop(Some("[]"));
    let out = sandbox.handoff(old.id(), true, 2, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let elapsed = started.elapsed();
    let _ = old.wait();

    let log = sandbox.herdr_log();
    let close = position(&log, "pane close w0:p1").expect(&log);
    let start = position(&log, "agent start feat-x").expect(&log);
    assert!(
        close < start,
        "the old pane closes before the new one starts:\n{log}"
    );
    assert!(
        log.contains("agent start feat-x --kind claude --pane w1:p1 -- --resume s-1 "),
        "{log}"
    );
    let dir = sandbox.sessions().join("feat-x/alpha-feat-x");
    assert!(
        log.contains(&format!("now runs in {}", dir.display())),
        "the conversation is told where it is and goes on by itself:\n{log}"
    );
    let focus = position(&log, "workspace focus w1").expect(&log);
    assert!(
        close < focus && focus < start,
        "the view follows the conversation before the resume holds the call:\n{log}"
    );
    assert!(
        elapsed >= std::time::Duration::from_secs(2),
        "the resume waited for the old process rather than racing it: {elapsed:?}"
    );

    let own = sandbox.handoff_log();
    assert!(own.contains("is gone"), "{own}");
    assert!(own.contains("resumed s-1"), "{own}");
}

#[test]
fn the_handoff_refuses_to_resume_beside_a_process_that_will_not_die() {
    let sandbox = Sandbox::new("handoff-refuse");
    let mut old = victim();

    sandbox.stop(Some("[]"));
    let out = sandbox.handoff(old.id(), false, 0, &[]);
    assert!(!out.status.success(), "a second writer must not be started");
    let _ = old.kill();
    let _ = old.wait();

    let log = sandbox.herdr_log();
    assert!(log.contains("pane close"), "{log}");
    assert!(
        !log.contains("agent start"),
        "no agent may start while the old one lives:\n{log}"
    );
    let own = sandbox.handoff_log();
    assert!(own.contains("refusing to resume"), "{own}");
    assert!(own.contains("herdr agent start feat-x"), "{own}");
}

#[test]
fn a_pane_that_stays_busy_costs_the_move_and_nothing_else() {
    let mut sandbox = Sandbox::new("handoff-busy");
    let mut old = victim();
    sandbox.as_claude_pane(old.id());
    sandbox
        .agent_env
        .push(("FAKE_BUSY_PANE".into(), "w1:p1".into()));
    sandbox
        .agent_env
        .push(("MUSTER_PROMPT_TIMEOUT_MS".into(), "400".into()));
    sandbox.jj_repo("alpha");

    let out = sandbox.muster(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    assert!(out.status.success(), "the workspace is still made");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("never came to a shell prompt"), "{err}");
    assert!(err.contains("herdr agent start feat-x"), "{err}");

    let log = sandbox.herdr_log();
    assert!(log.contains("workspace create"), "{log}");
    assert!(
        !log.contains("pane close"),
        "a conversation that cannot land keeps the pane it has:\n{log}"
    );
    assert!(!log.contains("agent start"), "{log}");

    let _ = old.kill();
    let _ = old.wait();
}

#[test]
fn a_move_that_cannot_finish_leaves_the_command_in_the_new_pane() {
    // The old pane is gone by this point, so the log nobody is looking at is
    // not where the way out belongs.
    let sandbox = Sandbox::new("handoff-stranded");
    let mut old = victim();

    sandbox.stop(Some("[]"));
    let out = sandbox.handoff(
        old.id(),
        true,
        0,
        &[
            ("FAKE_BUSY_PANE", "w1:p1"),
            ("MUSTER_PROMPT_TIMEOUT_MS", "400"),
        ],
    );
    assert!(!out.status.success(), "the move did not finish");
    let _ = old.wait();

    let log = sandbox.herdr_log();
    // The typed-out command says "agent start" too, so only a call of its own
    // counts here.
    assert!(
        !order(&log)
            .iter()
            .any(|line| line.starts_with("agent start")),
        "{log}"
    );
    assert!(
        log.contains("pane send-text w1:p1 herdr agent start feat-x"),
        "the resume is typed where the human is looking:\n{log}"
    );
    let own = sandbox.handoff_log();
    assert!(own.contains("resume by hand"), "{own}");
}

#[test]
fn adopt_from_a_plain_shell_does_not_touch_any_pane() {
    let sandbox = Sandbox::new("handoff-shell");
    sandbox.jj_repo("alpha");

    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);

    let log = sandbox.herdr_log();
    assert!(log.contains("workspace create"), "{log}");
    assert!(
        !log.contains("pane close"),
        "a shell has no conversation to move:\n{log}"
    );
}

#[test]
fn no_handoff_keeps_the_conversation_where_it_is() {
    let mut sandbox = Sandbox::new("handoff-optout");
    let mut old = victim();
    sandbox.as_claude_pane(old.id());
    sandbox.jj_repo("alpha");

    sandbox.ok(
        &sandbox.code(),
        &["adopt", "feat-x", "alpha", "--no-handoff"],
    );
    std::thread::sleep(std::time::Duration::from_millis(500));

    let log = sandbox.herdr_log();
    assert!(!log.contains("pane close"), "{log}");
    let _ = old.kill();
    let _ = old.wait();
}

#[test]
fn adopt_inside_a_claude_pane_moves_the_conversation() {
    let mut sandbox = Sandbox::new("handoff-adopt");
    let mut old = victim();
    sandbox.as_claude_pane(old.id());
    sandbox.jj_repo("alpha");

    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    sandbox.stop(Some("[]"));

    // The move runs detached, so the assertion waits for it rather than
    // assuming it already happened.
    let mut log = String::new();
    for _ in 0..100 {
        log = sandbox.herdr_log();
        if log.contains("agent start") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = old.wait();

    let create = position(&log, "workspace create").expect(&log);
    let close = position(&log, "pane close w0:p1").expect(&log);
    let start = position(&log, "agent start feat-x").expect(&log);
    assert!(
        create < close && close < start,
        "create, then close the old pane, then resume:\n{log}"
    );
    assert!(log.contains("-- --resume s-1"), "{log}");
}

#[test]
fn a_resume_that_goes_straight_to_work_counts_as_resumed() {
    // herdr waits for the agent to take input, and a conversation that opens
    // on the notices of cut-off tasks is busy instead, so herdr times out
    // while claude runs in the pane.
    let sandbox = Sandbox::new("handoff-busy-resume");
    let mut old = victim();

    sandbox.stop(Some("[]"));
    let out = sandbox.handoff(old.id(), true, 0, &[("FAKE_START_FAILS", "timeout")]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = old.wait();

    let log = sandbox.herdr_log();
    assert!(
        !log.contains("pane send-text"),
        "nothing is typed into a conversation that runs:\n{log}"
    );
    let own = sandbox.handoff_log();
    assert!(own.contains("claude runs in w1:p1 anyway"), "{own}");
    assert!(own.contains("resumed s-1"), "{own}");
}

#[test]
fn a_resume_that_never_ran_still_leaves_the_command_in_the_new_pane() {
    let sandbox = Sandbox::new("handoff-dead-resume");
    let mut old = victim();

    sandbox.stop(Some("[]"));
    let out = sandbox.handoff(old.id(), true, 0, &[("FAKE_START_FAILS", "dead")]);
    assert!(!out.status.success(), "the move did not finish");
    let _ = old.wait();

    let log = sandbox.herdr_log();
    assert!(
        log.contains("pane send-text w1:p1 herdr agent start feat-x"),
        "{log}"
    );
}

#[test]
fn the_handoff_waits_for_background_work_to_end_before_closing() {
    let sandbox = Sandbox::new("handoff-waits");
    let mut old = victim();
    sandbox.stop(Some(
        r#"[{"id":"a1","type":"subagent","status":"running","description":"review"}]"#,
    ));

    let mut handoff = sandbox
        .handoff_command(old.id(), true, 0, &[])
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    assert!(
        !sandbox.herdr_log().contains("pane close"),
        "closing now would end the running agent:\n{}",
        sandbox.herdr_log()
    );

    sandbox.stop(Some("[]"));
    assert!(
        handoff.wait().unwrap().success(),
        "{}",
        sandbox.handoff_log()
    );
    let _ = old.wait();

    let log = sandbox.herdr_log();
    assert!(log.contains("pane close w0:p1"), "{log}");
    assert!(log.contains("agent start feat-x"), "{log}");
}

#[test]
fn a_turn_end_without_a_task_list_keeps_the_pane() {
    let sandbox = Sandbox::new("handoff-no-list");
    let mut old = victim();
    sandbox.stop(None);

    let out = sandbox.handoff(old.id(), true, 0, &[]);
    assert!(!out.status.success(), "unseen work must not be ended");
    let _ = old.kill();
    let _ = old.wait();

    assert!(!sandbox.herdr_log().contains("pane close"));
    let own = sandbox.handoff_log();
    assert!(own.contains("without a background task list"), "{own}");
    assert!(own.contains("herdr agent start feat-x"), "{own}");
}

#[test]
fn a_turn_end_from_before_adopt_does_not_start_the_move() {
    let mut sandbox = Sandbox::new("handoff-stale-stop");
    let mut old = victim();
    sandbox.as_claude_pane(old.id());
    sandbox
        .agent_env
        .push(("MUSTER_IDLE_TIMEOUT_MS".into(), "800".into()));
    sandbox.jj_repo("alpha");
    sandbox.stop(Some("[]"));

    let out = sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "alpha"]);
    assert!(out.contains("once this turn ends"), "{out}");

    let log_path = sandbox.sessions().join("feat-x/handoff.log");
    let mut own = String::new();
    for _ in 0..50 {
        own = fs::read_to_string(&log_path).unwrap_or_default();
        if own.contains("stays in") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(own.contains("never reported its end"), "{own}");
    assert!(!sandbox.herdr_log().contains("pane close"));

    let _ = old.kill();
    let _ = old.wait();
}

#[test]
fn a_repository_in_a_place_gets_its_session_there_and_every_verb_finds_it() {
    let mut sandbox = Sandbox::new("places");
    let place = sandbox.code().join("work");
    let place_sessions = place.join("sessions");
    fs::create_dir_all(&place).unwrap();
    let alpha = sandbox.jj_repo("work/alpha");
    sandbox.jj_repo("beta");
    sandbox.agent_env.push((
        "MUSTER_SESSION_PLACES".into(),
        format!("{}={}", place.display(), place_sessions.display()),
    ));

    sandbox.ok(&alpha, &["adopt", "feat-x"]);
    let session = place_sessions.join("feat-x");
    assert!(session.join(".muster.json").exists());
    assert!(!sandbox.sessions().join("feat-x").exists());

    let gamma = sandbox.jj_repo("work/gamma");
    sandbox.ok(
        &session.join("alpha-feat-x"),
        &["add", gamma.to_str().unwrap()],
    );
    assert!(session.join("gamma-feat-x").is_dir());

    let listing = sandbox.ok(&sandbox.code(), &["ls"]);
    assert!(listing.contains("feat-x"), "{listing}");

    sandbox.ok(&sandbox.code(), &["land", "feat-x", "--purge"]);
    assert!(!session.exists());
}

/// Sandbox with one place `code/work` and a repository inside and outside it.
fn sandbox_with_place(label: &str) -> (Sandbox, PathBuf, PathBuf, PathBuf) {
    let mut sandbox = Sandbox::new(label);
    let place = sandbox.code().join("work");
    let place_sessions = place.join("sessions");
    fs::create_dir_all(&place).unwrap();
    let inside = sandbox.jj_repo("work/alpha");
    let outside = sandbox.jj_repo("beta");
    sandbox.agent_env.push((
        "MUSTER_SESSION_PLACES".into(),
        format!("{}={}", place.display(), place_sessions.display()),
    ));
    (sandbox, place_sessions, inside, outside)
}

#[test]
fn add_refuses_a_repository_of_another_place() {
    let (sandbox, place_sessions, inside, outside) = sandbox_with_place("mix-into-place");
    sandbox.ok(&inside, &["adopt", "feat-x"]);
    let session = place_sessions.join("feat-x");

    let err = sandbox.fails(&session.join("alpha-feat-x"), &["add", "beta"]);
    assert!(err.contains("separate session"), "{err}");
    assert!(err.contains(&outside.display().to_string()), "{err}");
    assert!(!session.join("beta-feat-x").exists());
}

#[test]
fn add_refuses_a_place_repository_in_a_default_session() {
    let (sandbox, _, inside, outside) = sandbox_with_place("mix-into-default");
    sandbox.ok(&outside, &["adopt", "feat-y"]);
    let session = sandbox.sessions().join("feat-y");

    let err = sandbox.fails(
        &session.join("beta-feat-y"),
        &["add", inside.to_str().unwrap()],
    );
    assert!(err.contains("separate session"), "{err}");
    assert!(!session.join("alpha-feat-y").exists());
}

#[test]
fn adopt_refuses_repositories_of_different_places_before_creating_anything() {
    let (sandbox, place_sessions, _, _) = sandbox_with_place("mix-adopt");
    let err = sandbox.fails(&sandbox.code(), &["adopt", "feat-z", "work/alpha", "beta"]);
    assert!(err.contains("separate session"), "{err}");
    assert!(!place_sessions.join("feat-z").exists());
    assert!(!sandbox.sessions().join("feat-z").exists());
}
