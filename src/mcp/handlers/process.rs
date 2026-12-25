//! Runs external commands with a time limit and bounded output.
//!
//! The server answers one call at a time, so a command that never ends would
//! block every later call, and output is kept only up to what is returned.

use std::collections::VecDeque;
use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
#[cfg(unix)]
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Longest line collected. Longer ones are cut there, so output without line
/// breaks cannot fill the memory.
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

const POLL: Duration = Duration::from_millis(10);

/// How long to wait for the rest of the output once the command has ended. A
/// process it left in the background can hold the pipe open forever.
const DRAIN: Duration = Duration::from_millis(500);

type Shorten = Box<dyn Fn(&str) -> Option<String> + Send>;

/// Which lines of a stream to keep.
pub struct Keep {
    head: usize,
    tail: usize,
    shorten: Option<Shorten>,
}

impl Keep {
    pub fn all() -> Self {
        Self::head(usize::MAX)
    }

    pub fn head(head: usize) -> Self {
        Self::ends(head, 0)
    }

    pub fn ends(head: usize, tail: usize) -> Self {
        Self {
            head,
            tail,
            shorten: None,
        }
    }

    /// Replace each kept line for which `shorten` returns another one.
    pub fn shortened_by(
        mut self,
        shorten: impl Fn(&str) -> Option<String> + Send + 'static,
    ) -> Self {
        self.shorten = Some(Box::new(shorten));
        self
    }
}

/// The kept lines of a stream and the number of lines it had.
#[derive(Debug, Default)]
pub struct Excerpt {
    head: Vec<String>,
    tail: VecDeque<String>,
    pub total: usize,
}

impl Excerpt {
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub fn omitted(&self) -> usize {
        self.total - self.head.len() - self.tail.len()
    }

    /// The kept lines, with a note where lines were left out.
    pub fn text(&self) -> String {
        let mut lines = self.head.clone();
        if self.omitted() > 0 && !self.tail.is_empty() {
            lines.push(format!("... ({} lines omitted)", self.omitted()));
        }
        lines.extend(self.tail.iter().cloned());
        lines.join("\n")
    }
}

pub struct Finished {
    /// `None` when the command was stopped at the time limit.
    pub status: Option<ExitStatus>,
    pub stdout: Excerpt,
    pub stderr: Excerpt,
}

/// Process group of the running command, or 0.
#[cfg(unix)]
static RUNNING_GROUP: AtomicI32 = AtomicI32::new(0);

/// Take the running command down when a signal ends the server. The command has
/// a group of its own, so a signal to the server's group does not reach it.
#[cfg(unix)]
pub fn stop_command_on_exit() {
    extern "C" fn stop_and_exit(signal: libc::c_int) {
        let group = RUNNING_GROUP.load(Ordering::SeqCst);
        // SAFETY: only async-signal-safe functions are called. The raised
        // signal ends the process with its default action after the return.
        unsafe {
            if group > 0 {
                libc::kill(-group, libc::SIGKILL);
            }
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }
    let handler = stop_and_exit as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: the handler above is async-signal-safe.
        unsafe {
            // An ignored signal, as under nohup, stays ignored.
            if libc::signal(signal, handler) == libc::SIG_IGN {
                libc::signal(signal, libc::SIG_IGN);
            }
        }
    }
}

#[cfg(not(unix))]
pub fn stop_command_on_exit() {}

/// Run `command` to its end or to `limit`, whichever comes first.
pub fn run(
    command: &mut Command,
    limit: Duration,
    stdout: Keep,
    stderr: Keep,
) -> io::Result<Finished> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A group of its own lets a stop reach what the command started, such as
    // the compiler processes below cargo.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    let mut child = command.spawn()?;
    #[cfg(unix)]
    RUNNING_GROUP.store(child.id() as i32, Ordering::SeqCst);
    let stdout = Collector::start(child.stdout.take(), stdout);
    let stderr = Collector::start(child.stderr.take(), stderr);

    let started = Instant::now();
    #[cfg(unix)]
    let parent = std::os::unix::process::parent_id();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        #[cfg(unix)]
        let client_gone = std::os::unix::process::parent_id() != parent;
        #[cfg(not(unix))]
        let client_gone = false;
        if client_gone || started.elapsed() >= limit {
            stop(&mut child);
            break None;
        }
        thread::sleep(POLL);
    };
    #[cfg(unix)]
    RUNNING_GROUP.store(0, Ordering::SeqCst);
    let deadline = Instant::now() + DRAIN;
    Ok(Finished {
        status,
        stdout: stdout.finish(deadline),
        stderr: stderr.finish(deadline),
    })
}

