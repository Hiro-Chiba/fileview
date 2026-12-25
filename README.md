# FileView (fv)

[![Latest release](https://img.shields.io/github/v/release/Hiro-Chiba/fileview?label=release)](https://github.com/Hiro-Chiba/fileview/releases/latest)
[![Crates.io](https://img.shields.io/crates/v/fileview)](https://crates.io/crates/fileview)
[![Downloads](https://img.shields.io/crates/d/fileview)](https://crates.io/crates/fileview)
[![CI](https://github.com/Hiro-Chiba/fileview/actions/workflows/ci.yml/badge.svg)](https://github.com/Hiro-Chiba/fileview/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![MSRV](https://img.shields.io/crates/msrv/fileview)](Cargo.toml)

**Watch your AI agent work, right next to it in the terminal.**

![FileView follows an AI agent: the edited file is marked in the tree and its diff is shown next to it](assets/demo-live.gif)

FileView is a small, fast file browser for the terminal. Next to a coding agent
such as Claude Code, it moves to the file being edited and shows the diff, and
you never have to touch a key. Without an agent, it is a file browser with
previews, search, and Git status that needs no configuration.

- **Easy to follow:** the view stays on a file for a few seconds instead of
  jumping at every step, and leaves the screen to you when you press a key.
  `Alt+A` turns it on or off.
- **Light:** it opens a folder with 10,000 files in about 20 ms and uses about
  15 MB of memory on Linux ([how this is measured](docs/BENCHMARKS.md#performance-check-on-pull-requests)).
- **Free for the agent:** following Claude Code uses none of its tokens.

[Download](https://github.com/Hiro-Chiba/fileview/releases/latest) · [Installation guide](docs/INSTALLATION.md) · [Changelog](CHANGELOG.md)

## Install

[Download a binary for macOS, Linux, or Windows](https://github.com/Hiro-Chiba/fileview/releases/latest).
You don't need Rust. The [installation guide](docs/INSTALLATION.md) covers which
archive to choose, how to run it, and how to add `fv` to your `PATH`.

If you have Rust 1.91 or newer:

```sh
cargo install fileview --locked
```

## Get started

Run `fv` in a project folder, or pass a path:

```sh
fv ./my-project
```

| Key | Action |
| --- | --- |
| `j` / `k` or up/down arrows | Move through files |
| `h` / `l` | Collapse or expand a directory |
| `P` | Toggle the preview panel |
| `Ctrl+P` | Find a file or search its contents |
| `?` | Show help |
| `q` | Quit |

## Next to an AI agent

Let Claude Code report which files it reads and edits, once:

```sh
fv init claude-hooks
```

Restart Claude Code, then open the project in a second terminal or pane:

```sh
fv --follow-ai
```

Files the agent edited are marked with `●`, and the line below the tree says what
it did last. `Alt+A` (`Option+A` on macOS) turns following on or off, and FileView
remembers the choice. `fv init claude-hooks --remove` takes the setup out again.

FileView can also be the agent's tool. `fv --mcp-server` lets any agent that
supports MCP search the project, read files and Git status, and run builds and
tests. See [Claude Code, MCP, and scripting](docs/CLAUDE_CODE.md).

## Search and preview

Press `Ctrl+P` and type a filename. Use `ext:rs git:changed` to find Rust files
with Git changes, or `text:TODO` to search inside files. Select a content result
and press Enter to open the matching line and column.

Content search needs [ripgrep](https://github.com/BurntSushi/ripgrep) (`rg`) on your
`PATH`. It matches literal text, is case-sensitive, and cannot be combined with
filename filters. Filename search works without `rg`. Search respects project
ignore rules, including `.gitignore` and `.ignore`.

The same queries work from the terminal, with JSON output for scripts:

```sh
fv search main
fv search 'ext:rs git:changed' . --json
fv search 'text:TODO' . --json
```

Text previews load pages as you scroll. With the preview focused, use `g` for
the beginning and `G` for the end. See the [3.0 release notes](CHANGELOG.md#300---2026-10-05)
for the changes and upgrade notes.

Markdown files are shown rendered, with headings, lists, emphasis, and code
blocks formatted, when the preview pane is at least 80 columns wide. Narrower
panes show the raw source.

## A closer look

![FileView terminal file browser demo](assets/demo.gif)

These clips were recorded with the tapes in [`demo/`](demo/README.md).

<details>
<summary>Previews for code, images, SVG, video, PDF, archives, and data files</summary>

<img src="assets/demo-preview.gif" alt="Previewing images, an SVG icon, a video, CSV, archives, a binary file, and a PDF">
</details>

<details>
<summary>Rendered Markdown in the side and fullscreen preview</summary>

<img src="assets/demo-markdown.gif" alt="README and architecture notes rendered in the preview">
</details>

<details>
<summary>Fuzzy finder, filters, tree search, and glob filters</summary>

<img src="assets/demo-search.gif" alt="Fuzzy finding files, filtering by extension and Git status, and searching the tree">
</details>

<details>
<summary>Git status, diffs, and staging</summary>

<img src="assets/demo-git.gif" alt="Changed files with diffs in the preview, staged and unstaged">
</details>

<details>
<summary>Create, rename, bulk rename, copy, and paste</summary>

<img src="assets/demo-files.gif" alt="Creating and renaming files, renaming two archives at once, and copying a file">
</details>

<details>
<summary>Expand all, hidden files, sorting, bookmarks, tabs, and help</summary>

<img src="assets/demo-navigation.gif" alt="Expanding the tree, sorting, jumping to a bookmark, and opening a second tab">
</details>

## More details

- [Installation, optional tools, and image support](docs/INSTALLATION.md)
- [All keybindings](docs/KEYBINDINGS.md) and [configuration](docs/CONFIGURATION.md)
- [Claude Code, MCP, and scripting](docs/CLAUDE_CODE.md)
- [Lua plugins](docs/PLUGINS.md)
- [Search and preview design](docs/WORKSPACE_ENGINE.md), including current limits
- [Performance measurements](docs/BENCHMARKS.md) and [changelog](CHANGELOG.md)
- [Security model](docs/SECURITY.md) and [stability policy](docs/STABILITY.md)
- [Contributing](CONTRIBUTING.md)

## How it is built

FileView is developed with the help of AI coding agents. Every code change goes
through the same automated tests on macOS, Linux, and Windows, and is
[measured against the version before it](docs/BENCHMARKS.md#performance-check-on-pull-requests)
for speed, memory, and the tokens an agent spends.

## License

[MIT](LICENSE)
