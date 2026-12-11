# muster

A session coordinator for parallel coding agents.

Work happens across dozens of repositories, sometimes with several agents in
one project at once. Every one of those agents otherwise starts in the same
checkout the human is using, commits to whichever bookmark that checkout
happens to be on, and leaves no record of where it worked.

muster owns directories and bookmarks for agent sessions. herdr owns panes,
agent processes and agent state; the two meet at a label.

## The model

A session is a directory holding one workspace per repository it touches.

```
~/sessions/<bookmark>/
  <repo>-<bookmark>/
```

The session name is the bookmark name, and every workspace carries that
bookmark in its own repository. Nobody selects one, so nobody selects the wrong
one.

### Places

A tree of repositories can keep its sessions in a directory of its own.
`MUSTER_SESSION_PLACES` lists them colon separated as
`<repositories>=<sessions>` pairs:

```
MUSTER_SESSION_PLACES=$HOME/code/hausgold=$HOME/code/hausgold/sessions
```

A new session goes to the place holding its repositories, the most specific
one when places nest, and to `~/sessions` otherwise. A session holds the
repositories of one place only: `adopt` and `add` refuse a repository whose
sessions belong elsewhere and name the command that starts a separate
session for it. Every verb looks a session up in all of these
directories, and the write gate lets sessions write in each of them. The
variable has to reach Claude Code, its hooks and the shell alike, or a session
made in one is invisible to the other.

## Verbs

```
muster adopt <bookmark> [<repo>...]   isolate a session
muster add <repo>...                  add a repository to the current session
muster ls [--json]                    sessions, workspaces, and their state
muster land <bookmark> [--purge]      finished; the bookmark and commits stay
muster drop <bookmark> --yes          discard the workspaces and their work
```

`adopt` without a repository argument adopts the repository the caller stands
in. `add` finds its session from the working directory.

`adopt` also moves the conversation that ran it into the new workspace; see
below. `--no-handoff` keeps it where it is.

`land` refuses while any workspace holds uncommitted work. It never touches the
checkout a workspace was cut from, never merges and never pushes. Merging and
publishing stay manual by decision.

`drop` discards the work and deletes the bookmark. It prompts on a terminal and
requires `--yes` anywhere else.

## Backends

Jujutsu repositories get `jj workspace add`. A plain git repository is
colocated with `jj git init --colocate` on first adoption and follows the
Jujutsu path from then on; `--no-colocate` keeps it on `git worktree add` with
a branch of the same name.

A Jujutsu workspace cut from a colocated repository is a git worktree as well
when jj is 0.46 or later, so git and the tools that need it run inside it.
muster asks for that with `git.colocate=true`, whatever the user's own
setting. Older jj cannot colocate a workspace, and every git command inside one
fails. Each workspace holds `.muster/WORKSPACE.md`, which says which of the two
applies and names the Jujutsu equivalents, because a `git commit` does not
move the session's bookmark. That directory ignores itself, so it never shows
up as uncommitted work.

## Moving the conversation

A process cannot change pane, because it holds a pseudo-terminal that nothing
else can take over. What moves is the conversation: the agent is resumed by id
in the pane of the new workspace, and the pane it came from is closed. The old
workspace empties and disappears with its last pane, so a workspace several
agents share shrinks visibly as each of them isolates.

The move happens when all of these hold, and otherwise `adopt` prints the path
and stops:

- `HERDR_PANE_ID` names a pane, so there is a workspace to leave.
- `CLAUDE_CODE_SESSION_ID` names a conversation, so there is something to
  resume.
- herdr reports a `claude` process in that pane. Only Claude Code is ever
  handed `--resume`; a codex, a plain shell or anything else keeps its pane.
- herdr registered the new workspace, so there is a pane to arrive in.

The agent running `adopt` is the process that gets closed, so it cannot
perform the move itself. It starts a detached copy of muster in a session of
its own and gets its tool result back at once. The detached copy waits for the
turn that ran `adopt` to end with no background work left, closes the old
pane, waits for that process to leave, and only then resumes the
conversation. Two processes writing one transcript is the failure this rules
out, so the wait is on the operating system rather than on an assumption, and
the handoff refuses to resume rather than start a second writer. What it did
lands in `handoff.log` in the session directory, because the pane it would
otherwise print to is gone.

