# Claude Code Integration Guide

FileView can be used with Claude Code as a file browser and MCP server.

## Quick Start

```bash
# Project context
fv --context

# Tree output
fv --tree --depth 2 ./src

# File selection
selected=$(fv --select-mode --multi)

# Run as MCP server
fv --mcp-server

# One-shot helpers for AI scripting
fv --tokens src/main.rs                  # token estimate
fv --snapshot-create base                # capture state
fv --snapshot-diff base                  # changes since snapshot
fv --watch src/lib.rs --watch-timeout-secs 5   # block until file changes
```

## CLI Options (AI-related)

| Option | Description |
|--------|-------------|
| `--context` | Output project context as AI-friendly markdown |
| `--context-pack P` | Context pack preset (`minimal`, `review`, `debug`, `refactor`, `incident`, `onboarding`) |
| `--context-format F` | Format: `ai-md`, `jsonl` |
| `--agent A` | Agent profile: `claude`, `codex`, `cursor` |
| `--token-budget N` | Token budget for context packs |
| `--include-git-diff` | Include git diff summary |
| `--include-tests` | Include inferred test files |
| `--context-depth N` | Fallback scan depth |
| `--select-related F` | Output related file paths |
| `--explain-selection` | Include score/reasons for `--select-related` |
| `--tokens F` | Print cl100k_base token estimate for file `F` to stdout |
| `--snapshot-create N` | Capture working-tree manifest to `.fileview/snapshots/N.json` |
| `--snapshot-diff N` | Print `+/-/M` lines for changes since snapshot `N` |
| `--watch F` | Block until file `F` is modified, then print and exit (use with `--watch-timeout-secs`) |
| `--watch-timeout-secs S` | Optional timeout for `--watch`; exit code 1 on timeout |
| `benchmark ai` | Run AI workflow benchmarks |
| `init claude` | Add fileview MCP entry to Claude config |
| `init claude-hooks` | Let Claude Code report its own reads and edits to fileview |

## Keybindings (AI-related)

| Key | Action |
|-----|--------|
| `Ctrl+Y` | Copy in Claude-friendly format |
| `Ctrl+G` | Select git changed files |
| `Ctrl+Shift+T` | Select test file pair |

## Auto-init Claude Config

```bash
# Add fileview MCP entry to ~/.claude.json
fv init claude

# Specify config path
fv init claude --path ~/.claude.json
```

The entry points the server at the current directory, or at the path you pass.
If an entry for another directory already exists, it is left unchanged unless you
add `--force`.

## MCP Server Setup (Manual)

Make sure `fv` is on your `PATH` so the client can start it.

```json
{
  "mcpServers": {
    "fileview": {
      "command": "fv",
      "args": ["--mcp-server", "/path/to/project"]
    }
  }
}
```

### Available MCP Tools

**File**: `list_directory`, `get_tree`, `read_file`, `read_files`, `write_file`, `delete_file`, `search_code`, `search_workspace`

The `search_workspace` tool reuses an index within the server process.
Pass the required `query` string (for example, `ext:rs git:changed`), with an
optional `show_hidden` boolean and `limit` from 1 to 1000. Unknown arguments are
rejected. The same filters are available through `fv search`. It searches within the
server root and returns relative paths plus index freshness. See
[workspace search](WORKSPACE_ENGINE.md) for consistency and ignore behavior.

For literal content search, pass `{"query":"text:TODO"}` to `search_workspace`.
This requires ripgrep (`rg`) on your `PATH` and returns `path`, one-based `line`,
`byte_offset` counted from the start of the file, and a bounded `text` snippet,
plus `limit_reached` and `changed_results` flags for the whole search. The same query works in Ctrl+P and
`fv search`. Content search does not build the filename index.

**Git**: `get_git_status`, `get_git_diff`, `git_log`, `stage_files`, `create_commit`

**Analysis**: `get_file_symbols`, `get_definitions`, `get_references`, `get_diagnostics`

**Dependencies**: `get_dependency_graph`, `get_import_tree`, `find_circular_deps`

**Context**: `get_smart_context`, `estimate_tokens`, `compress_context`

**Project**: `run_build`, `run_test`, `run_lint`, `get_project_stats`

- `read_file` returns the whole file. Pass `start_line` and `max_lines` to read a
  part of a large one.
- `run_build`, `run_test`, and `run_lint` stop after 600 seconds, or after
  `timeout_secs` (up to 3600), together with everything they started. Output over
  300 lines keeps its first and last lines.
- `search_code` and `get_references` shorten a matching line over 2,000 bytes, as
  in minified files, to the part around the match, and say how to get all of it.

## Live AI Activity Reflection (v2.5.0+)

While an AI agent works, the interactive `fv` shows which file it reads or edits.
With follow-mode on, the view also moves to the edited files by itself, so you
can watch without touching a key.

The activity reaches fileview in two ways. Use either or both:

