//! muster: a session coordinator for parallel coding agents.
//!
//! A session is a directory under the sessions root holding one workspace per
//! repository it touches, and every workspace carries the session's bookmark
//! in its own repository.

mod backend;
mod cmds;
mod herdr;
mod hook;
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
    /// Read a PreToolUse payload on stdin and deny a write aimed at one of
    /// the human's own checkouts. Every other call passes without a decision.
    #[command(name = "pretooluse")]
    PreToolUse,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let done = match &cli.command {
        Command::Adopt {
            bookmark,
            repos,
            no_colocate,
        } => cmds::adopt(bookmark, repos, !no_colocate),
        Command::Add { repos, no_colocate } => cmds::add(repos, !no_colocate),
        Command::Ls { json } => cmds::ls(*json),
        Command::Land { bookmark, purge } => cmds::land(bookmark, *purge),
        Command::Drop { bookmark, yes } => cmds::drop(bookmark, *yes),
        Command::Hook { event } => match event {
            HookEvent::PreToolUse => hook::pretooluse(),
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
