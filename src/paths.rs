//! Where sessions live, and how a repository argument becomes a path.

use std::env;
use std::path::{Path, PathBuf};

/// The home directory, which every default below hangs off.
pub fn home() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// The directory holding one subdirectory per session.
///
/// `MUSTER_SESSIONS_DIR` overrides it, which is how a test run stays out of
/// the real one.
pub fn sessions_root() -> PathBuf {
    match env::var_os("MUSTER_SESSIONS_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => home().join("sessions"),
    }
}

/// Repository trees whose sessions live in a directory of their own, as
/// `(repositories, sessions)` pairs.
///
/// `MUSTER_SESSION_PLACES` holds them colon separated, each written
/// `<repositories>=<sessions>`. An entry without `=` is skipped.
pub fn session_places() -> Vec<(PathBuf, PathBuf)> {
    let Some(raw) = env::var_os("MUSTER_SESSION_PLACES") else {
        return Vec::new();
    };
    env::split_paths(&raw)
        .filter_map(|entry| {
            let entry = entry.to_string_lossy().into_owned();
            let (repos, sessions) = entry.split_once('=')?;
            Some((PathBuf::from(repos), PathBuf::from(sessions)))
        })
        .collect()
}

/// The sessions root a repository's sessions go to: the one of the place
/// holding the repository, the most specific place when several do, and the
/// default sessions root otherwise.
pub fn sessions_root_for(repo: &Path) -> PathBuf {
    place_for(repo, &session_places()).unwrap_or_else(sessions_root)
}

/// The sessions directory of the most specific place holding `repo`.
pub fn place_for(repo: &Path, places: &[(PathBuf, PathBuf)]) -> Option<PathBuf> {
    places
        .iter()
        .filter(|(repos, _)| is_under(repo, repos))
        .max_by_key(|(repos, _)| repos.components().count())
        .map(|(_, sessions)| sessions.clone())
}

/// Every directory that holds sessions: the default sessions root first,
/// then the one of each place.
pub fn all_sessions_roots() -> Vec<PathBuf> {
    let mut roots = vec![sessions_root()];
    for (_, sessions) in session_places() {
        if !roots.contains(&sessions) {
            roots.push(sessions);
        }
    }
    roots
}

/// Where muster keeps state that belongs to no single session.
///
/// `MUSTER_STATE_DIR` overrides it; otherwise it follows `XDG_STATE_HOME`.
pub fn state_dir() -> PathBuf {
    if let Some(dir) = env::var_os("MUSTER_STATE_DIR") {
        return PathBuf::from(dir);
    }
    match env::var_os("XDG_STATE_HOME") {
        Some(dir) => PathBuf::from(dir).join("muster"),
        None => home().join(".local/state/muster"),
    }
}

/// The directories a bare repository name is looked up in, most specific
/// first. `MUSTER_REPO_ROOTS` replaces the list, colon separated.
///
/// The same list is what the write gate treats as the human's own checkouts,
/// so every entry has to be a directory that holds repositories and nothing
/// else. The home directory is not one of them.
pub fn repo_roots() -> Vec<PathBuf> {
    match env::var_os("MUSTER_REPO_ROOTS") {
        Some(raw) => env::split_paths(&raw).collect(),
        None => vec![home().join("code"), home().join("infra")],
    }
}

/// The path with symlinks and `..` resolved, for a path that need not exist
/// yet.
///
/// The operating system resolves as much of the path as exists, and the
/// remaining components are applied to that answer. A write to a file about
/// to be created therefore still lands at its true location, and a `..` that
/// climbs out of a directory is followed rather than left in the string.
pub fn resolve(path: &Path) -> PathBuf {
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    let Some(parent) = path.parent() else {
        return path.to_path_buf();
    };
    let mut base = resolve(parent);
    match path.components().next_back() {
        Some(std::path::Component::ParentDir) => {
            base.pop();
        }
        Some(std::path::Component::Normal(name)) => base.push(name),
        _ => {}
    }
    base
}

