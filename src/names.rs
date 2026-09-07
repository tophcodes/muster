//! Names muster hands to the version control systems and to the filesystem.
//!
//! A session is named by its bookmark, and that one string becomes a jj
//! bookmark, a git branch, a directory under the sessions root and part of
//! every workspace directory name. It therefore has to satisfy all four at
//! once, which is stricter than any of them alone.

use std::path::Path;

/// Rejects a bookmark name that cannot serve as all of a jj bookmark, a git
/// branch and a single directory component.
///
/// Slashes are rejected although git accepts them, because the session
/// directory is one level under the sessions root and a slash would nest it.
pub fn validate_bookmark(name: &str) -> Result<(), String> {
    let reject = |why: &str| Err(format!("invalid bookmark name {name:?}: {why}"));

    if name.is_empty() {
        return reject("empty");
    }
    if name.starts_with('-') {
        return reject("starts with a dash, which reads as an option");
    }
    if name.starts_with('.') || name.ends_with('.') {
        return reject("starts or ends with a dot");
    }
    if name.ends_with(".lock") {
        return reject("ends with .lock, which git reserves");
    }
    if name.contains("..") {
        return reject("contains ..");
    }
    if name == "@" {
        return reject("@ addresses the working copy");
    }
    for c in name.chars() {
        if c.is_whitespace() {
            return reject("contains whitespace");
        }
        if c.is_control() {
            return reject("contains a control character");
        }
        if "/\\~^:?*[]{}\"'`$".contains(c) {
            return reject(&format!("contains {c:?}"));
        }
    }
    Ok(())
}

/// The directory a repository's workspace takes inside the session directory.
pub fn workspace_dir_name(repo: &str, bookmark: &str) -> String {
    format!("{repo}-{bookmark}")
}

/// A bookmark reduced to what herdr accepts as an agent name: one to
/// thirty-two characters of lowercase letters, digits, `-` and `_`, starting
/// with a letter.
pub fn agent_slug(bookmark: &str) -> String {
    let mut slug = String::new();
    for c in bookmark.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_string();
    let slug = match slug.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => slug,
        _ => format!("s-{slug}"),
    };
    slug.chars()
        .take(32)
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

/// The short name of a repository, which is the directory it lives in.
pub fn repo_name(repo: &Path) -> Option<String> {
    repo.file_name().map(|n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn plain_names_pass() {
        for name in ["feat", "feat-x", "fix_42", "muster.v2", "ä-umlaut"] {
            assert!(validate_bookmark(name).is_ok(), "{name} should be valid");
        }
    }

    #[test]
    fn names_that_break_a_backend_or_the_filesystem_fail() {
        for name in [
            "",
            "-x",
            ".hidden",
            "trailing.",
            "feat/x",
            "a..b",
            "with space",
            "@",
            "star*",
            "quote\"d",
            "back\\slash",
            "feat.lock",
        ] {
            assert!(
                validate_bookmark(name).is_err(),
                "{name:?} should be rejected"
            );
        }
    }

    #[test]
    fn workspace_directory_joins_repo_and_bookmark() {
        assert_eq!(workspace_dir_name("erker", "feat-x"), "erker-feat-x");
    }

    #[test]
    fn an_agent_name_keeps_what_herdr_accepts() {
        assert_eq!(agent_slug("feat-x"), "feat-x");
        assert_eq!(agent_slug("Fix_42"), "fix_42");
    }

    #[test]
    fn an_agent_name_replaces_what_herdr_rejects() {
        assert_eq!(agent_slug("muster.v2"), "muster-v2");
        assert_eq!(agent_slug("ae-uber"), "ae-uber");
        assert_eq!(agent_slug("2fa"), "s-2fa");
        assert_eq!(agent_slug("ueber"), "ueber");
    }

    #[test]
    fn an_agent_name_stays_within_the_length_herdr_takes() {
        let long = agent_slug(&"a".repeat(60));
        assert_eq!(long.len(), 32);
    }

    #[test]
    fn repository_name_is_its_directory() {
        assert_eq!(
            repo_name(&PathBuf::from("/home/toph/code/erker")),
            Some("erker".to_string())
        );
        assert_eq!(repo_name(&PathBuf::from("/")), None);
    }
}
