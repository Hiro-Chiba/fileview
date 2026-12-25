# Contributing to FileView

Thanks for considering a contribution. This document spells out the
conventions used when working on the project.

## Table of Contents

- [Development Setup](#development-setup)
- [Coding Standards](#coding-standards)
- [Git Workflow](#git-workflow)
- [Commit Convention](#commit-convention)
- [Pull Request Guidelines](#pull-request-guidelines)
- [Testing Requirements](#testing-requirements)
- [Documentation Updates](#documentation-updates)

---

## Development Setup

### Prerequisites

- Rust 1.91.0 or newer
- cargo
- Git

`rust-toolchain.toml` pins the Rust version that CI, releases, and local
`cargo` commands use, so the checks below match CI without extra setup. CI
also checks compilation with the minimum supported Rust version, 1.91.0.

### Build

```bash
git clone https://github.com/Hiro-Chiba/fileview.git
cd fileview
cargo build --locked
cargo test --locked
```

---

## Coding Standards

### Naming Conventions

| Item | Convention | Example |
|------|------------|---------|
| Variables | snake_case | `file_path`, `focus_index` |
| Functions | snake_case | `visible_entries()`, `render_tree()` |
| Types/Structs | PascalCase | `AppState`, `VisibleEntry` |
| Enums | PascalCase | `ViewMode` |
| Enum Variants | PascalCase | `ViewMode::Browse` |
| Constants | SCREAMING_SNAKE_CASE | `MAX_WINDOW_BYTES` |
| Modules | snake_case | `event_loop`, `config_file` |
| Traits | PascalCase | `EnvReaderTrait` |

### Code Style

- **Indentation**: 4 spaces
- **Line length**: 100 characters max (80 preferred for documentation)
- **Import order**:
  1. Standard library (`std::`)
  2. External crates
  3. Internal modules (`crate::`, `super::`)

```rust
// Good
use std::path::PathBuf;

use ratatui::Frame;

use crate::core::AppState;
use crate::render::theme::theme;
```

### Documentation

- Code shows how, test names and assertions show what, and commit messages
  explain why. Comments are for why not, such as a rejected alternative or a
  constraint the code cannot show.
- Doc comments (`///`) state what the signature does not, such as units, error
  cases, or invariants. Do not add one that only repeats the item name.
- TODO comments follow the form `// TODO(username): description`.

### Error Handling

- Avoid `unwrap()` / `expect()` outside tests.
- Define errors with `thiserror` and return `Result<T, E>`.
- Reserve `panic!` for unrecoverable invariants.

---

## Git Workflow

### Branch Strategy

```
main
  │
  └── feature/xxx    # new features
  └── fix/xxx        # bug fixes
  └── refactor/xxx   # refactoring
  └── docs/xxx       # documentation updates
  └── test/xxx       # added or updated tests
```

### Branch Naming

```
<type>/<short-description>

Examples:
  feature/add-preview-panel
  fix/tree-scroll-overflow
  refactor/event-handler
  docs/update-readme
```

---

## Commit Convention

Follows [Conventional Commits](https://www.conventionalcommits.org/).

### Format

```
<type>(<scope>): <subject>

<body>

<footer>
```

### Type

| Type | Description |
|------|-------------|
| `feat` | new feature |
| `fix` | bug fix |
| `docs` | documentation only |
| `style` | formatting / whitespace, no logic change |
| `refactor` | code change that is neither a fix nor a feature |
| `perf` | performance improvement |
| `test` | added or fixed tests |
| `chore` | build process or tooling change |

### Scope (optional)

Name the module the change targets, e.g. `ui`, `event`, `fs`, `config`, `app`.

### Subject

- Imperative mood ("Add", "Fix", "Update").
- Start with a capital letter.
- No trailing period.
- 50 characters or fewer.

### Examples

```bash
# Good
feat(ui): Add syntax highlighting to preview panel
fix(fs): Handle symlink loop detection
refactor(event): Extract key binding logic to separate module
docs: Update installation instructions
chore: Bump ratatui to 0.26

# Bad
added new feature          # not imperative, no type
feat: Fixed bug            # type contradicts subject
FEAT(UI): ADD FEATURE.     # shouting, trailing period
```

### Breaking Changes

For breaking changes, add `!` and include a `BREAKING CHANGE:` footer:

```
feat(config)!: Change configuration file format

BREAKING CHANGE: Configuration file format changed from JSON to TOML.
Migrate existing config.json to config.toml.
```

---

## Pull Request Guidelines

### Before Creating PR

1. **Run the local checks** described in [Testing Requirements](#testing-requirements).

2. **Clean up commits** — group changes into meaningful commits, squash
   any WIP commits.

3. **Rebase onto the latest main**
   ```bash
   git fetch origin
   git rebase origin/main
   ```

### PR Title

Same format as commit messages:

```
feat(ui): Add file preview panel
```

### PR Description Template

```markdown
## Summary

1-3 lines describing what changed.

## Changes

- change 1
- change 2
- change 3

## Test Plan

- [ ] test item 1
- [ ] test item 2

## Screenshots (if applicable)

Attach screenshots for UI changes.

## Related Issues

Closes #123
```

### Review Process

1. All CI checks pass.
2. At least one review approval.
3. No merge conflicts.
4. Merge into `main` with a merge commit.

CI also compares the speed, memory, and AI token use of every code change with
its base. See
[Performance Check on Pull Requests](docs/BENCHMARKS.md#performance-check-on-pull-requests).

### Merge Strategy

- **Create a merge commit**: the commits of the PR are kept as they are, so
  clean them up before asking for review.
- The merge commit message defaults to `Merge pull request #N from ...`.

---

## Testing Requirements

Run the following before opening a PR. They use the toolchain pinned in
`rust-toolchain.toml` and match the lint and test steps in CI, including builds
without the default features. CI also installs ripgrep when it is missing, so
install `rg` locally or some content search tests are skipped, and on Linux and
macOS it runs `scripts/workspace_pty_smoke.py` and `scripts/content_pty_smoke.py`
against the built binary. The optional `chafa` feature requires a system
library, so these checks do not enable all features.

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --all-targets --no-default-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
cargo test --locked
cargo test --locked --no-default-features
```

---

## Documentation Updates

Rules when adding or changing features:

1. **Document only implemented features.** Skip anything that is not in
   the current code. Avoid grand framing ("VSCode-style", etc.) in
   favour of plain, accurate language.

2. **When keybindings change:**
   - Update the keybinding tables in `README.md` and `docs/KEYBINDINGS.md`.
   - Update `print_help()` in `src/app/config.rs`.
   - Update the help popup in `src/render/status/help.rs`.

3. **When a clip in the README no longer matches the app**, record it again as
   described in [`demo/README.md`](demo/README.md).

---

## Questions?

Open an issue if anything is unclear.
