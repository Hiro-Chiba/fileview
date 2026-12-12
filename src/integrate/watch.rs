//! Block-until-changed file watcher for AI workflows.
//!
//! Lets a script (or an AI agent via shell) wait for one or more files to be
//! modified externally, then return the changed paths. Used to detect stale
//! reads in long-running sessions: the AI takes a snapshot, runs analysis,
//! then asks `fv --watch <file> --watch-timeout-secs 1` right before applying a
//! patch. If the file moved underneath, the watch returns and the agent
//! refreshes its read instead of overwriting fresh edits.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

use notify_debouncer_mini::{new_debouncer, notify::RecursiveMode, DebouncedEventBatch};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchOutcome {
    /// At least one watched path changed before the timeout.
    Changed(Vec<PathBuf>),
    /// Timeout elapsed with no change observed.
    Timeout,
}

/// Block until any of `paths` is modified, or until `timeout` elapses.
///
/// `None` timeout means wait forever. The debouncer collapses bursts of
/// filesystem events so a single editor write does not produce multiple
/// notifications.
pub fn watch_until_change(
    paths: &[PathBuf],
    timeout: Option<Duration>,
) -> io::Result<WatchOutcome> {
    if paths.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "watch requires at least one path",
        ));
    }
    for p in paths {
        if !p.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("watch target not found: {}", p.display()),
            ));
        }
    }

    // Taken before the watch starts, so a late report of earlier activity
    // finds the path exactly as recorded here.
    let before = snapshot(paths);
    let started_at = Instant::now();
    let (tx, rx) = channel();
    let mut debouncer = new_debouncer(Duration::from_millis(100), move |res| {
        let _ = tx.send(res);
    })
    .map_err(io::Error::other)?;

    for p in paths {
        let mode = if p.is_dir() {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        debouncer
            .watcher()
            .watch(p, mode)
            .map_err(io::Error::other)?;
    }

    // Drain any events delivered for activity that pre-dates the watch
    // (notably macOS FSEvents replays of the file's own creation moments
    // before this call). 250 ms is comfortably larger than the debouncer's
    // 100 ms window and stays well under any practical user timeout.
    let drain_until = std::time::Instant::now() + Duration::from_millis(250);
    while let Some(remaining) = drain_until.checked_duration_since(std::time::Instant::now()) {
        match rx.recv_timeout(remaining) {
            Ok(_) => continue,
            Err(_) => break,
        }
    }

    let deadline = timeout.map(|d| Instant::now() + d);
    loop {
        let recv_result = match deadline {
            Some(deadline) => rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };

        match recv_result {
            Ok(Ok(DebouncedEventBatch::Events(events))) => {
                // FSEvents can deliver the creation of a file well after the
                // drain window above. Such an event finds the path exactly as
                // it was before the watch started, so keep waiting. The check
                // only runs early on, because a later event is always real,
                // and coarse timestamps could hide a quick same-size edit.
                let replay_possible = started_at.elapsed() < REPLAY_WINDOW;
                let mut changed: Vec<PathBuf> = events
                    .into_iter()
                    .map(|e| e.path)
                    .filter(|path| !(replay_possible && unchanged_since(&before, path)))
                    .collect();
                if changed.is_empty() {
                    continue;
                }
                changed.sort();
                changed.dedup();
                return Ok(WatchOutcome::Changed(changed));
            }
            // Rescan means events were missed, so any watched path may have
            // changed. Reporting all of them is safer than waiting for a
            // change that may already have happened.
            Ok(Ok(_)) => return Ok(WatchOutcome::Changed(paths.to_vec())),
            Ok(Err(err)) => return Err(io::Error::other(err.to_string())),
            Err(RecvTimeoutError::Timeout) => return Ok(WatchOutcome::Timeout),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("watcher channel closed"))
            }
        }
    }
}

/// How long after the watch starts an event may still be a late report of
/// earlier activity. Observed delays on macOS are around 300 ms.
const REPLAY_WINDOW: Duration = Duration::from_secs(1);

/// What is compared to tell a replayed event from a real change. For a
/// symlink, both the link and the file it points to are recorded.
type Fingerprint = (Option<FileState>, Option<FileState>);

#[derive(Debug, PartialEq, Eq)]
struct FileState {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    ctime: (i64, i64),
}

fn file_state(meta: std::fs::Metadata) -> FileState {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    FileState {
        len: meta.len(),
        modified: meta.modified().ok(),
        #[cfg(unix)]
        inode: meta.ino(),
        #[cfg(unix)]
        ctime: (meta.ctime(), meta.ctime_nsec()),
    }
}

fn fingerprint(path: &Path) -> Fingerprint {
    (
        path.symlink_metadata().ok().map(file_state),
        path.metadata().ok().map(file_state),
    )
}

