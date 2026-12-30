# Memory Lane

A multi-purpose memory for coding agents, in Rust: a local database of memories, tools for
agents to read and write it, a task board they share with you, a daemon in the system tray that
works in the background, and a desktop app to sort through memories, plan tasks and organise
projects.

- **Memories** are short statements of a kind: decision, rule, fact, preference, change, recipe,
  question, or what something is. Each can say why, and what it is about: files, documents,
  commits, web addresses or concepts. A memory that is no longer true is replaced, not lost.
- **Projects** are folders. Memories in `Global` hold in all of them.
- **Tasks** are cards on a board: one for each project with lanes of your own, and one that shows
  what is open in all of them. A task has a description, a checklist, labels, a priority, a day it
  is due, images and comments, and says what it is about. Tasks and memories link both ways.
- **Chats** with Claude Code or opencode sit in a panel beside every page. "Work on this" in a
  task opens one that has the task. See [Chats](#chats).
- **Documents** (a project's Markdown) are indexed, so that a search finds them too.
- **Search** finds memories, tasks and passages by words, and by meaning once that is turned on.
- **Learning** (off until turned on, per project) has Claude Code or opencode read documents
  and tasks that are done, and what agents did in chats, and write down what matters, within a
  daily spend limit.
- **File origins** record which session and request a file came from. Chats report it by
  themselves. The plugins that do so for agents in a terminal are not built yet; until then
  `mlane turn` takes it by hand.

Everything is in one SQLite file, `memory.db`, with images in `task-images` and `chats` beside
it, in `%APPDATA%\memory-lane` (Windows),
`~/Library/Application Support/memory-lane` (macOS) or `~/.local/share/memory-lane` (Linux).
`MEMORY_LANE_DB` names another one.

## The programs

- `memory-laned`, the daemon, indexes documents, learns, and holds the model for search by
  meaning. It also runs the agents of the chats. Its icon in the system tray shows what it is
  doing and marks a chat that needs you; its menu opens the app, the tasks or the chats, pauses the background work and has the daemon start at login (off until you turn it on).
- `memory-lane`, the desktop app, starts the daemon when none runs. The daemon goes on when the
  window is closed.
- `mlane` is for agents and scripts. `mlane daemon start|stop|pause|resume|status` is the daemon's
  menu on the command line.

Each opens the database itself, so the app and the agents' tools work while the daemon is stopped.
When it runs, all of them use its model, which is then in memory once. They talk to it over a named
pipe (Windows) or a Unix socket beside the database, open to your user alone.

On Linux the icon needs a panel that shows StatusNotifierItem icons (KDE does; GNOME needs an
extension). Without one the daemon works the same.

## Build and run

The toolchain (Rust 1.99.0) is pinned in `rust-toolchain.toml`; `rustup` installs it on the
first build. [mise](https://mise.jdx.dev) runs the tasks:

```text
mise install       # cargo-deny, for the checks
mise run run       # open the app, with a fresh daemon
mise run stop      # stop the daemon, whose file Windows cannot replace while it runs
mise run release   # memory-lane, memory-laned and mlane, in target/release
mise run ci        # fmt check, clippy, tests and cargo deny
```

`mise tasks` lists them all. Extra arguments pass through to cargo.

On Linux, install the window-system libraries first:

```text
sudo apt-get install libxkbcommon-dev libwayland-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
```

On Windows, a machine without the build tools needs the
[Visual C++ Redistributable](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist).

Keep the three programs in one folder: they start each other.

## For agents

`mlane` works on the project of the folder it is started in, and answers in JSON:

```text
mlane recall "how do we page lists"
mlane remember rule "List endpoints return at most 100 rows." --about file:src/paging.rs
mlane task add "Page the customers" --lane "To do" --priority high --due 2027-01-15
mlane task comment 12 "It needs an index first."
mlane --help
```

`mlane mcp` is an MCP server with the tools `recall`, `remember` and `supersede`, and `task_list`,
`task_read`, `task_create`, `task_update` and `task_comment` for the board. Agents can do all with
a task but delete it, and what they change is marked with their name. For Claude Code:

```text
claude mcp add --scope user memory-lane -- /path/to/mlane mcp
```

For opencode, in `opencode.json`:

```json
{
  "mcp": {
    "servers": {
      "memory-lane": { "type": "local", "command": ["/path/to/mlane", "mcp"], "codemode": false }
    }
  }
}
```

The command line and the server work without the daemon. New documents are indexed and learned from
while it runs; `mlane index` indexes on demand.

## Chats

An agent works in the project's folder, on what is checked out, with the project's memories and
tasks at hand. You need Claude Code or opencode 2 on the `PATH`, signed in.

- The daemon runs the agents, so they go on when the window is closed. You are notified when one
  needs you or is finished while no window is at the front (a switch in Settings).
- What an agent may do without asking is chosen for each chat: ask first, accept edits, auto, or
  plan only. Memory Lane's own tools never ask; none of them deletes.
- A message sent while the agent works is queued. After a turn that was stopped or failed the queue
  waits for you, also when the daemon was restarted.
- A chat on a task moves it to In progress with its first message. The agent is told to tick the
  steps, to comment on what it did, and to move the task to Review. When a run changed files or
  ran commands and the agent wrote no comment, its last words become one.
- Enter sends, Shift+Enter makes a new line, Esc in the message box stops the turn. Ctrl+Tab and
  Ctrl+1 to 9 change chats.

## What leaves the machine

Nothing, until it is turned on. Search by meaning downloads a model once (about 130 MB) and runs
it locally. Learning sends the text it reads to the model of the agent you choose. A chat sends
what you write, and what its agent reads, to that agent's model.

## Layout

- `crates/memory-core`: the database, search, and the agents' tools, with no UI.
- `crates/memory-service`: the embedding model, the extractor, the background service and the
  chats with their agents.
- `crates/memory-daemon`: `memory-laned`, which runs the service and the chats behind the tray icon.
- `crates/memory-client`: how the other programs talk to the daemon.
- `crates/memory-cli`: `mlane`, the command line and the MCP server.
- `crates/memory-lane`: the desktop app (egui/eframe on wgpu).

The bundled fonts are under the SIL Open Font License (`crates/memory-lane/assets/fonts`).
