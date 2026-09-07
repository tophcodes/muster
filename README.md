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

A Jujutsu workspace cut from a colocated repository carries no `.git`, so every
git command inside it fails. Each workspace therefore holds
`.muster/WORKSPACE.md` naming the Jujutsu equivalents. That directory ignores
itself, so it never shows up as uncommitted work.

## The write gate

`muster hook pretooluse` is a Claude Code PreToolUse hook. It reads the tool
call on stdin and denies a write aimed at one of the human's own checkouts:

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

A path under `MUSTER_REPO_ROOTS` and outside the sessions root is denied.
Everything else produces no output, so the user's own permission settings
decide as they normally would. `allow` is never emitted, because it would
override those settings for that call.

Symlinks and `..` are resolved against the filesystem before the comparison,
so neither a shortcut into a checkout nor a climb out of a session evades the
gate.

The denial carries the whole remedy: the `muster adopt` command to run, that
the agent picks the bookmark from its own task, and the exact path to retry the
write at. An agent acts on it without a human answering anything.

### Bash

A shell command names no file, so `sed -i` and `> file` pass the gate. Reading
shell to find writes means deciding what `make`, `cargo build` or a script
touches, which no regular expression settles; a false deny on `rg` or `cargo
test` costs more than the writes it would catch, because a gate that blocks
ordinary work is a gate an agent learns to route around.

The gate therefore reads only the file a tool names. Coverage comes from the
denial text instead: it says the whole checkout root is off limits, and an
agent that has read it once works in the session directory from then on,
whichever tool it reaches for.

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
workspace.
