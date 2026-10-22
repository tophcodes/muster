//! Moving a running conversation into the workspace muster just created.
//!
//! A process cannot change pane: it holds a pseudo-terminal that nothing else
//! can take over. What moves is the conversation. The agent is resumed by id
//! in the pane of the new workspace, and the pane it came from is closed, so
//! the workspace it used to sit in empties out and disappears. A workspace
//! several agents share therefore shrinks visibly as each one isolates, which
//! is how a setup that is not working shows itself.
//!
//! The ordering is the correctness property. Two processes on one transcript
//! is the failure this has to rule out, so the old process must be gone before
//! the new one resumes, and it is never assumed to be gone: the handoff waits
//! for the operating system to stop reporting the pid, and gives up rather
//! than starting a second writer.
//!
//! The agent that runs `muster adopt` is the process being closed, so it
//! cannot do this itself. It spawns a detached copy of muster in a session of
//! its own, which survives the pane it was started from.
//!
//! Closing the pane also ends every background agent and shell of the
//! conversation, so the detached half closes nothing until the turn that ran
//! `adopt` has ended and a turn end reports no background work left. The
//! turn ends come from the ledger `muster hook stop` writes.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::herdr;
use crate::ledger;

/// How long the handoff waits for the conversation to end a turn with no
/// background work left. `MUSTER_IDLE_TIMEOUT_MS` overrides it.
fn idle_timeout() -> Duration {
    let ms = std::env::var("MUSTER_IDLE_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60 * 60 * 1000);
    Duration::from_millis(ms)
}

/// How long the handoff waits for the old agent to die before refusing to
/// start a second one. `MUSTER_HANDOFF_TIMEOUT_MS` overrides it.
fn wait_timeout() -> Duration {
    let ms = std::env::var("MUSTER_HANDOFF_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30_000);
    Duration::from_millis(ms)
}

/// What the environment says about the conversation asking to be moved.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Origin {
    /// The pane the caller runs in, from herdr's own environment.
    pub pane: Option<String>,
    /// The Claude Code conversation, which is what `--resume` takes.
    pub session: Option<String>,
}

impl Origin {
    pub fn from_env() -> Origin {
        let text = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
        Origin {
            pane: text("HERDR_PANE_ID"),
            session: text("CLAUDE_CODE_SESSION_ID"),
        }
    }
}

/// Where a conversation arrives: the workspace herdr made for it, its pane,
/// and the directory the conversation works in from then on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landing {
    pub pane: String,
    pub workspace: String,
    pub dir: PathBuf,
}

/// Everything the detached half needs. Absent when the caller is not a Claude
/// Code conversation in a herdr pane, which is the plain-shell case.
#[derive(Debug, PartialEq, Eq)]
pub struct Handoff {
    pub old_pane: String,
    pub old_pid: u32,
    pub new_pane: String,
    pub new_workspace: String,
    pub dir: PathBuf,
    pub session: String,
    pub name: String,
}

/// Decides whether a conversation can be moved, from facts already gathered.
///
/// `claude_pid` is the process herdr reports in the caller's pane, and it is
/// `None` for a shell prompt or for an agent muster cannot resume. Only a
/// Claude Code process is ever handed `--resume`; every other kind keeps its
/// pane.
pub fn plan(
    origin: &Origin,
    claude_pid: Option<u32>,
    landing: Option<&Landing>,
    name: &str,
) -> Option<Handoff> {
    let landing = landing?;
    Some(Handoff {
        old_pane: origin.pane.clone()?,
        old_pid: claude_pid?,
        new_pane: landing.pane.clone(),
        new_workspace: landing.workspace.clone(),
        dir: landing.dir.clone(),
        session: origin.session.clone()?,
        name: name.to_string(),
    })
}

/// The turn the resumed conversation starts on. Without it the conversation
/// arrives waiting for input, and the human has to tell it to go on.
pub fn continue_prompt(dir: &Path) -> String {
    format!(
        "This conversation now runs in {}, the workspace muster made for it. \
         Continue the task you were on from here.",
        dir.display()
    )
}

/// Starts the detached half and returns at once. The caller is about to be
/// closed, so nothing here may outlive it in the caller's own process.
pub fn spawn(plan: &Handoff, after_ms: u64, log: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find muster itself: {e}"))?;
    let mut command = Command::new(exe);
    command
        .arg("handoff")
        .arg("--after-ms")
        .arg(after_ms.to_string())
        .arg("--old-pane")
        .arg(&plan.old_pane)
        .arg("--old-pid")
        .arg(plan.old_pid.to_string())
        .arg("--new-pane")
        .arg(&plan.new_pane)
        .arg("--new-workspace")
        .arg(&plan.new_workspace)
        .arg("--dir")
        .arg(&plan.dir)
        .arg("--session")
        .arg(&plan.session)
        .arg("--name")
        .arg(&plan.name)
        .arg("--log")
        .arg(log)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // A new session, so the pane's hangup on close reaches the old agent and
    // not the process that is supposed to replace it.
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    command
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("cannot start the handoff: {e}"))
}

