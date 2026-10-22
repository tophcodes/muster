//! What each verb does.

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::backend::{self, Backend};
use crate::handoff;
use crate::herdr;
use crate::ledger;
use crate::names;
use crate::notes;
use crate::paths;
use crate::session::{self, Session, Status, Workspace};

fn is_repo(path: &Path) -> bool {
    backend::detect(path).is_some()
}

fn cwd() -> Result<PathBuf, String> {
    std::env::current_dir().map_err(|e| format!("cannot read the working directory: {e}"))
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The repositories a verb was given, or the one the caller stands in.
fn wanted_repos(args: &[String]) -> Result<Vec<PathBuf>, String> {
    let here = canonical(&cwd()?);
    if args.is_empty() {
        let repo =
            paths::enclosing_repo(&here, &is_repo).ok_or("no repository here, and none named")?;
        return Ok(vec![repo]);
    }
    let roots = paths::repo_roots();
    args.iter()
        .map(|arg| paths::resolve_repo(arg, &here, &roots, &is_repo).map(|p| canonical(&p)))
        .collect()
}

/// A session holds the repositories of one place only: each repository's
/// sessions root has to be the one the session directory sits in. Work that
/// spans places gets one session per place.
fn same_place(dir: &Path, repos: &[PathBuf]) -> Result<(), String> {
    let root = dir.parent().unwrap_or(dir);
    for repo in repos {
        let wanted = paths::sessions_root_for(repo);
        if canonical(&wanted) != canonical(root) {
            return Err(format!(
                "{} keeps its sessions in {}, and this session lives in {}; \
                 start a separate session for it: cd {} && muster adopt <bookmark>",
                repo.display(),
                wanted.display(),
                root.display(),
                repo.display()
            ));
        }
    }
    Ok(())
}

/// Adopts one repository and reports the herdr pane its workspace got, which
/// is where a conversation would be resumed.
fn adopt_one(
    session: &mut Session,
    repo: &Path,
    colocate: bool,
) -> Result<Option<handoff::Landing>, String> {
    let repo_name = names::repo_name(repo).ok_or("a repository needs a directory name")?;
    let name = names::workspace_dir_name(&repo_name, &session.bookmark);
    let path = session.dir.join(&name);

    let plan = backend::plan(backend::detect(repo), colocate)
        .map_err(|e| format!("{}: {e}", repo.display()))?;
    if plan == backend::Plan::ColocateThenWorkspace {
        backend::colocate(repo)?;
    }
    let backend = plan.backend();

    backend::add_workspace(backend, repo, &path, &name, &session.bookmark)?;
    notes::write(&path, backend, &name, repo, &session.bookmark)?;

    let registered = herdr::register(&path, &session.bookmark);
    if registered.is_none() {
        eprintln!("muster: herdr did not register {name}; the workspace works without it");
    }
    let landing = registered.as_ref().map(|r| handoff::Landing {
        pane: r.pane_id.clone(),
        workspace: r.workspace_id.clone(),
        dir: path.clone(),
    });

    session.workspaces.push(Workspace {
        repo: repo.to_path_buf(),
        path,
        name,
        backend,
        herdr_id: registered.map(|r| r.workspace_id),
    });
    Ok(landing)
}

/// `muster adopt <bookmark> [<repo>...]`
pub fn adopt(
    bookmark: &str,
    repos: &[String],
    colocate: bool,
    handoff: bool,
) -> Result<(), String> {
    names::validate_bookmark(bookmark)?;
    let repos = wanted_repos(repos)?;
    // An existing session keeps its directory. A new one goes where the
    // sessions of its first repository go.
    let dir = match find_session_dir(bookmark) {
        Some(dir) => dir,
        None => paths::session_dir(&paths::sessions_root_for(&repos[0]), bookmark),
    };
    same_place(&dir, &repos)?;

    let mut session = if Session::manifest_path(&dir).exists() {
        let existing = Session::load(&dir)?;
        if existing.status == Status::Landed {
            return Err(format!(
                "session {bookmark} was landed; pick another bookmark or drop it first"
            ));
        }
        existing
    } else {
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        Session::new(bookmark, dir.clone())
    };

    // A session can span several repositories, and a conversation can only be
    // in one pane; it moves into the first workspace of the session.
    let mut landing = None;
    for repo in &repos {
        if session.holds(repo) {
            println!("{} is already in {bookmark}", repo.display());
            continue;
        }
        let made = adopt_one(&mut session, repo, colocate)?;
        landing = landing.or(made);
    }
    session.save()?;
    report(&session);

    if handoff {
        hand_over(&session, landing.as_ref());
    }
    Ok(())
}

/// Moves the calling conversation into the session, when there is one to move.
///
/// The caller is the process that gets closed, so this only starts the
/// detached half and returns. The move waits for the turn that runs this to
/// end, and everything reported afterwards goes to the log in the session
/// directory, because the pane it would print to is gone by then.
fn hand_over(session: &Session, landing: Option<&handoff::Landing>) {
    let after_ms = ledger::now_ms();
    let origin = handoff::Origin::from_env();
    let claude = origin.pane.as_deref().and_then(herdr::claude_pid);
    let name = names::agent_slug(&session.bookmark);

    let Some(plan) = handoff::plan(&origin, claude, landing, &name) else {
        return;
    };

    // Nothing is closed before the pane that would take the conversation can
    // take it. A pane that never comes to a prompt costs the move and leaves
    // the conversation where the human can still reach it, which is the half
    // of this that must not fail.
    if !handoff::await_prompt(&plan.new_pane, handoff::prompt_timeout()) {
        eprintln!(
            "muster: {} never came to a shell prompt; staying in this pane. \
             The workspace is there, and the move finishes by hand: {}",
            plan.new_pane,
            handoff::by_hand(&plan)
        );
        return;
    }

    let log = session.dir.join("handoff.log");
    match handoff::spawn(&plan, after_ms, &log) {
        Ok(()) => println!(
            "this session moves into {} once this turn ends with no background \
             work left; end the turn now. The pane closes then, the \
             conversation resumes there, and {} records the move",
            plan.new_pane,
            log.display()
        ),
        Err(e) => eprintln!("muster: {e}; staying in this pane"),
    }
}

/// `muster add <repo>...`
pub fn add(repos: &[String], colocate: bool) -> Result<(), String> {
    let roots = paths::all_sessions_roots();
    let here = canonical(&cwd()?);
    let found = roots.iter().find_map(|root| {
        paths::session_of(&here, &canonical(root)).map(|bookmark| (root, bookmark))
    });
    let Some((root, bookmark)) = found else {
        let listed: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
        return Err(format!(
            "not inside a session; {} hold them, or name a bookmark with `muster adopt`",
            listed.join(", ")
        ));
    };
    let mut session = Session::load(&paths::session_dir(root, &bookmark))?;
    if session.status == Status::Landed {
        return Err(format!("session {bookmark} was landed"));
    }

    let repos = wanted_repos(repos)?;
    same_place(&session.dir, &repos)?;
    for repo in &repos {
        if session.holds(repo) {
            println!("{} is already in {bookmark}", repo.display());
            continue;
        }
        adopt_one(&mut session, repo, colocate)?;
    }
    session.save()?;
    report(&session);
    Ok(())
}

fn report(session: &Session) {
    println!("session {} at {}", session.bookmark, session.dir.display());
    for ws in &session.workspaces {
        println!("  {}  {}  {}", ws.name, ws.backend, ws.path.display());
    }
}

/// What `ls` reports about a workspace on disk.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Clean,
    Dirty,
    /// The directory the manifest names is gone.
    Missing,
}

