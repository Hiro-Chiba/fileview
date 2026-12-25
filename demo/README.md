# Demo recordings

The GIFs in the repository's top-level `assets/` folder, except `demo-live.gif`, are recorded with [VHS](https://github.com/charmbracelet/vhs)
from the tapes in `tapes/`. Each tape runs `setup.sh`, which copies
`sample-project/` to `/tmp/nebula`, generates the binary assets (images, a
video, a PDF, and archives), and leaves a few Git changes behind.

You need VHS, git, python3, the FiraCode Nerd Font, and ffmpeg built with
`libx264` and `aac`. Build the release
binary first, then run a tape from the repository root:

```sh
cargo build --release
vhs demo/tapes/demo.tape
```

| Tape | Output |
| --- | --- |
| `demo.tape` | `assets/demo.gif`, the overview in the README |
| `preview.tape` | `assets/demo-preview.gif` |
| `markdown.tape` | `assets/demo-markdown.gif` |
| `search.tape` | `assets/demo-search.gif` |
| `git.tape` | `assets/demo-git.gif` |
| `files.tape` | `assets/demo-files.gif` |
| `navigation.tape` | `assets/demo-navigation.gif` |

`assets/demo-live.gif` is not made from a tape. It shows FileView in a pseudo-terminal
while a script edits a small project and reports each edit with `fv hook claude`, as
Claude Code does.

The tapes share `/tmp/nebula`, so record them one at a time. Images use the
halfblocks protocol because it is the one that renders inside the VHS terminal.
