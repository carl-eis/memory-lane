# Memory Lane

A multi-purpose memory for coding agents, in Rust: a local database of memories, tools for
agents to read and write it, a task board they share with you, and a desktop app to sort through
memories, plan tasks and organise projects.

- **Memories** are short statements of a kind: decision, rule, fact, preference, change, recipe,
  question, or what something is. Each can say why, and what it is about: files, documents,
  commits, web addresses or concepts. A memory that is no longer true is replaced, not lost.
- **Projects** are folders. Memories in `Global` hold in all of them.
- **Tasks** are cards on a board: one for each project with lanes of your own, and one that shows
  what is open in all of them. A task has a description, a checklist, labels, a priority, a day it
  is due, images and comments, and says what it is about. Tasks and memories link both ways.
- **Documents** (a project's Markdown) are indexed, so that a search finds them too.
- **Search** finds memories, tasks and passages by words, and by meaning once that is turned on.
- **Learning** (off until turned on, per project) has Claude Code or opencode read documents
  and tasks that are done, and write down what matters, within a daily spend limit.
- **File origins** record which session and request a file came from. The plugins that report
  this are not built yet; until then `mlane turn` takes it by hand.

Everything is in one SQLite file, `memory.db`, with the images of tasks in `task-images` beside
it, in `%APPDATA%\memory-lane` (Windows),
`~/Library/Application Support/memory-lane` (macOS) or `~/.local/share/memory-lane` (Linux).
`MEMORY_LANE_DB` names another one.

## Build and run

The toolchain (Rust 1.99.0) is pinned in `rust-toolchain.toml`; `rustup` installs it on the
first build. [mise](https://mise.jdx.dev) runs the tasks:

```text
mise install       # cargo-deny, for the checks
mise run run       # open the app
mise run release   # target/release/memory-lane and mlane
mise run ci        # fmt check, clippy, tests and cargo deny
```

`mise tasks` lists them all. Extra arguments pass through to cargo.

On Linux, install the window-system libraries first:

```text
sudo apt-get install libxkbcommon-dev libwayland-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
```

On Windows, a machine without the build tools needs the
[Visual C++ Redistributable](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist).

Keep `mlane` beside `memory-lane`: the app starts it to give the extractor its tools.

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

The command line and the server work while the app is closed. Indexing new documents, meaning
and learning happen while it is open; `mlane index` indexes on demand.

## What leaves the machine

Nothing, until it is turned on. Search by meaning downloads a model once (about 130 MB) and runs
it locally. Learning sends the text it reads to the model of the agent you choose.

## Layout

- `crates/memory-core`: the database, search, and the agents' tools, with no UI.
- `crates/memory-service`: the embedding model, the extractor and the background service.
- `crates/memory-cli`: `mlane`, the command line and the MCP server.
- `crates/memory-lane`: the desktop app (egui/eframe on wgpu).

The bundled fonts are under the SIL Open Font License (`crates/memory-lane/assets/fonts`).