impl State {
    fn of(ws: &Workspace) -> State {
        if !ws.path.is_dir() {
            return State::Missing;
        }
        match backend::is_dirty(ws.backend, &ws.path) {
            Ok(true) => State::Dirty,
            Ok(false) => State::Clean,
            Err(_) => State::Missing,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            State::Clean => "clean",
            State::Dirty => "dirty",
            State::Missing => "missing",
        }
    }
}

#[derive(Serialize)]
struct WorkspaceView<'a> {
    name: &'a str,
    repo: &'a Path,
    path: &'a Path,
    backend: Backend,
    state: State,
    herdr_id: Option<&'a str>,
}

#[derive(Serialize)]
struct SessionView<'a> {
    bookmark: &'a str,
    created: u64,
    dir: &'a Path,
    workspaces: Vec<WorkspaceView<'a>>,
}

/// `muster ls [--json]`
pub fn ls(json: bool) -> Result<(), String> {
    let roots = paths::all_sessions_roots();
    let sessions: Vec<Session> = roots
        .iter()
        .flat_map(|root| session::all(root))
        .filter(|s| s.status == Status::Active)
        .collect();

    let views: Vec<SessionView<'_>> = sessions
        .iter()
        .map(|s| SessionView {
            bookmark: &s.bookmark,
            created: s.created,
            dir: &s.dir,
            workspaces: s
                .workspaces
                .iter()
                .map(|w| WorkspaceView {
                    name: &w.name,
                    repo: &w.repo,
                    path: &w.path,
                    backend: w.backend,
                    state: State::of(w),
                    herdr_id: w.herdr_id.as_deref(),
                })
                .collect(),
        })
        .collect();

    if json {
        let body = serde_json::to_string_pretty(&views)
            .map_err(|e| format!("cannot serialise the listing: {e}"))?;
        println!("{body}");
        return Ok(());
    }

    if views.is_empty() {
        let listed: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
        println!("no sessions in {}", listed.join(", "));
        return Ok(());
    }
    for view in &views {
        println!("{}  ({} workspaces)", view.bookmark, view.workspaces.len());
        for ws in &view.workspaces {
            println!(
                "  {:<28} {:<4} {:<8} {}",
                ws.name,
                ws.backend.to_string(),
                ws.state.label(),
                ws.repo.display()
            );
        }
    }
    Ok(())
}

