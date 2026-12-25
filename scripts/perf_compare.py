#!/usr/bin/env python3
"""Compare the speed, size, and token use of two fileview builds.

    python3 scripts/perf_compare.py --base OLD/fv --head NEW/fv

Both builds run on the same machine in alternating order, because the speed of
a shared CI runner changes between jobs and even during one. Only the two builds
are compared, so no absolute target can go stale. Linux only, standard library
only. The exit code is 1 when a metric gets clearly worse and the increase has
not been accepted with --accepted (see docs/BENCHMARKS.md).
"""

import argparse
import fcntl
import json
import math
import os
import pty
import re
import select
import shutil
import signal
import statistics
import struct
import subprocess
import sys
import tempfile
import termios
import time
from dataclasses import dataclass
from pathlib import Path

ROWS, COLUMNS = 40, 120
LARGE_FOLDER = 10_000
TIMEOUT = 20


@dataclass(frozen=True)
class Metric:
    """A change counts only when it exceeds both the relative and the absolute
    limit. The limits sit above the spread seen when a build is compared with
    itself on GitHub runners."""

    key: str
    name: str
    unit: str
    warn: tuple  # (percent, absolute)
    fail: tuple
    digits: int = 1


METRICS = [
    Metric("start_small", "Startup, small folder", "ms", (10, 0.5), (25, 1.5), 2),
    Metric("start_large", "Startup, 10,000 files", "ms", (5, 1.0), (15, 3.0), 2),
    Metric("key", "Key response, 10,000 files", "ms", (10, 0.2), (30, 0.6), 2),
    Metric("peak_small", "Peak memory, small folder", "MiB", (3, 0.25), (10, 0.8), 2),
    Metric("peak_large", "Peak memory, 10,000 files", "MiB", (3, 0.5), (10, 1.5), 2),
    Metric("idle", "CPU while idle", "ms per second", (50, 0.5), (100, 1.5), 2),
    Metric("size", "Binary size", "MiB", (1, 0.05), (5, 0.3), 3),
    Metric("tool_tokens", "AI tokens, tool list", "tokens", (2, 20), (10, 150), 0),
    Metric("reply_tokens", "AI tokens, fixed calls", "tokens", (2, 50), (10, 300), 0),
]


class Terminal:
    """fileview in a pseudo-terminal of its own."""

    def __init__(self, binary, folder, home):
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
            # A headless terminal cannot answer the image protocol query.
            "FILEVIEW_IMAGE_PROTOCOL": "halfblocks",
        }
        size = struct.pack("HHHH", ROWS, COLUMNS, 0, 0)
        self.started = time.perf_counter()
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            try:
                fcntl.ioctl(0, termios.TIOCSWINSZ, size)
                os.execve(binary, [str(binary), str(folder)], env)
            finally:
                os._exit(127)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        os.kill(self.pid, signal.SIGKILL)
        os.waitpid(self.pid, 0)
        os.close(self.fd)

    def read(self, timeout):
        if not select.select([self.fd], [], [], timeout)[0]:
            return b""
        try:
            return os.read(self.fd, 65536)
        except OSError as error:
            raise RuntimeError("fileview exited early") from error

    def milliseconds_until(self, text):
        seen = b""
        while text not in seen:
            if time.perf_counter() - self.started > TIMEOUT:
                raise RuntimeError(f"{text!r} did not appear")
            seen += self.read(0.1)
        return (time.perf_counter() - self.started) * 1000

    def settle(self, seconds):
        end = time.perf_counter() + seconds
        while (left := end - time.perf_counter()) > 0:
            self.read(left)

    def key_milliseconds(self, key):
        pressed = time.perf_counter()
        os.write(self.fd, key)
        if not self.read(5):
            raise RuntimeError("no response to a key")
        elapsed = (time.perf_counter() - pressed) * 1000
        self.settle(0.02)
        return elapsed

    def peak_mib(self):
        status = Path(f"/proc/{self.pid}/status").read_text()
        return int(re.search(r"VmHWM:\s+(\d+)", status).group(1)) / 1024

    def cpu_milliseconds(self):
        tasks = Path(f"/proc/{self.pid}/task").glob("*/schedstat")
        return sum(int(task.read_text().split()[0]) for task in tasks) / 1e6