A session spanning several repositories moves into the workspace of the first
one.

### Waiting for the turn to end

Background agents and background shells run inside the Claude Code process,
so closing its pane ends them. Claude Code hands every Stop hook the work
still in flight as `background_tasks`, and `muster hook stop` records the
latest list per conversation under `$XDG_STATE_HOME/muster/stops/`:

```json
{
  "hooks": {
    "Stop": [
      {"hooks": [{"type": "command", "command": "muster hook stop"}]}
    ]
  }
}
```

The handoff closes the old pane only after a turn end recorded after `adopt`
ran reports an empty list. A list with tasks keeps it waiting for the next
turn end. A turn end without the field means Claude Code could not reach its
task registry, and the handoff refuses. After an hour without an idle turn
end, `MUSTER_IDLE_TIMEOUT_MS` to change it, the handoff gives up and names the
command that finishes the move by hand. The conversation keeps its pane in
every one of these cases. Without the Stop hook installed, no move ever
happens.

The resume carries a prompt naming the new working directory and telling the
conversation to continue its task, so it goes back to work on arrival instead
of waiting for the human to say so. Once it has arrived, the handoff focuses
the new workspace: the human was looking at the pane that just closed, and the
view follows the conversation.

herdr reports a started agent only once it waits for input. A resumed
conversation that goes straight to work times that wait out while it runs, so
after a failed start the handoff asks herdr what runs in the new pane, and a
`claude` there counts as resumed.

`--no-handoff` keeps the conversation where it is.

The transcript stays in the project directory of the checkout the
conversation started in. Only the working directory changes.

## The write gate

`muster hook pretooluse` is a Claude Code PreToolUse hook. It reads the tool
call on stdin and, when the write aims at one of the human's own checkouts,
attaches a note the agent reads next to the tool result. The write goes ahead:

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Write|Edit|MultiEdit|NotebookEdit",
        "hooks": [{"type": "command", "command": "muster hook pretooluse"}]
      }
    ]
  }
}
```

A path under `MUSTER_REPO_ROOTS` and outside the sessions root gets the note.
Everything else produces no output, so the user's own permission settings
decide as they normally would. No permission decision is ever emitted: `allow`
would override those settings for that call, and `deny` turns a tool the human
wants used into one the agent routes around.

The note says that writing there is fine for a conversation working in the
checkout alone, and carries the whole remedy for the case where another one
works there too: the `muster adopt` command to run, that the agent picks the
bookmark from its own task, and the path the file has once the session exists.
An agent acts on it without a human answering anything.

One note per conversation. The first write records the conversation id under
`$XDG_STATE_HOME/muster/hinted/`, and every later write of that conversation
passes in silence.

Symlinks and `..` are resolved against the filesystem before the comparison,
so neither a shortcut into a checkout nor a climb out of a session goes
unnoticed.

### Bash

A shell command names no file, so `sed -i` and `> file` pass the gate without
a note. Reading shell to find writes means deciding what `make`, `cargo build`
or a script touches, which no regular expression settles.

The gate therefore reads only the file a tool names. Coverage comes from the
note instead: it names the whole checkout root, and an agent that has read it
once knows where it works, whichever tool it reaches for.

## Environment

| variable | default |
| --- | --- |
| `MUSTER_SESSIONS_DIR` | `~/sessions` |
| `MUSTER_REPO_ROOTS` | `~/code:~/infra`, searched in order for a bare repository name |
| `MUSTER_HERDR` | `herdr` |

## herdr

Each workspace is registered with `herdr workspace create --cwd <path> --label
<bookmark>`. The label is the join key: herdr shows agent state under the
bookmark name and `muster ls` shows what that bookmark contains. Registration
is best effort, and muster works when herdr is absent or its socket is down.

`drop` closes the workspace it registered, because the work is discarded with
it. `land --purge` closes it too, matching the directory it removes. `land`
without `--purge` leaves it open: the transcript in that pane is often the
reason to come back to a landed session.

`herdr worktree` is never used. It is git specific and fails against a Jujutsu
workspace that is not a git worktree as well.
