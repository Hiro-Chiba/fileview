# Performance Comparison

## Why FileView Exists

nnn deliberately optimizes for a very small core. FileView was created because I
wanted to keep much of that simplicity and speed without reducing the built-in
experience quite as far. A fresh installation should be useful immediately:
install it, run `fv`, and get navigation, search, Git status, and previews without
first assembling a configuration.

The goal is a practical balance, not the lowest benchmark number at any cost.

## Results

Measured on 2026-12-25 on Linux, with the newest release of each tool. "Ready" is
the time from process start until a filename from the folder is on the terminal,
and RSS is the memory in use shortly after. All values are medians.

| Product | 1 file ready | RSS | 10,000 files ready | RSS | Idle CPU | Executable |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| FileView (development build after 3.2.2) | 7.2 ms | 7.6 MiB | 22.1 ms | 14.5 MiB | 0.14% | 8.8 MiB |
| [nnn 5.3](https://github.com/jarun/nnn/releases/tag/v5.3) | 4.4 ms | 3.2 MiB | 25.2 ms | 4.1 MiB | 0.01% | 0.15 MiB |
| [lf r42](https://github.com/gokcehan/lf/releases/tag/r42) | 10.5 ms | 10.9 MiB | 177 ms | 20.7 MiB | 0.00% | 6.1 MiB |
| [broot 1.63.0](https://github.com/Canop/broot/releases/tag/v1.63.0) | 12.5 ms | 10.7 MiB | 203 ms | 18.0 MiB | 0.01% | 14.4 MiB |
| [Yazi 26.9.1](https://github.com/sxyazi/yazi/releases/tag/v26.9.1) | 31.8 ms | 28.5 MiB | 187 ms | 36.4 MiB | 0.04% | 22.5 MiB |
| [Superfile 1.6.1](https://github.com/yorukot/superfile/releases/tag/v1.6.1) | 46.1 ms | 27.5 MiB | 80.4 ms | 34.8 MiB | 0.00% | 29.0 MiB |
| [ranger 1.9.4](https://github.com/ranger/ranger) | 114 ms | 27.6 MiB | 527 ms | 70.1 MiB | 0.02% | 0.6 MiB + Python |

Where FileView is ahead: of the six tools with a built-in preview, which is all of
them except nnn, it was ready first and used the least memory in both folders.

Where it is not:

- nnn uses less than half the memory and opens a small folder sooner. With 10,000
  files the two overlap from run to run.
- FileView uses the most CPU while idle, about 0.1% of one core.
- lf and nnn have smaller executables.

How it was measured:

- A virtual machine with 4 cores of an Intel Xeon at 2.1 GHz, 16 GB of RAM, Ubuntu
  24.04, and ext4, in a 120 by 40 pseudo-terminal that answers capability queries
  as a real terminal does. Without those answers some tools wait for a timeout,
  and FileView then needs 2 seconds.
- Two rounds, each with one warm-up run, 20 runs with one file, and 10 runs with
  10,000 files. The tools took turns within each run. The medians of the two rounds
  differed by up to 15% for ready times (26% for ranger with 10,000 files) and 8%
  for memory.
- RSS was read 1.5 seconds after start with one file and 2 seconds after start with
  10,000. For lf only the client is counted. The server that it starts adds about
  6 MiB.
- Idle CPU is the CPU time over 5 seconds without input, starting 3 seconds after
  start, as a share of one core.
- Every tool had a home folder of its own and its default settings. broot's question
  about installing a shell function was answered with no beforehand.
- FileView starts with its preview closed, while Yazi, Superfile, ranger, and lf
  start with it open. With a text file open in the preview, FileView used 9.1 MiB
  and 16.6 MiB, which is still the least of the six.
- FileView, nnn, lf, broot, Yazi, and Superfile were built from the source of the
  release with the project's own release settings, and ranger came from PyPI. nnn is
  the default build without plugins, stripped, and broot has its default features.

Startup time, filesystem state, terminal behavior, operating-system caches, and
enabled integrations can all change these numbers. The table is intended to show
the trade-off FileView targets, not to declare one file manager best for every
user.

## Earlier Results: August 2026, macOS

This older snapshot was taken on another system, so compare it only with itself.
"Ready" is the time from process start until a fixture filename was rendered in
the terminal.

| Product | 1 file ready | RSS | 10,000 files ready | RSS | Executable |
| --- | ---: | ---: | ---: | ---: | ---: |
| [FileView 2.8.0](https://github.com/Hiro-Chiba/fileview/releases/tag/v2.8.0) | 33.40 ms | 11.96 MiB | 50.21 ms | 18.84 MiB | 5.83 MiB |
| [nnn 5.3](https://github.com/jarun/nnn/releases/tag/v5.3) | 27.60 ms | 2.42 MiB | 50.44 ms | 3.97 MiB | 0.17 MiB |
| [Yazi 26.8.15](https://github.com/sxyazi/yazi/releases/tag/v26.8.15) | 48.15 ms | 24.84 MiB | 78.30 ms | 43.89 MiB | 17.78 MiB |
| [Superfile 1.6.0](https://github.com/yorukot/superfile/releases/tag/v1.6.0) | 57.50 ms | 28.74 MiB | 93.81 ms | 34.58 MiB | 25.55 MiB |
| [ranger 1.9.4](https://github.com/ranger/ranger) | 99.45 ms | 32.05 MiB | 259.76 ms | 70.56 MiB | 1.84 MiB + Python |
| [broot 1.59.0](https://github.com/Canop/broot/releases/tag/v1.59.0) | 144.51 ms | 12.97 MiB | 256.42 ms | 24.34 MiB | 10.18 MiB |
| [lf r42](https://github.com/gokcehan/lf/releases/tag/r42) | 1,035.47 ms | 12.81 MiB | 1,124.41 ms | 23.48 MiB | 5.36 MiB |

In this run, FileView and nnn reached the 10,000-file listing at effectively the
same time. nnn remained substantially smaller, as expected from its intentionally
minimal core. Among the compared tools with a richer built-in, preview-oriented
experience, FileView had the lowest ready time and memory use in this test.

### Method of the earlier results

- Measured on 2026-08-31 with an Apple M4, 16 GiB RAM, macOS 26.6.2, and an
  ARM64 120 by 40 pseudo-terminal.
- Each tool used a fresh home and configuration directory. One warm-up run was
  followed by 10 one-file runs and 5 runs with 10,000 files. The table shows
  medians.
- RSS was sampled 1.5 seconds after startup for the small fixture and 2 seconds
  after startup for the 10,000-file fixture.
- Official ARM64 release executables were used where available. nnn was compiled
  from the official 5.3 source with its default build. ranger was installed from
  PyPI and therefore also requires the Python runtime.
- FileView used its default feature set. Its image protocol was fixed to
  halfblocks so the headless terminal did not need to answer a protocol query.
- nnn was measured with its default core interface and no live-preview plugin.
  Its much smaller memory and executable size should be read with that feature
  difference in mind.
- Yazi used `TERM=dumb` because the headless terminal could not answer its startup
  terminal-capability queries. This may favor Yazi compared with an interactive
  terminal run.
- broot presents a tree rather than the same interface model, so its result is not
  a strict like-for-like comparison.
- lf took about one second to display the listing in this particular pseudo-terminal
  setup. That result should not be generalized beyond this environment.

## FileView 3.1.0 compared with 2.8.0

FileView 3.1.0 adds rendered Markdown, SVG previews, and a larger feature set,
so its executable is 0.71 MiB larger than 2.8.0. To check that startup did not
slow down, both versions were measured again on 2026-10-25 with the same method,
the same machine, and macOS 27.0.1. Each version was measured three times in
alternating order, and the table shows the median of those three runs.

| Product | 1 file ready | RSS | 10,000 files ready | RSS | Executable |
| --- | ---: | ---: | ---: | ---: | ---: |
| FileView 2.8.0 | 16.94 ms | 10.71 MiB | 29.17 ms | 23.24 MiB | 5.83 MiB |
| FileView 3.1.0 | 17.65 ms | 11.05 MiB | 26.57 ms | 22.89 MiB | 6.54 MiB |

Which version was faster changed from run to run, so the ready times are within
measurement noise. Memory use is within 0.4 MiB. These numbers are lower than in
the table above because they come from a newer macOS and a later run, so they
should only be compared with each other. FileView 3.1.0 was built locally with
the release profile, and 2.8.0 is the official ARM64 release executable.

## Performance Check on Pull Requests

Every pull request that changes code is built next to its base and measured by
[`scripts/perf_compare.py`](../scripts/perf_compare.py). Both builds run on the
same runner in alternating order, so the result shows what the pull request
changed and not how fast that runner is. No other product is part of this check.

| Metric | `Perf-accept` name | How it is measured | ⚠️ above | ❌ above |
| --- | --- | --- | ---: | ---: |
| Startup, small folder | `start_small` | Start until a filename is on the terminal, median of 30 | 10% and 0.5 ms | 25% and 1.5 ms |
| Startup, 10,000 files | `start_large` | Same | 5% and 1 ms | 15% and 3 ms |
| Key response, 10,000 files | `key` | `j` until the terminal receives output, median of 175 | 10% and 0.2 ms | 30% and 0.6 ms |
| Peak memory, small folder | `peak_small` | `VmHWM` after startup, median of 7 | 3% and 0.25 MiB | 10% and 0.8 MiB |
| Peak memory, 10,000 files | `peak_large` | `VmHWM` after 25 keys at most, median of 7 | 3% and 0.5 MiB | 10% and 1.5 MiB |
| CPU while idle | `idle` | CPU time per second over 5 seconds without input, median of 2 | 50% and 0.5 ms | 100% and 1.5 ms |
| Binary size | `size` | Release executable | 1% and 0.05 MiB | 5% and 0.3 MiB |
| AI tokens, tool list | `tool_tokens` | What an agent reads when the MCP server connects | 2% and 20 | 10% and 150 |
| AI tokens, fixed calls | `reply_tokens` | Replies to a fixed list of tool calls on a generated project | 2% and 50 | 10% and 300 |

For orientation, 3.2.2 needed 4.6 ms and 18 ms to start, 1.8 ms for a key, and
7.6 MiB and 14.8 MiB of memory on such a runner. Runners differ by about 20%, so
compare numbers from the same run only.

A change has to exceed both limits of a column. ✅ means no real change or
better. ⚠️ does not block. ❌ fails the check. Tokens are counted with the
tokenizer that `fv --tokens` uses, and no AI is called.

The limits sit above the noise. On 2026-12-25 a 3.2.2 build was compared with
itself 24 times on 12 GitHub runners and got ✅ every time. The largest
difference was 4% for startup in the small folder, 2.6% with 10,000 files, 6.5%
for a key, 1.3% for peak memory, and 12% for idle CPU. Size and tokens were
identical.

When an increase is intended, add a line with the reason to the pull request
description and re-run the job. The ❌ then becomes ⚠️ and the reason is shown
in the report:

```text
Perf-accept: size: Adds the PDF renderer
```

Run the same comparison locally on Linux with two release builds:

```bash
python3 scripts/perf_compare.py --base path/to/old/fv --head target/release/fv
```
