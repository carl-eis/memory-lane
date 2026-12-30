# Memory Lane

A multi-purpose memory for coding agents, in Rust: a local database of memories, tools for
agents to read and write it, and a desktop app to sort through memories and organise projects.

Today it is a shell: the desktop app opens, with empty lists. Planned, and not built yet:

- the local database (SQLite or something else is still to be decided)
- a CLI and an MCP server for agents
- plugins for Claude Code and opencode

## Build and run

The toolchain (Rust 1.99.0) is pinned in `rust-toolchain.toml`; `rustup` installs it on the
first build. [mise](https://mise.jdx.dev) runs the tasks:

```text
mise install       # cargo-deny, for the checks
mise run run       # open the app
mise run release   # target/release/memory-lane
mise run ci        # fmt check, clippy, tests and cargo deny
```

`mise tasks` lists them all. Extra arguments pass through to cargo.

On Linux, install the window-system libraries first:

```text
sudo apt-get install libxkbcommon-dev libwayland-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
```

## Layout

- `crates/memory-core`: what the app and the agents' tools share, with no UI.
- `crates/memory-lane`: the desktop app (egui/eframe on wgpu).

The bundled fonts are under the SIL Open Font License (`crates/memory-lane/assets/fonts`).