def measure_terminal(binaries, folders, home, runs, idle_seconds):
    samples = {name: {} for name in binaries}

    def add(name, key, value):
        samples[name].setdefault(key, []).append(value)

    order = list(binaries)
    # The first round only warms the file cache.
    for run in range(runs + 1):
        order.reverse()
        for size in ("small", "large"):
            for name in order:
                with Terminal(binaries[name], folders[size], home) as terminal:
                    ready = terminal.milliseconds_until(b"file00000")
                    if run == 0:
                        continue
                    add(name, f"start_{size}", ready)
                    # Memory and keys vary far less than startup.
                    if run > max(3, runs // 4):
                        continue
                    terminal.settle(0.8)
                    add(name, f"peak_{size}", terminal.peak_mib())
                    if size == "large":
                        for _ in range(25):
                            add(name, "key", terminal.key_milliseconds(b"j"))
    for _ in range(2):
        order.reverse()
        for name in order:
            with Terminal(binaries[name], folders["small"], home) as terminal:
                terminal.milliseconds_until(b"file00000")
                terminal.settle(1)
                before = terminal.cpu_milliseconds()
                terminal.settle(idle_seconds)
                used = terminal.cpu_milliseconds() - before
                add(name, "idle", used / idle_seconds)
    return samples


# What an agent typically asks for, on the fixture made by make_project.
TOOL_CALLS = [
    ("list_directory", {"path": "src"}),
    ("get_tree", {}),
    ("read_file", {"path": "src/store.rs"}),
    ("search_code", {"pattern": "fn item_1"}),
    ("search_code", {"pattern": "fn ("}),
    ("search_workspace", {"query": "store"}),
    ("get_git_status", {}),
    ("get_git_diff", {"path": "src/main.rs"}),
    ("git_log", {"limit": 5}),
    ("get_file_symbols", {"path": "src/store.rs"}),
    ("get_references", {"path": "src/store.rs", "symbol": "Store"}),
    ("get_import_tree", {"path": "src/main.rs"}),
    ("get_smart_context", {"focus_file": "src/main.rs"}),
    ("compress_context", {"path": "src/store.rs"}),
    ("get_project_stats", {}),
]


def make_project(root):
    """A small, fixed project, so that replies can only differ by build."""
    (root / "src").mkdir(parents=True)
    (root / "tests").mkdir()
    (root / "target/debug/deps").mkdir(parents=True)
    (root / ".gitignore").write_text("target/\n")
    (root / "README.md").write_text("# Sample\n\nA fixed project.\n")
    functions = "".join(
        f"    /// Item {i}.\n    pub fn item_{i}(&self) -> usize {{\n"
        f"        self.items.len() + {i}\n    }}\n\n"
        for i in range(120)
    )
    (root / "src/store.rs").write_text(
        f"pub struct Store {{\n    items: Vec<u8>,\n}}\n\nimpl Store {{\n{functions}}}\n"
    )
    main = "use crate::store::Store;\nmod store;\n\nfn main() {\n    println!(\"sample\");\n}\n"
    (root / "src/main.rs").write_text(main)
    (root / "tests/store_test.rs").write_text("#[test]\nfn works() {}\n")
    for i in range(60):
        (root / f"target/debug/deps/unit-{i:03}.o").write_text("x")
    date = "2020-01-01T00:00:00Z"
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(root.parent),
        "GIT_CONFIG_NOSYSTEM": "1",
        **{f"GIT_{who}_NAME": "Sample" for who in ("AUTHOR", "COMMITTER")},
        **{f"GIT_{who}_EMAIL": "sample@example.invalid" for who in ("AUTHOR", "COMMITTER")},
        **{f"GIT_{who}_DATE": date for who in ("AUTHOR", "COMMITTER")},
    }
    for command in (["init", "-qb", "main"], ["add", "-A"], ["commit", "-qm", "Add sample"]):
        subprocess.run(["git", *command], cwd=root, env=env, check=True)
    (root / "src/main.rs").write_text(main.replace("sample", "changed"))


def tool_texts(binary, project, home):
    """The tool list and the replies to TOOL_CALLS as an agent receives them."""
    calls = [("initialize", {}), ("tools/list", {})]
    calls += [("tools/call", {"name": n, "arguments": a}) for n, a in TOOL_CALLS]
    requests = "".join(
        json.dumps({"jsonrpc": "2.0", "id": i, "method": method, "params": params}) + "\n"
        for i, (method, params) in enumerate(calls)
    )
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "LANG": "C.UTF-8"}
    output = subprocess.run(
        [binary, "--mcp-server", project],
        input=requests,
        env=env,
        capture_output=True,
        text=True,
        check=True,
        timeout=120,
    ).stdout
    replies = {reply["id"]: reply["result"] for reply in map(json.loads, output.splitlines())}
    listing = replies[0].get("instructions", "") + json.dumps(replies[1]["tools"])
    texts = ["".join(part["text"] for part in replies[i]["content"]) for i in range(2, len(calls))]
    return listing, texts


def count_tokens(counter, text, scratch):
    """Count with one fixed build, so a changed tokenizer cannot hide a change."""
    scratch.write_text(text)
    return int(subprocess.check_output([counter, "--tokens", scratch], text=True))


def install(binary, folder):
    folder.mkdir()
    copy = folder / "fv"
    copy.write_bytes(binary.read_bytes())
    copy.chmod(0o755)
    return copy


