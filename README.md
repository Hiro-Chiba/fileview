# FileView (fv)

[![Latest release](https://img.shields.io/github/v/release/Hiro-Chiba/fileview?label=release)](https://github.com/Hiro-Chiba/fileview/releases/latest)
[![Crates.io](https://img.shields.io/crates/v/fileview)](https://crates.io/crates/fileview)
[![Downloads](https://img.shields.io/crates/d/fileview)](https://crates.io/crates/fileview)
[![CI](https://github.com/Hiro-Chiba/fileview/actions/workflows/ci.yml/badge.svg)](https://github.com/Hiro-Chiba/fileview/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![MSRV](https://img.shields.io/crates/msrv/fileview)](Cargo.toml)

**Watch your AI agent work, right next to it in the terminal.**

![FileView follows an AI agent: the edited file is marked in the tree and its diff is shown next to it](assets/demo-live.gif)

FileView is a small, fast file browser for the terminal. Next to an agent such as
Claude Code, it shows the file being edited and its diff without a key press.

- **Light and fast:** it opens a small folder in 7 ms with 8 MB of memory on Linux, less than every other file manager with a built-in preview that we [measured](docs/BENCHMARKS.md#results).
- **Easy to follow:** it stays on a file for a few seconds, and `Alt+A` turns it off.
- **Free for the agent:** following Claude Code uses none of its tokens.

## Install

[Download a binary](https://github.com/Hiro-Chiba/fileview/releases/latest) for macOS, Linux, or Windows, or use Cargo:

```sh
cargo install fileview --locked
```

## Get started

Run `fv` in a project folder, or `fv ./my-project`. No configuration is needed.

| Key | Action |
| --- | --- |
| `j` / `k` or up/down arrows | Move through files |
| `h` / `l` | Collapse or expand a directory |
| `P` | Toggle the preview panel |
| `Ctrl+P` | Find a file or search its contents |
| `?` | Show help |
| `q` | Quit |

## Next to an AI agent

```sh
fv init claude-hooks   # once
fv --follow-ai         # in a second pane
```

Restart Claude Code after the first command. Files it edited are marked with `●`.
FileView is also an MCP server that any agent can use, see
[the agent guide](docs/CLAUDE_CODE.md).

## Search and preview

Press `Ctrl+P` and type a filename, a filter such as `ext:rs git:changed`, or
`text:TODO` to search inside files. Previews cover code, Markdown, images, SVG,
video, PDF, and archives.

![FileView terminal file browser demo](assets/demo.gif)

<details>
<summary>More clips: previews, Markdown, search, Git, file operations, and navigation</summary>

![Previewing images, an SVG icon, a video, CSV, archives, a binary file, and a PDF](assets/demo-preview.gif)
![README and architecture notes rendered in the preview](assets/demo-markdown.gif)
![Fuzzy finding files, filtering by extension and Git status, and searching the tree](assets/demo-search.gif)
![Changed files with diffs in the preview, staged and unstaged](assets/demo-git.gif)
![Creating and renaming files, renaming two archives at once, and copying a file](assets/demo-files.gif)
![Expanding the tree, sorting, jumping to a bookmark, and opening a second tab](assets/demo-navigation.gif)

</details>

## More

- [Installation and optional tools](docs/INSTALLATION.md)
- [Keys, search, and preview](docs/KEYBINDINGS.md)
- [Configuration](docs/CONFIGURATION.md) and [Lua plugins](docs/PLUGINS.md)
- [Changelog](CHANGELOG.md), [security](docs/SECURITY.md), and [stability](docs/STABILITY.md)
- [Contributing](CONTRIBUTING.md)

FileView is developed with the help of AI coding agents. [MIT licensed](LICENSE).
