//! The two version control systems a workspace can be cut from.

use std::fmt;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Jj,
    Git,
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Backend::Jj => "jj",
            Backend::Git => "git",
        })
    }
}

/// What a repository already is. A colocated repository reports `Jj`, because
/// that is the interface muster drives it through.
pub fn detect(repo: &Path) -> Option<Backend> {
    if repo.join(".jj").is_dir() {
        Some(Backend::Jj)
    } else if repo.join(".git").exists() {
        Some(Backend::Git)
    } else {
        None
    }
}

/// How a repository is turned into a workspace.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Plan {
    /// Add a jj workspace to a repository that already speaks jj.
    Workspace,
    /// Colocate the repository first, then add a jj workspace.
    ColocateThenWorkspace,
    /// Add a git worktree and leave the repository as it is.
    Worktree,
}

impl Plan {
    pub fn backend(self) -> Backend {
        match self {
            Plan::Workspace | Plan::ColocateThenWorkspace => Backend::Jj,
            Plan::Worktree => Backend::Git,
        }
    }
}

/// Picks the plan for a repository.
///
/// A plain git repository is colocated, so that every workspace muster cuts is
/// a jj workspace and the instructions inside it are the same everywhere.
/// `colocate = false` keeps such a repository on git worktrees instead.
pub fn plan(found: Option<Backend>, colocate: bool) -> Result<Plan, String> {
    match (found, colocate) {
        (Some(Backend::Jj), _) => Ok(Plan::Workspace),
        (Some(Backend::Git), true) => Ok(Plan::ColocateThenWorkspace),
        (Some(Backend::Git), false) => Ok(Plan::Worktree),
        (None, _) => Err("not a git or jj repository".to_string()),
    }
}

fn run(dir: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "{program} {} failed in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Converts a plain git repository in place so jj drives it from now on.
pub fn colocate(repo: &Path) -> Result<(), String> {
    run(repo, "jj", &["git", "init", "--colocate"]).map(|_| ())
}

/// The local bookmarks a jj repository holds.
fn jj_bookmarks(repo: &Path) -> Result<Vec<String>, String> {
    let out = run(repo, "jj", &["bookmark", "list", "-T", "name ++ \"\\n\""])?;
    Ok(out.lines().map(str::to_string).collect())
}

fn git_branch_exists(repo: &Path, branch: &str) -> bool {
    run(
        repo,
        "git",
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
}

/// Creates the workspace for `bookmark` at `path`, carrying the bookmark.
///
/// An existing bookmark is checked out rather than moved, so re-adopting a
/// session resumes it instead of orphaning what it already holds.
pub fn add_workspace(
    backend: Backend,
    repo: &Path,
    path: &Path,
    name: &str,
    bookmark: &str,
) -> Result<(), String> {
    let target = path.to_string_lossy().into_owned();
    match backend {
        Backend::Jj => {
            let exists = jj_bookmarks(repo)?.iter().any(|b| b == bookmark);
            // Without a bookmark to stand on, the workspace starts from the
            // last committed state of the repository rather than from `@`,
            // which would drag the human's uncommitted work into it.
            let base = if exists { bookmark } else { "@-" };
            // From jj 0.46 on, a workspace of a colocated repository is a git
            // worktree as well when `git.colocate` is on, so tools that need
            // git run in it. The setting overrides the user's default; jj
            // before 0.46 ignores it here and the workspace has no `.git`,
            // where `--colocate` would fail outright.
            run(
                repo,
                "jj",
                &[
                    "--config",
                    "git.colocate=true",
                    "workspace",
                    "add",
                    "--name",
                    name,
                    "-r",
                    base,
                    &target,
                ],
            )?;
            if !exists {
                run(path, "jj", &["bookmark", "set", bookmark, "-r", "@"])?;
            }
            Ok(())
        }
        Backend::Git => {
            if git_branch_exists(repo, bookmark) {
                run(repo, "git", &["worktree", "add", &target, bookmark])?;
            } else {
                run(
                    repo,
                    "git",
                    &["worktree", "add", "-b", bookmark, &target, "HEAD"],
                )?;
            }
            Ok(())
        }
    }
}

/// Whether the workspace holds work no commit records.
pub fn is_dirty(backend: Backend, path: &Path) -> Result<bool, String> {
    match backend {
        // Every state in jj is a commit, so the question is whether the
        // working copy commit carries changes of its own.
        Backend::Jj => {
            let out = run(
                path,
                "jj",
                &[
                    "log",
                    "-r",
                    "@",
                    "--no-graph",
                    "-T",
                    "if(empty, \"clean\", \"dirty\")",
                ],
            )?;
            Ok(out.trim() == "dirty")
        }
        Backend::Git => Ok(!run(path, "git", &["status", "--porcelain"])?
            .trim()
            .is_empty()),
    }
}

/// Detaches the workspace from its repository. The commits and the bookmark
/// stay where they are.
pub fn forget_workspace(
    backend: Backend,
    repo: &Path,
    path: &Path,
    name: &str,
) -> Result<(), String> {
    match backend {
        Backend::Jj => run(repo, "jj", &["workspace", "forget", name]).map(|_| ()),
        Backend::Git => run(
            repo,
            "git",
            &["worktree", "remove", "--force", &path.to_string_lossy()],
        )
        .map(|_| ()),
    }
}

/// Removes the bookmark, leaving the commits reachable only through the
/// repository's operation log.
pub fn delete_bookmark(backend: Backend, repo: &Path, bookmark: &str) -> Result<(), String> {
    match backend {
        Backend::Jj => run(repo, "jj", &["bookmark", "delete", bookmark]).map(|_| ()),
        Backend::Git => run(repo, "git", &["branch", "-D", bookmark]).map(|_| ()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_jj_repository_gets_a_workspace() {
        assert_eq!(plan(Some(Backend::Jj), true), Ok(Plan::Workspace));
        assert_eq!(plan(Some(Backend::Jj), false), Ok(Plan::Workspace));
    }

    #[test]
    fn a_plain_git_repository_is_colocated_by_default() {
        assert_eq!(
            plan(Some(Backend::Git), true),
            Ok(Plan::ColocateThenWorkspace)
        );
    }

    #[test]
    fn a_plain_git_repository_keeps_git_when_colocation_is_declined() {
        assert_eq!(plan(Some(Backend::Git), false), Ok(Plan::Worktree));
    }

    #[test]
    fn a_directory_that_is_neither_is_refused() {
        assert!(plan(None, true).is_err());
    }

    #[test]
    fn every_plan_names_the_backend_that_drives_the_workspace() {
        assert_eq!(Plan::Workspace.backend(), Backend::Jj);
        assert_eq!(Plan::ColocateThenWorkspace.backend(), Backend::Jj);
        assert_eq!(Plan::Worktree.backend(), Backend::Git);
    }
}
