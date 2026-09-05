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

## Environment

| variable | default |
| --- | --- |
| `MUSTER_SESSIONS_DIR` | `~/sessions` |
| `MUSTER_REPO_ROOTS` | `~/code:~`, searched in order for a bare repository name |
| `MUSTER_HERDR` | `herdr` |

## herdr

Each workspace is registered with `herdr workspace create --cwd <path> --label
<bookmark>`. The label is the join key: herdr shows agent state under the
bookmark name and `muster ls` shows what that bookmark contains. Registration
is best effort, and muster works when herdr is absent or its socket is down.

`herdr worktree` is never used. It is git specific and fails against a Jujutsu
workspace.
