//! muster: a session coordinator for parallel coding agents.
//!
//! A session is a directory under the sessions root holding one workspace per
//! repository it touches, and every workspace carries the session's bookmark
//! in its own repository.

mod backend;
mod cmds;
mod handoff;
mod herdr;
mod hook;
mod ledger;
mod names;
mod notes;
mod paths;
mod session;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "muster",
    about = "Directories and bookmarks for agent sessions",
    version
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Isolate the current session: one workspace per repository, all on the
    /// same bookmark.
    Adopt {
        /// Names the session, the bookmark and the session directory.
        bookmark: String,
        /// Repositories, by path or by name under the repository roots.
        /// Without any, the repository the caller stands in.
        repos: Vec<String>,
        /// Adopt a plain git repository with `git worktree` instead of
        /// converting it with `jj git init --colocate`.
        #[arg(long)]
        no_colocate: bool,
        /// Keep the conversation in the pane it is in.
        #[arg(long)]
        no_handoff: bool,
    },
    /// Add a repository to the session the working directory belongs to.
    Add {
        repos: Vec<String>,
        #[arg(long)]
        no_colocate: bool,
    },
    /// Sessions, their workspaces and whether each holds uncommitted work.
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// Mark a session finished. The bookmark and its commits stay.
    Land {
        bookmark: String,
        /// Also detach the workspaces and remove the session directory.
        #[arg(long)]
        purge: bool,
    },
    /// The detached half of the move into a new pane. Started by `adopt`.
    #[command(hide = true)]
    Handoff {
        #[arg(long)]
        after_ms: u64,
        #[arg(long)]
        old_pane: String,
        #[arg(long)]
        old_pid: u32,
        #[arg(long)]
        new_pane: String,
        #[arg(long)]
        new_workspace: String,
        #[arg(long)]
        dir: std::path::PathBuf,
        #[arg(long)]
        session: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        log: std::path::PathBuf,
    },
    /// Hooks Claude Code calls into.
    Hook {
        #[command(subcommand)]
        event: HookEvent,
    },
    /// Discard a session's workspaces, its bookmark and the work on it.
    Drop {
        bookmark: String,
        /// Confirm without a prompt, which a non-interactive caller needs.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum HookEvent {
    /// Read a PreToolUse payload on stdin and, once per conversation, note a
    /// write aimed at one of the human's own checkouts. Nothing is ever
    /// denied.
    #[command(name = "pretooluse")]
    PreToolUse,
    /// Read a Stop payload on stdin and record the background work still in
    /// flight, which a pending move waits on.
    #[command(name = "stop")]
    Stop,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let done = match &cli.command {
        Command::Adopt {
            bookmark,
            repos,
            no_colocate,
            no_handoff,
        } => cmds::adopt(bookmark, repos, !no_colocate, !no_handoff),
        Command::Add { repos, no_colocate } => cmds::add(repos, !no_colocate),
        Command::Ls { json } => cmds::ls(*json),
        Command::Land { bookmark, purge } => cmds::land(bookmark, *purge),
        Command::Drop { bookmark, yes } => cmds::drop(bookmark, *yes),
        Command::Handoff {
            after_ms,
            old_pane,
            old_pid,
            new_pane,
            new_workspace,
            dir,
            session,
            name,
            log,
        } => handoff::run(
            &handoff::Handoff {
                old_pane: old_pane.clone(),
                old_pid: *old_pid,
                new_pane: new_pane.clone(),
                new_workspace: new_workspace.clone(),
                dir: dir.clone(),
                session: session.clone(),
                name: name.clone(),
            },
            *after_ms,
            log,
        ),
        Command::Hook { event } => match event {
            HookEvent::PreToolUse => hook::pretooluse(),
            HookEvent::Stop => ledger::stop_hook(),
        },
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("muster: {message}");
            ExitCode::FAILURE
        }
    }
}
