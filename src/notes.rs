//! The instruction file a workspace carries.
//!
//! An agent's reflex in a checkout is to reach for git. In a jj workspace cut
//! from a colocated repository there is no `.git` at all, so every git command
//! fails and the agent reports that the workspace is broken. The file states
//! the jj equivalents at the place where the agent stands.

use std::fs;
use std::path::Path;

/// The directory the note lives in, ignored by both version control systems
/// through a `.gitignore` that matches everything below it, including itself.
pub const DIR: &str = ".muster";
pub const FILE: &str = "WORKSPACE.md";

use crate::backend::Backend;

pub fn text(backend: Backend, name: &str, repo: &Path, bookmark: &str) -> String {
    let head = format!(
        "# Workspace `{name}`\n\n\
         A workspace of `{}` for the muster session `{bookmark}`.\n\
         Commit here. The checkout this was cut from stays untouched.\n\n",
        repo.display()
    );

    let body = match backend {
        Backend::Jj => format!(
            "## git does not work in this directory\n\n\
             A Jujutsu workspace carries no `.git`, so every git command here fails with\n\
             \"not a git repository\". The Jujutsu equivalents:\n\n\
             | instead of | run |\n\
             | --- | --- |\n\
             | `git status` | `jj status` |\n\
             | `git add` | nothing, jj tracks new files on its own |\n\
             | `git commit -m M` | `jj commit -m M` |\n\
             | `git commit --amend` | `jj describe` |\n\
             | `git log` | `jj log` |\n\
             | `git diff` | `jj diff` |\n\
             | `git stash` | `jj new` on another change |\n\
             | `git checkout -b B` | `jj bookmark set B` |\n\n\
             The bookmark `{bookmark}` is set on this workspace. Keep working on it\n\
             rather than creating another one.\n\n"
        ),
        Backend::Git => format!(
            "## This is a git worktree\n\n\
             The branch `{bookmark}` is checked out here and is live in this worktree\n\
             alone. git refuses to check it out anywhere else while that holds.\n\
             Stay on it rather than switching branches.\n\n"
        ),
    };

    let tail = format!(
        "## Finishing\n\n\
         Leave nothing uncommitted, then run `muster land {bookmark}`.\n\
         `muster drop {bookmark} --yes` discards the workspace and its work.\n"
    );

    head + &body + &tail
}

/// Writes the note into the workspace without making it dirty.
pub fn write(
    path: &Path,
    backend: Backend,
    name: &str,
    repo: &Path,
    bookmark: &str,
) -> Result<(), String> {
    let dir = path.join(DIR);
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    // The pattern covers this file too, so the whole directory is invisible to
    // jj's snapshot and to git status.
    fs::write(dir.join(".gitignore"), "*\n")
        .map_err(|e| format!("cannot write the workspace ignore file: {e}"))?;
    fs::write(dir.join(FILE), text(backend, name, repo, bookmark))
        .map_err(|e| format!("cannot write the workspace instructions: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_jj_note_names_the_missing_git_and_the_bookmark() {
        let note = text(
            Backend::Jj,
            "erker-feat",
            &PathBuf::from("/code/erker"),
            "feat",
        );
        assert!(note.contains("no `.git`"));
        assert!(note.contains("jj commit -m M"));
        assert!(note.contains("muster land feat"));
    }

    #[test]
    fn the_git_note_does_not_claim_git_is_missing() {
        let note = text(
            Backend::Git,
            "erker-feat",
            &PathBuf::from("/code/erker"),
            "feat",
        );
        assert!(!note.contains("no `.git`"));
        assert!(note.contains("git worktree"));
    }
}