fn load_session(bookmark: &str) -> Result<Session, String> {
    names::validate_bookmark(bookmark)?;
    let dir = find_session_dir(bookmark).ok_or_else(|| format!("no session {bookmark}"))?;
    Session::load(&dir)
}

/// The directory of an existing session, looked up in every sessions root.
fn find_session_dir(bookmark: &str) -> Option<PathBuf> {
    paths::all_sessions_roots()
        .iter()
        .map(|root| paths::session_dir(root, bookmark))
        .find(|dir| Session::manifest_path(dir).exists())
}

/// Closes the pane the workspace was registered as, best effort.
fn close_pane(ws: &Workspace) {
    if let Some(id) = &ws.herdr_id {
        herdr::close(id);
    }
}

fn detach(ws: &Workspace) -> Result<(), String> {
    backend::forget_workspace(ws.backend, &ws.repo, &ws.path, &ws.name)?;
    if ws.path.exists() {
        fs::remove_dir_all(&ws.path)
            .map_err(|e| format!("cannot remove {}: {e}", ws.path.display()))?;
    }
    Ok(())
}

/// `muster land <bookmark> [--purge]`
///
/// The bookmark and its commits stay in every repository the session touched.
/// Merging and publishing stay manual.
pub fn land(bookmark: &str, purge: bool) -> Result<(), String> {
    let mut session = load_session(bookmark)?;
    let already = session.status == Status::Landed;
    // Landing keeps the workspaces, and the decision to let them go comes
    // later as often as not: the transcript got read, the directory is done
    // with. `--purge` is that second step, so it works on a landed session.
    if already && !purge {
        return Err(format!("session {bookmark} was already landed"));
    }

    let dirty: Vec<&Workspace> = session
        .workspaces
        .iter()
        .filter(|w| matches!(State::of(w), State::Dirty))
        .collect();
    if !dirty.is_empty() {
        let names: Vec<&str> = dirty.iter().map(|w| w.name.as_str()).collect();
        return Err(format!(
            "uncommitted work in {}; commit it or use `muster drop` to discard it",
            names.join(", ")
        ));
    }

    if purge {
        // The directory goes, so the pane goes with it.
        for ws in &session.workspaces {
            detach(ws)?;
            close_pane(ws);
        }
        fs::remove_dir_all(&session.dir)
            .map_err(|e| format!("cannot remove {}: {e}", session.dir.display()))?;
        if already {
            println!("removed the workspaces of {bookmark}; the bookmark stays");
        } else {
            println!("landed {bookmark} and removed its workspaces; the bookmark stays");
        }
    } else {
        // The workspaces and their herdr panes stay: the transcript in a pane
        // is often the reason to come back to a landed session.
        session.status = Status::Landed;
        session.save()?;
        println!("landed {bookmark}; {} stays on disk", session.dir.display());
    }
    Ok(())
}

/// `muster drop <bookmark> --yes`
///
/// Discards the workspaces and the bookmark they carry.
pub fn drop(bookmark: &str, yes: bool) -> Result<(), String> {
    let session = load_session(bookmark)?;
    if !yes {
        confirm(bookmark)?;
    }

    for ws in &session.workspaces {
        detach(ws)?;
        if let Err(e) = backend::delete_bookmark(ws.backend, &ws.repo, bookmark) {
            eprintln!("muster: {e}");
        }
        close_pane(ws);
    }
    fs::remove_dir_all(&session.dir)
        .map_err(|e| format!("cannot remove {}: {e}", session.dir.display()))?;
    println!("dropped {bookmark}");
    Ok(())
}

fn confirm(bookmark: &str) -> Result<(), String> {
    if !io::stdin().is_terminal() {
        return Err(format!(
            "drop discards the work in {bookmark}; pass --yes to confirm"
        ));
    }
    print!("discard the work in {bookmark}? type the bookmark to confirm: ");
    io::stdout().flush().ok();
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .map_err(|e| format!("cannot read the answer: {e}"))?;
    if answer.trim() == bookmark {
        Ok(())
    } else {
        Err("not confirmed".to_string())
    }
}
