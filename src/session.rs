//! The record a session directory keeps about itself.
//!
//! The manifest is the only place that remembers which repository a workspace
//! was cut from, which is what `land` and `drop` need in order to detach the
//! workspace from the right repository.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::backend::Backend;

pub const MANIFEST: &str = ".muster.json";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Active,
    Landed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workspace {
    /// The repository the workspace was cut from.
    pub repo: PathBuf,
    pub path: PathBuf,
    /// The workspace name inside the repository, and the directory name under
    /// the session.
    pub name: String,
    pub backend: Backend,
    /// The herdr workspace this one was registered as, when herdr answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub herdr_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub bookmark: String,
    pub created: u64,
    pub status: Status,
    pub workspaces: Vec<Workspace>,
    #[serde(skip)]
    pub dir: PathBuf,
}

impl Session {
    pub fn new(bookmark: &str, dir: PathBuf) -> Self {
        Session {
            bookmark: bookmark.to_string(),
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or_default(),
            status: Status::Active,
            workspaces: Vec::new(),
            dir,
        }
    }

    pub fn manifest_path(dir: &Path) -> PathBuf {
        dir.join(MANIFEST)
    }

    pub fn load(dir: &Path) -> Result<Session, String> {
        let path = Session::manifest_path(dir);
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let mut session: Session = serde_json::from_str(&raw)
            .map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
        session.dir = dir.to_path_buf();
        Ok(session)
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Session::manifest_path(&self.dir);
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| format!("cannot serialise the session: {e}"))?;
        fs::write(&path, body + "\n").map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    pub fn holds(&self, repo: &Path) -> bool {
        self.workspaces.iter().any(|w| w.repo == repo)
    }
}

/// Every session the root holds, ordered by name.
pub fn all(root: &Path) -> Vec<Session> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<Session> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| Session::load(&e.path()).ok())
        .collect();
    found.sort_by(|a, b| a.bookmark.cmp(&b.bookmark));
    found
}