fn stop(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(group) = libc::pid_t::try_from(child.id()) {
        // SAFETY: the child leads this group and has not been waited for, so
        // the id cannot have been reused.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

struct Collector {
    lines: Arc<Mutex<LineBuffer>>,
    reader: Option<JoinHandle<()>>,
}

impl Collector {
    fn start(stream: Option<impl Read + Send + 'static>, keep: Keep) -> Self {
        let lines = Arc::new(Mutex::new(LineBuffer::new(keep)));
        let shared = Arc::clone(&lines);
        let reader = stream.map(|mut stream| {
            thread::spawn(move || {
                let mut chunk = [0u8; 8192];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(read) => lock(&shared).push(&chunk[..read]),
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })
        });
        Self { lines, reader }
    }

    fn finish(self, deadline: Instant) -> Excerpt {
        if let Some(reader) = self.reader {
            while !reader.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(1));
            }
        }
        lock(&self.lines).take()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

struct LineBuffer {
    keep: Keep,
    kept: Excerpt,
    line: Vec<u8>,
    /// Whether the current line has any bytes, including ones not kept.
    started: bool,
    cut: bool,
}

impl LineBuffer {
    fn new(keep: Keep) -> Self {
        Self {
            keep,
            kept: Excerpt::default(),
            line: Vec::new(),
            started: false,
            cut: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            let (text, ended) = match part.split_last() {
                Some((b'\n', text)) => (text, true),
                _ => (part, false),
            };
            self.started = true;
            let room = MAX_LINE_BYTES - self.line.len();
            self.line.extend_from_slice(&text[..text.len().min(room)]);
            self.cut |= text.len() > room;
            if ended {
                self.end_line();
            }
        }
    }

    fn end_line(&mut self) {
        self.kept.total += 1;
        let in_head = self.kept.head.len() < self.keep.head;
        if in_head || self.keep.tail > 0 {
            let mut line = String::from_utf8_lossy(&self.line).into_owned();
            if self.cut {
                line.push_str(" ... (line cut)");
            } else if line.ends_with('\r') {
                line.pop();
            }
            if let Some(shorter) = self.keep.shorten.as_ref().and_then(|f| f(&line)) {
                line = shorter;
            }
            if in_head {
                self.kept.head.push(line);
            } else {
                if self.kept.tail.len() == self.keep.tail {
                    self.kept.tail.pop_front();
                }
                self.kept.tail.push_back(line);
            }
        }
        self.line.clear();
        self.started = false;
        self.cut = false;
    }

    fn take(&mut self) -> Excerpt {
        if self.started {
            self.end_line();
        }
        std::mem::take(&mut self.kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn excerpt(chunks: &[&str], head: usize, tail: usize) -> Excerpt {
        let mut buffer = LineBuffer::new(Keep::ends(head, tail));
        for chunk in chunks {
            buffer.push(chunk.as_bytes());
        }
        buffer.take()
    }

    #[test]
    fn short_output_is_kept_whole() {
        assert_eq!(excerpt(&["a\nb", "\r\nc"], 1, 2).text(), "a\nb\nc");
        assert!(excerpt(&[""], 1, 2).is_empty());
    }

    #[test]
    fn long_output_keeps_its_start_and_its_end() {
        let kept = excerpt(&["a\nb\nc\nd\ne\n"], 1, 2);
        assert_eq!(kept.text(), "a\n... (2 lines omitted)\nd\ne");
        assert_eq!(kept.total, 5);
    }

    #[test]
    fn lines_can_be_shortened() {
        let keep = Keep::all().shortened_by(|line| (line.len() > 3).then(|| line[..3].into()));
        let mut buffer = LineBuffer::new(keep);
        buffer.push(b"abc\nabcdef\n");
        assert_eq!(buffer.take().text(), "abc\nabc");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_over_its_limit_is_stopped_with_everything_it_started() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 300 & echo $!; wait"]);

        let started = Instant::now();
        let finished = run(
            &mut command,
            Duration::from_millis(300),
            Keep::all(),
            Keep::all(),
        )
        .unwrap();

        assert!(finished.status.is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
        let background: libc::pid_t = finished.stdout.text().parse().unwrap();
        // The kill is delivered at once, but init may take a moment to reap.
        let gone = (0..200).any(|_| {
            thread::sleep(Duration::from_millis(10));
            // SAFETY: signal 0 only checks whether the process exists.
            unsafe { libc::kill(background, 0) != 0 }
        });
        assert!(gone);
    }

    #[cfg(unix)]
    #[test]
    fn a_background_process_holding_the_pipe_does_not_block_the_answer() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 5 & echo done"]);

        let started = Instant::now();
        let finished = run(
            &mut command,
            Duration::from_secs(60),
            Keep::all(),
            Keep::all(),
        )
        .unwrap();

        assert!(finished.status.unwrap().success());
        assert_eq!(finished.stdout.text(), "done");
        assert!(started.elapsed() < Duration::from_secs(4));
    }
}