/// Whether the operating system still knows the process.
///
/// Read rather than signalled: the old agent is an ancestor of this process,
/// never a child, so there is nothing to wait on.
fn alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        // A process that has exited but not been reaped still has its entry,
        // and it writes nothing ever again, so the state decides rather than
        // the presence of the directory. The comm field is parenthesised and
        // may hold spaces, so the state is read after the last bracket.
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        match stat.rsplit_once(')') {
            Some((_, rest)) => !rest.trim_start().starts_with('Z'),
            None => false,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Command::new("ps")
            .args(["-p", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// How long a move waits for the pane it aims at to come to a shell prompt.
/// `MUSTER_PROMPT_TIMEOUT_MS` overrides it.
pub fn prompt_timeout() -> Duration {
    let ms = std::env::var("MUSTER_PROMPT_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15_000);
    Duration::from_millis(ms)
}

/// The command that finishes a move muster could not finish itself.
pub fn by_hand(plan: &Handoff) -> String {
    format!(
        "herdr agent start {} --kind claude --pane {} -- --resume {}",
        plan.name, plan.new_pane, plan.session
    )
}

/// Blocks until a pane is at its shell prompt, or reports that it never got
/// there. herdr refuses to start an agent in a busy pane and spends no time
/// waiting for one, so the waiting belongs here.
pub fn await_prompt(pane: &str, limit: Duration) -> bool {
    let start = Instant::now();
    loop {
        if herdr::pane_at_prompt(pane) {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Blocks until the process is gone, or reports that it never went.
fn await_exit(pid: u32, limit: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !alive(pid)
}

fn note(log: &Path, line: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// Blocks until the conversation ends a turn after `after_ms` with no
/// background work in flight.
///
/// A turn end without a task list is a refusal: Claude Code could not reach
/// its task registry, so work may be running that nothing reports.
fn await_idle(session: &str, after_ms: u64, limit: Duration) -> Result<(), String> {
    let start = Instant::now();
    let mut running = None;
    loop {
        if let Some(stop) = ledger::read(session).filter(|stop| stop.at_ms >= after_ms) {
            match stop.background_tasks {
                None => {
                    return Err("the turn ended without a background task list, so the \
                         work that closing the pane would end cannot be seen"
                        .to_string());
                }
                Some(tasks) if tasks.is_empty() => return Ok(()),
                Some(tasks) => {
                    let names: Vec<String> = tasks.iter().map(ledger::describe).collect();
                    running = Some(names.join(", "));
                }
            }
        }
        if start.elapsed() >= limit {
            return Err(match running {
                Some(names) => format!("background work still runs: {names}"),
                None => "the turn that ran adopt never reported its end; \
                         `muster hook stop` has to run as a Stop hook"
                    .to_string(),
            });
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// `muster handoff`, the detached half.
///
/// Waits for the conversation to end its turn with no background work left,
/// closes the pane it came from, waits for that process to leave, and resumes
/// the conversation in the new one. A refusal here leaves the session on disk
/// and names the command that finishes the move by hand.
pub fn run(plan: &Handoff, after_ms: u64, log: &Path) -> Result<(), String> {
    note(log, &format!("waiting for {} to go idle", plan.session));
    if let Err(e) = await_idle(&plan.session, after_ms, idle_timeout()) {
        // Nothing is closed yet, so the conversation keeps its pane.
        let message = format!(
            "{e}; the conversation stays in {}. To move it anyway, close that \
             pane and run: {}",
            plan.old_pane,
            by_hand(plan)
        );
        note(log, &message);
        return Err(message);
    }

    note(log, &format!("closing {}", plan.old_pane));
    herdr::pane_close(&plan.old_pane);

    if !await_exit(plan.old_pid, wait_timeout()) {
        let message = format!(
            "pid {} is still running; refusing to resume {} beside it. \
             Finish by hand once it is gone: {}",
            plan.old_pid,
            plan.session,
            by_hand(plan)
        );
        note(log, &message);
        return Err(message);
    }
    note(log, &format!("pid {} is gone", plan.old_pid));

    // The human was looking at the pane that just closed, so the view follows
    // the conversation before anything happens in the new pane. herdr reports
    // a started agent only once it waits for input, and a conversation that
    // goes straight to work holds that call for its whole timeout; a focus
    // after it would arrive half a minute late.
    herdr::workspace_focus(&plan.new_workspace);

    // Closing the old pane took a moment, and the new one may have picked up
    // work in it, so its state is read again rather than spending the only
    // attempt on a stale answer.
    let started = if await_prompt(&plan.new_pane, prompt_timeout()) {
        herdr::agent_start(
            &plan.name,
            &plan.new_pane,
            &plan.session,
            &continue_prompt(&plan.dir),
        )
    } else {
        Err(format!("{} never came to a shell prompt", plan.new_pane))
    };

    // herdr reports success only once the agent waits for input. A resumed
    // conversation that goes straight to work is running and times that wait
    // out.
    // The pane decides, so nothing is typed into a conversation that runs.
    let started = match started {
        Err(e) if herdr::claude_pid(&plan.new_pane).is_some() => {
            note(
                log,
                &format!("{e}; claude runs in {} anyway", plan.new_pane),
            );
            Ok(())
        }
        other => other,
    };

    match started {
        Ok(()) => {
            note(
                log,
                &format!("resumed {} in {}", plan.session, plan.new_pane),
            );
            Ok(())
        }
        Err(e) => {
            let message = format!("{e}; resume by hand: {}", by_hand(plan));
            note(log, &message);
            // The pane the conversation came from is gone by now, so the log
            // is out of reach. The command goes where the human is looking,
            // unsent, so it takes one keystroke.
            herdr::send_text(&plan.new_pane, &by_hand(plan));
            Err(message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin() -> Origin {
        Origin {
            pane: Some("w1:p1".into()),
            session: Some("abc-123".into()),
        }
    }

    fn landing() -> Landing {
        Landing {
            pane: "w2:p1".into(),
            workspace: "w2".into(),
            dir: PathBuf::from("/home/toph/sessions/feat-x/erker-feat-x"),
        }
    }

    #[test]
    fn a_claude_conversation_in_a_pane_moves() {
        assert_eq!(
            plan(&origin(), Some(42), Some(&landing()), "feat-x"),
            Some(Handoff {
                old_pane: "w1:p1".into(),
                old_pid: 42,
                new_pane: "w2:p1".into(),
                new_workspace: "w2".into(),
                dir: PathBuf::from("/home/toph/sessions/feat-x/erker-feat-x"),
                session: "abc-123".into(),
                name: "feat-x".into(),
            })
        );
    }

    #[test]
    fn a_shell_with_no_conversation_stays_put() {
        let bare = Origin {
            pane: Some("w1:p1".into()),
            session: None,
        };
        assert_eq!(plan(&bare, Some(42), Some(&landing()), "feat-x"), None);
    }

    #[test]
    fn an_agent_that_is_not_claude_stays_put() {
        assert_eq!(plan(&origin(), None, Some(&landing()), "feat-x"), None);
    }

    #[test]
    fn a_caller_outside_herdr_stays_put() {
        let outside = Origin {
            pane: None,
            session: Some("abc-123".into()),
        };
        assert_eq!(plan(&outside, Some(42), Some(&landing()), "feat-x"), None);
    }

    #[test]
    fn the_resumed_conversation_is_told_where_it_is() {
        let prompt = continue_prompt(Path::new("/home/toph/sessions/feat-x/erker-feat-x"));
        assert!(
            prompt.contains("/home/toph/sessions/feat-x/erker-feat-x"),
            "{prompt}"
        );
        assert!(prompt.contains("Continue"), "{prompt}");
    }

    #[test]
    fn a_workspace_herdr_never_registered_has_nowhere_to_move_to() {
        assert_eq!(plan(&origin(), Some(42), None, "feat-x"), None);
    }

    #[test]
    fn this_very_process_counts_as_alive() {
        assert!(alive(std::process::id()));
    }

    #[test]
    fn a_process_that_never_existed_counts_as_gone() {
        // Above every pid the kernel hands out, so nothing can be there.
        assert!(!alive(u32::MAX));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_unreaped_child_counts_as_gone() {
        let mut child = Command::new("true").spawn().unwrap();
        let pid = child.id();
        // Give it a moment to exit while nothing has reaped it yet.
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !alive(pid),
            "a zombie writes nothing and must not block a resume"
        );
        let _ = child.wait();
    }

    #[test]
    fn waiting_gives_up_on_a_process_that_stays() {
        let start = Instant::now();
        assert!(!await_exit(std::process::id(), Duration::from_millis(300)));
        assert!(start.elapsed() >= Duration::from_millis(300));
    }
}
