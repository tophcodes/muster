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
        Sandbox { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn sessions(&self) -> PathBuf {
        self.root.join("sessions")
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
            .env("MUSTER_REPO_ROOTS", self.code())
            // No herdr in a test run. muster has to work anyway.
            .env("MUSTER_HERDR", self.root.join("no-such-herdr"))
            .output()
            .unwrap()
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

#[test]
fn a_plain_git_repository_is_colocated_and_its_workspace_has_no_git() {
    let sandbox = Sandbox::new("colocate");
    let repo = sandbox.git_repo("beta");
    assert!(!repo.join(".jj").exists());

    sandbox.ok(&sandbox.code(), &["adopt", "feat-x", "beta"]);

    assert!(repo.join(".jj").is_dir(), "the repository speaks jj now");
    let ws = sandbox.sessions().join("feat-x/beta-feat-x");
    assert!(ws.join(".jj").exists());
    assert!(
        !ws.join(".git").exists(),
        "a jj workspace carries no git directory"
    );
    let note = fs::read_to_string(ws.join(".muster/WORKSPACE.md")).unwrap();
    assert!(note.contains("no `.git`"));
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