/// Records the watched paths and the direct entries of watched folders.
// Deeper entries of a recursive watch are not recorded, so that starting a
// watch on a large tree stays cheap. Events for them always count.
fn snapshot(paths: &[PathBuf]) -> HashMap<PathBuf, Fingerprint> {
    let mut states = HashMap::new();
    for path in paths {
        states.insert(path.clone(), fingerprint(path));
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                let child = entry.path();
                states.insert(child.clone(), fingerprint(&child));
            }
        }
    }
    states
}

/// Whether `path` existed when the watch started and still looks the same.
/// A path that did not exist then, such as a file renamed into a watched
/// folder, never counts as unchanged.
fn unchanged_since(before: &HashMap<PathBuf, Fingerprint>, path: &Path) -> bool {
    before.get(path).is_some_and(|recorded| {
        let existed = recorded.0.is_some();
        existed && *recorded == fingerprint(path)
    })
}

/// Convenience wrapper for the common single-path case.
pub fn watch_one(path: &Path, timeout: Option<Duration>) -> io::Result<WatchOutcome> {
    watch_until_change(&[path.to_path_buf()], timeout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;
    use std::thread;
    use tempfile::TempDir;

    #[test]
    fn timeout_with_no_change_returns_timeout() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("idle.txt");
        fs::write(&path, "initial\n").unwrap();

        // Past the 250 ms drain window with margin so the timeout itself,
        // not setup latency, is what the test is exercising.
        let outcome = watch_one(&path, Some(Duration::from_millis(800))).unwrap();
        assert_eq!(outcome, WatchOutcome::Timeout);
    }

    #[test]
    fn an_old_file_renamed_into_a_watched_folder_returns_changed() {
        let tmp = TempDir::new().unwrap();
        let folder = tmp.path().join("watched");
        fs::create_dir(&folder).unwrap();
        // Written before the watch starts, so its modification time is old.
        let old = tmp.path().join("old.txt");
        fs::write(&old, "old\n").unwrap();

        let target = folder.join("old.txt");
        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let mover = thread::spawn(move || {
            let _ = ready_rx.recv();
            // After the 250 ms drain window.
            thread::sleep(Duration::from_millis(600));
            fs::rename(&old, &target).unwrap();
        });

        ready_tx.send(()).unwrap();
        let outcome = watch_until_change(&[folder], Some(Duration::from_secs(10))).unwrap();
        mover.join().unwrap();

        assert!(
            matches!(outcome, WatchOutcome::Changed(_)),
            "got {outcome:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn writing_through_a_watched_symlink_returns_changed() {
        let tmp = TempDir::new().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        fs::write(&real, "initial\n").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let writer = thread::spawn(move || {
            let _ = ready_rx.recv();
            for i in 0..20 {
                thread::sleep(Duration::from_millis(150));
                let _ = fs::write(&real, format!("write {}\n", i));
            }
        });

        ready_tx.send(()).unwrap();
        let outcome = watch_one(&link, Some(Duration::from_secs(10))).unwrap();
        drop(writer);

        assert!(
            matches!(outcome, WatchOutcome::Changed(_)),
            "got {outcome:?}"
        );
    }

    #[test]
    fn a_folder_with_a_file_created_just_before_the_watch_returns_timeout() {
        let tmp = TempDir::new().unwrap();
        let folder = tmp.path().join("watched");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("new.txt"), "new\n").unwrap();

        let outcome = watch_until_change(&[folder], Some(Duration::from_millis(800))).unwrap();

        assert_eq!(outcome, WatchOutcome::Timeout);
    }

    #[test]
    fn modification_during_watch_returns_changed() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("active.txt");
        fs::write(&path, "initial\n").unwrap();

        let writer_path = path.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let writer = thread::spawn(move || {
            // Wait until the main thread signals the watcher is armed,
            // then repeatedly write so the watcher has multiple chances
            // to observe an event even if backend setup is slow.
            let _ = ready_rx.recv();
            for i in 0..20 {
                thread::sleep(Duration::from_millis(150));
                let _ = fs::write(&writer_path, format!("write {}\n", i));
            }
        });

        ready_tx.send(()).unwrap();
        let outcome = watch_one(&path, Some(Duration::from_secs(10))).unwrap();
        drop(writer); // detach; writer will finish on its own

        match outcome {
            WatchOutcome::Changed(paths) => {
                assert!(!paths.is_empty(), "expected at least one changed path");
            }
            WatchOutcome::Timeout => panic!("expected Changed, got Timeout"),
        }
    }

    #[test]
    fn empty_paths_is_rejected() {
        let err = watch_until_change(&[], Some(Duration::from_millis(100))).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn missing_path_is_rejected() {
        let tmp = TempDir::new().unwrap();
        let missing = tmp.path().join("nope.txt");
        let err = watch_one(&missing, Some(Duration::from_millis(100))).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}