/// Whether `path` sits at or below `root`. Both are compared component by
/// component, so a sibling whose name merely starts the same way is outside.
pub fn is_under(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

/// The session directory for a bookmark.
pub fn session_dir(root: &Path, bookmark: &str) -> PathBuf {
    root.join(bookmark)
}

/// The bookmark of the session a path sits in, if it sits in one.
///
/// Only the component directly under the sessions root names a session, so a
/// path deep inside a workspace resolves to the same session as the workspace
/// directory itself.
pub fn session_of(path: &Path, root: &Path) -> Option<String> {
    let rest = path.strip_prefix(root).ok()?;
    let first = rest.components().next()?;
    Some(first.as_os_str().to_string_lossy().into_owned())
}

/// Turns a repository argument into a path.
///
/// An argument carrying a separator, or naming a directory in the working
/// directory, is a path. A bare name is looked up in the repository roots.
/// `is_repo` decides what counts as a repository, so the lookup can be tested
/// without a filesystem full of repositories.
pub fn resolve_repo(
    arg: &str,
    cwd: &Path,
    roots: &[PathBuf],
    is_repo: &dyn Fn(&Path) -> bool,
) -> Result<PathBuf, String> {
    let looks_like_path = arg.contains('/') || arg.starts_with('~') || arg == "." || arg == "..";

    if looks_like_path {
        let expanded = if let Some(rest) = arg.strip_prefix("~/") {
            home().join(rest)
        } else {
            cwd.join(arg)
        };
        return if is_repo(&expanded) {
            Ok(expanded)
        } else {
            Err(format!("{} is not a repository", expanded.display()))
        };
    }

    let mut tried = Vec::new();
    for base in std::iter::once(cwd.to_path_buf()).chain(roots.iter().cloned()) {
        let candidate = base.join(arg);
        if is_repo(&candidate) {
            return Ok(candidate);
        }
        tried.push(candidate.display().to_string());
    }
    Err(format!(
        "no repository named {arg:?}; looked in {}",
        tried.join(", ")
    ))
}

/// The repository the caller stands in, found by walking up from `start`.
pub fn enclosing_repo(start: &Path, is_repo: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let mut here = Some(start);
    while let Some(dir) = here {
        if is_repo(dir) {
            return Some(dir.to_path_buf());
        }
        here = dir.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nothing_is_a_repo(_: &Path) -> bool {
        false
    }

    #[test]
    fn a_workspace_path_names_its_session() {
        let root = PathBuf::from("/home/toph/sessions");
        assert_eq!(
            session_of(
                Path::new("/home/toph/sessions/feat-x/erker-feat-x/src"),
                &root
            ),
            Some("feat-x".to_string())
        );
        assert_eq!(
            session_of(Path::new("/home/toph/sessions/feat-x"), &root),
            Some("feat-x".to_string())
        );
    }

    #[test]
    fn outside_the_root_names_no_session() {
        let root = PathBuf::from("/home/toph/sessions");
        assert_eq!(session_of(Path::new("/home/toph/code/erker"), &root), None);
        assert_eq!(session_of(&root, &root), None);
    }

    #[test]
    fn a_repository_in_a_place_gets_that_place_s_sessions() {
        let places = vec![
            (
                PathBuf::from("/home/toph/code"),
                PathBuf::from("/home/toph/code-sessions"),
            ),
            (
                PathBuf::from("/home/toph/code/hausgold"),
                PathBuf::from("/home/toph/code/hausgold/sessions"),
            ),
        ];
        assert_eq!(
            place_for(
                Path::new("/home/toph/code/hausgold/workspaces/main/projects/crm"),
                &places
            ),
            Some(PathBuf::from("/home/toph/code/hausgold/sessions")),
            "the most specific place wins"
        );
        assert_eq!(
            place_for(Path::new("/home/toph/code/erker"), &places),
            Some(PathBuf::from("/home/toph/code-sessions"))
        );
        assert_eq!(place_for(Path::new("/home/toph/infra"), &places), None);
    }

    #[test]
    fn a_bare_name_is_looked_up_in_the_roots() {
        let roots = vec![
            PathBuf::from("/home/toph/code"),
            PathBuf::from("/home/toph"),
        ];
        let is_repo = |p: &Path| p == Path::new("/home/toph/code/erker");
        assert_eq!(
            resolve_repo("erker", Path::new("/tmp"), &roots, &is_repo),
            Ok(PathBuf::from("/home/toph/code/erker"))
        );
    }

    #[test]
    fn the_working_directory_wins_over_the_roots() {
        let roots = vec![PathBuf::from("/home/toph/code")];
        let is_repo =
            |p: &Path| p == Path::new("/work/erker") || p == Path::new("/home/toph/code/erker");
        assert_eq!(
            resolve_repo("erker", Path::new("/work"), &roots, &is_repo),
            Ok(PathBuf::from("/work/erker"))
        );
    }

    #[test]
    fn a_relative_path_resolves_against_the_working_directory() {
        let is_repo = |p: &Path| p == Path::new("/work/sub/erker");
        assert_eq!(
            resolve_repo("sub/erker", Path::new("/work"), &[], &is_repo),
            Ok(PathBuf::from("/work/sub/erker"))
        );
    }

    #[test]
    fn an_unknown_name_reports_where_it_looked() {
        let roots = vec![PathBuf::from("/home/toph/code")];
        let err = resolve_repo("nope", Path::new("/work"), &roots, &nothing_is_a_repo).unwrap_err();
        assert!(err.contains("/work/nope"), "{err}");
        assert!(err.contains("/home/toph/code/nope"), "{err}");
    }

    #[test]
    fn resolving_follows_a_climb_out_of_a_directory() {
        assert_eq!(
            resolve(Path::new("/nowhere/a/b/../../c/d.txt")),
            PathBuf::from("/nowhere/c/d.txt")
        );
    }

    #[test]
    fn resolving_a_trailing_climb_leaves_the_directory() {
        assert_eq!(
            resolve(Path::new("/nowhere/a/b/..")),
            PathBuf::from("/nowhere/a")
        );
    }

    #[test]
    fn resolving_follows_a_symlink_the_filesystem_knows() {
        let base = std::env::temp_dir().join(format!("muster-resolve-{}", std::process::id()));
        let real = base.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = base.join("link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();

        assert_eq!(
            resolve(&link.join("not-yet.txt")),
            std::fs::canonicalize(&real).unwrap().join("not-yet.txt")
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_enclosing_repository_is_the_nearest_ancestor() {
        let is_repo = |p: &Path| p == Path::new("/home/toph/code/erker");
        assert_eq!(
            enclosing_repo(Path::new("/home/toph/code/erker/src/deep"), &is_repo),
            Some(PathBuf::from("/home/toph/code/erker"))
        );
        assert_eq!(enclosing_repo(Path::new("/home/toph"), &is_repo), None);
    }
}