| Source | What it reports | Set up with |
|--------|-----------------|-------------|
| Claude Code hook | Claude Code's built-in Read, Edit, Write, and NotebookEdit tools | `fv init claude-hooks` |
| MCP server | Calls to the tools of `fv --mcp-server`, from any agent | `fv init claude` |

### Setup with the Claude Code hook

```bash
fv init claude-hooks            # once, for all projects
cd /path/to/your/project
fv --follow-ai                  # next to Claude Code, in another terminal
```

The command adds one `PostToolUse` entry to `~/.claude/settings.json` (or
`$CLAUDE_CONFIG_DIR/settings.json`) and keeps everything else in the file. Use
`--path .claude/settings.local.json` to set up a single project, and `--remove`
to take the entry out again. Restart Claude Code afterwards.

After each call, Claude Code runs `fv hook claude` in the background, so it never
waits for fileview. Only the tool name and the file path are passed on, to
fileview windows of the same user on the same machine. The hook uses no tokens
and does nothing while no fileview window has the project open. Edits that
Claude Code makes through shell commands are not reported.

### Setup with the MCP server

1. Make sure you are on `fileview >= 2.5.0` (`fv --version`).
2. Register `fv --mcp-server` with Claude Code. The easiest way is
   `fv init claude`, which edits `~/.claude.json` in place. The resulting
   entry looks like:

   ```json
   {
     "mcpServers": {
       "fileview": {
         "command": "fv",
         "args": ["--mcp-server", "/absolute/path/to/your/project"]
       }
     }
   }
   ```

3. In a separate terminal (attached to the same machine, same user), open the
   interactive fileview on the project root Claude Code was registered with:

   ```bash
   cd /absolute/path/to/your/project
   fv --follow-ai .
   ```

   Without `--follow-ai`, the TUI still shows the AI's activity but does not
   move.

4. When Claude Code runs a tool call via the MCP server (for example while
   writing `src/auth.rs`), the bottom border of the tree shows:

   ```
   mcp edited src/auth.rs · 1 changed · follow on
   ```

   The label comes from the `FILEVIEW_AI_SOURCE` environment variable of the
   MCP server process, up to the first `-`. Without it the source is
   `mcp-pid-<pid>`, shown as `mcp`. Set `FILEVIEW_AI_SOURCE=claude` in the MCP
   server entry to show `claude` instead.

### Keybindings

| Key | Action |
|-----|--------|
| `Alt+A` (`Option+A` on macOS) | Turn follow-mode on or off. fileview remembers the choice |
| `Alt+L` | Open the live activity log popup (`j`/`k` to navigate, `Enter` to jump, `Esc`/`q` to close) |

### What you see

- **One line** on the bottom border of the tree: what the AI did last, how many
  files it changed, and whether the view follows. It changes at most once per
  second.
- **A mark** (`●`) behind every file the AI edited since fileview started, and
  behind closed folders that contain one. It is dimmed once you have moved to the
  file yourself.
- **The change itself**, with follow-mode on: the preview opens next to the tree
  and shows the diff of the edited file, scrolled to the latest change.

Follow-mode is made to be watched for a long time:

- Only edits move the view. Reads only show up in the line.
- The view stays on a file for at least 4 seconds and then goes straight to the
  latest edit, however many files were edited in between.
- After you press a key or click, the view stays where it is for 10 seconds. The
  line then says `follow paused`. The next edit after that moves the view again.
- It never moves while you type a search or a name, or while a popup or a filter
  is open.
- The old content stays on screen until the new one is ready, so nothing blinks.

### How the two processes talk

The MCP server and the interactive TUI are independent OS processes. They
share state through a file-based protocol in your user cache directory:

- The interactive process registers a directory at
  `sessions/<pid>/` in the user cache directory, which is
  `~/.cache/fileview` on Linux and `~/Library/Caches/fileview` on macOS. It
  contains a `session.json`
  (pid + root + started_at) and an append-only `activity.jsonl`
  (permissions `0600` on unix).
- On every tool call, `fv --mcp-server` appends a JSONL line to each alive
  session whose root is an ancestor of the path being acted on. Tools that
  take no path, such as `get_git_status`, `run_build`, `create_commit`, or
  `search_workspace`, are reported to every alive session.
- The interactive process watches the log via the `notify` crate and
  drains events per frame.

### Troubleshooting

- **No activity shows up.** Confirm the interactive `fv` is
  rooted at the same directory you passed to `fv --mcp-server`, or one of
  its ancestors. Events with a path are scoped to sessions whose root
  contains it, while events without a path reach every session.
- **The status bar says "AI follow requested but activity registry
  unavailable".** The cache directory could not be created (for example a
  read-only home). No session is registered, so neither live reflection nor
  follow-mode works until the directory can be created.
- **Stale session directories.** The MCP server prunes sessions whose PID
  is no longer alive on the next emit. You can also remove the
  `sessions` folder in the cache directory by hand. The interactive fileview will
  recreate its own entry on startup.