def measure(binaries, args):
    # A fixed path keeps the paths inside the replies the same between runs.
    work = Path(tempfile.gettempdir()) / "fileview-perf"
    shutil.rmtree(work, ignore_errors=True)
    folders = {"small": work / "small", "large": work / "large"}
    for name, files in (("small", 1), ("large", LARGE_FOLDER)):
        folders[name].mkdir(parents=True)
        for i in range(files):
            (folders[name] / f"file{i:05}.txt").write_text("hello\n")
    home = work / "home"
    home.mkdir()
    make_project(work / "project")

    # Written the same way, because mapped file pages count as memory and how
    # many are mapped at once depends on how the file entered the page cache.
    # Identical builds differed by 5% before.
    binaries = {name: install(path, work / name) for name, path in binaries.items()}

    samples = measure_terminal(binaries, folders, home, args.runs, args.idle_seconds)
    values = {
        name: {key: statistics.median(numbers) for key, numbers in metrics.items()}
        for name, metrics in samples.items()
    }
    replies = {}
    for name, binary in binaries.items():
        listing, texts = tool_texts(binary, work / "project", home)
        counts = [
            count_tokens(binaries["base"], text, work / "text.txt") for text in [listing, *texts]
        ]
        values[name]["size"] = binary.stat().st_size / 2**20
        values[name]["tool_tokens"] = counts[0]
        values[name]["reply_tokens"] = sum(counts[1:])
        replies[name] = counts[1:]
    shutil.rmtree(work)
    return values, replies


def percent(base, head):
    if base == 0:
        return 0.0 if head == 0 else math.inf
    return (head - base) / base * 100


def judge(metric, base, head):
    change, relative = head - base, percent(base, head)
    for mark, (percent_limit, absolute_limit) in (("❌", metric.fail), ("⚠️", metric.warn)):
        if relative > percent_limit and change > absolute_limit:
            return mark
    return "✅"


def parse_accepted(text):
    """`Perf-accept: <metric>: <reason>` lines, as written in a PR description."""
    accepted = {}
    for key, reason in re.findall(r"^\s*Perf-accept:\s*(\w+):[ \t]*(\S.*)$", text, re.MULTILINE):
        accepted[key] = reason.strip()
    unknown = accepted.keys() - {metric.key for metric in METRICS}
    if unknown:
        raise SystemExit(f"Unknown metric in Perf-accept: {', '.join(sorted(unknown))}")
    return accepted


def report(values, replies, accepted, identical):
    lines = ["| | Metric | Before | After | Change |", "| --- | --- | ---: | ---: | ---: |"]
    marks, notes = [], []
    for metric in METRICS:
        base, head = values["base"][metric.key], values["head"][metric.key]
        mark = judge(metric, base, head)
        if mark == "❌" and metric.key in accepted:
            mark = "⚠️"
            notes.append(f"- Accepted increase in {metric.name}: {accepted[metric.key]}")
        marks.append(mark)
        shown = [f"{value:,.{metric.digits}f} {metric.unit}" for value in (base, head)]
        # An unchanged value reads better without a sign.
        change = f"{percent(base, head):+.1f}%" if round(percent(base, head), 1) else "0%"
        lines.append(f"| {mark} | {metric.name} | {shown[0]} | {shown[1]} | {change} |")

    changed = [
        f"| `{name}` {json.dumps(arguments)} | {before:,} | {after:,} |"
        for (name, arguments), before, after in zip(TOOL_CALLS, replies["base"], replies["head"])
        if before != after
    ]
    if changed:
        lines += ["", "<details><summary>Calls whose token count changed</summary>", ""]
        lines += ["| Call | Before | After |", "| --- | ---: | ---: |", *changed, "", "</details>"]
    if identical:
        notes.append("- Both executables are byte for byte the same.")
    if notes:
        lines += ["", *notes]
    if "❌" in marks:
        verdict = "❌ Clearly worse"
        failed = [m.key for m, mark in zip(METRICS, marks) if mark == "❌"]
        lines += [
            "",
            "If the increase is intended, add this to the PR description and re-run this job:",
            "",
            "```text",
            *[f"Perf-accept: {key}: why this is worth it" for key in failed],
            "```",
        ]
    elif "⚠️" in marks:
        verdict = "⚠️ Slightly worse"
    else:
        verdict = "✅ As fast and light as before"
    lines += ["", "✅ no real change or better · ⚠️ slightly worse · ❌ clearly worse"]
    return "\n".join([f"### {verdict}", "", *lines, ""]), "❌" in marks


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--base", type=Path, required=True, help="fv before the change")
    parser.add_argument("--head", type=Path, required=True, help="fv after the change")
    parser.add_argument("--runs", type=int, default=30, help="startup runs per build and folder")
    parser.add_argument("--idle-seconds", type=float, default=5)
    parser.add_argument("--report", type=Path, help="also write the Markdown report here")
    parser.add_argument("--json", type=Path, help="also write the raw medians here")
    parser.add_argument("--accepted", type=Path, help="text with Perf-accept lines")
    args = parser.parse_args()

    accepted = parse_accepted(args.accepted.read_text()) if args.accepted else {}
    binaries = {"base": args.base.resolve(strict=True), "head": args.head.resolve(strict=True)}
    values, replies = measure(binaries, args)
    identical = args.base.read_bytes() == args.head.read_bytes()
    text, failed = report(values, replies, accepted, identical)
    print(text)
    if args.report:
        args.report.write_text(text)
    if args.json:
        args.json.write_text(json.dumps(values))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
