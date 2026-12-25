//! Decides when the view may move to a file the AI edited.
//!
//! An agent can touch many files per second. Moving for each of them is tiring
//! to watch, so the view stays on a file for a while, then goes straight to the
//! latest edit, and leaves the screen alone while the person uses it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the view stays on a file at least.
pub const DWELL: Duration = Duration::from_secs(4);

/// How long the view stays put after a key press or a click.
pub const PAUSE: Duration = Duration::from_secs(10);

/// How long to wait for an edited file to appear. Some programs replace a file
/// by removing it first.
const APPEAR: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
pub struct Follow {
    on: bool,
    shown: Option<(PathBuf, Instant)>,
    /// Only the latest edit is kept, so the view never lags behind.
    pending: Option<(PathBuf, Instant)>,
    paused_until: Option<Instant>,
}

impl Follow {
    pub fn set(&mut self, on: bool) {
        *self = Self {
            on,
            ..Self::default()
        };
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn is_active(&self, now: Instant) -> bool {
        self.on && self.paused_until.is_none_or(|until| now >= until)
    }

    /// The person used the view, which then stays where it is until the AI
    /// makes another edit after the pause.
    pub fn pause(&mut self, now: Instant) {
        self.pending = None;
        self.shown = None;
        self.paused_until = Some(now + PAUSE);
    }

    pub fn edited(&mut self, path: &Path, now: Instant) {
        if !self.is_active(now) {
            return;
        }
        let back_on_shown = self.shown.as_ref().is_some_and(|(shown, _)| shown == path);
        self.pending = (!back_on_shown).then(|| (path.to_path_buf(), now));
    }

    /// The file to move to now, if any. Call `moved` once the view is there.
    pub fn next(&mut self, now: Instant) -> Option<PathBuf> {
        if !self.is_active(now) {
            return None;
        }
        let due = match &self.shown {
            Some((_, since)) => now.duration_since(*since) >= DWELL,
            None => true,
        };
        let (path, queued) = self.pending.as_ref()?;
        if !due {
            return None;
        }
        if path.exists() {
            return Some(path.clone());
        }
        if now.duration_since(*queued) >= DWELL + APPEAR {
            self.pending = None;
        }
        None
    }

    pub fn moved(&mut self, path: PathBuf, now: Instant) {
        self.pending = None;
        self.shown = Some((path, now));
    }

    /// Drop a file that cannot be shown, such as a hidden one.
    pub fn skip(&mut self) {
        self.pending = None;
    }
}

fn saved_file() -> Option<PathBuf> {
    Some(dirs::data_local_dir()?.join("fileview").join("follow-ai"))
}

/// The choice made last with `Alt+A`.
pub fn saved() -> bool {
    saved_file()
        .and_then(|file| fs::read_to_string(file).ok())
        .is_some_and(|text| text.trim() == "on")
}

pub fn save(on: bool) -> io::Result<()> {
    let file = saved_file().ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(file, if on { "on\n" } else { "off\n" })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Files {
        _temp: tempfile::TempDir,
        a: PathBuf,
        b: PathBuf,
        c: PathBuf,
    }

    fn files() -> Files {
        let temp = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a", "b", "c"].map(|name| {
            let path = temp.path().join(name);
            fs::write(&path, "").unwrap();
            path
        });
        Files {
            _temp: temp,
            a,
            b,
            c,
        }
    }

    fn on() -> Follow {
        let mut follow = Follow::default();
        follow.set(true);
        follow
    }

    fn step(follow: &mut Follow, now: Instant) -> Option<PathBuf> {
        let path = follow.next(now)?;
        follow.moved(path.clone(), now);
        Some(path)
    }

    #[test]
    fn a_burst_moves_the_view_once_per_dwell_and_to_the_latest_file() {
        let files = files();
        let start = Instant::now();
        let mut follow = on();
        let mut moves = Vec::new();
        for i in 0..200 {
            let now = start + Duration::from_millis(50 * i);
            follow.edited([&files.a, &files.b, &files.c][i as usize % 3], now);
            moves.extend(step(&mut follow, now));
        }
        // 10 seconds of edits: at once, after 4 seconds, and after 8.
        assert_eq!(moves.len(), 3, "{moves:?}");
    }

    #[test]
    fn the_view_stays_when_the_ai_returns_to_the_shown_file() {
        let files = files();
        let start = Instant::now();
        let mut follow = on();
        follow.edited(&files.a, start);
        assert_eq!(step(&mut follow, start), Some(files.a.clone()));
        follow.edited(&files.b, start + Duration::from_secs(1));
        follow.edited(&files.a, start + Duration::from_secs(2));
        assert_eq!(step(&mut follow, start + Duration::from_secs(60)), None);
    }

    #[test]
    fn input_stops_the_view_until_an_edit_after_the_pause() {
        let files = files();
        let start = Instant::now();
        let mut follow = on();
        follow.edited(&files.a, start);
        follow.pause(start);
        follow.edited(&files.b, start + Duration::from_secs(1));
        assert!(!follow.is_active(start + Duration::from_secs(1)));

        let later = start + PAUSE;
        assert_eq!(step(&mut follow, later), None);
        follow.edited(&files.c, later);
        assert_eq!(step(&mut follow, later), Some(files.c.clone()));
    }

    #[test]
    fn off_never_moves_and_turning_on_starts_afresh() {
        let files = files();
        let now = Instant::now();
        let mut follow = Follow::default();
        follow.edited(&files.a, now);
        assert_eq!(follow.next(now), None);
        follow.pause(now);
        follow.set(true);
        assert!(follow.is_active(now));
        assert_eq!(follow.next(now), None);
    }

    #[test]
    fn a_new_file_is_waited_for_and_then_given_up() {
        let files = files();
        let new = files.a.with_file_name("new");
        let now = Instant::now();
        let mut follow = on();
        follow.edited(&new, now);
        assert_eq!(follow.next(now), None);
        fs::write(&new, "").unwrap();
        assert_eq!(follow.next(now), Some(new.clone()));

        fs::remove_file(&new).unwrap();
        assert_eq!(follow.next(now + DWELL + APPEAR), None);
        fs::write(&new, "").unwrap();
        assert_eq!(follow.next(now + DWELL + APPEAR), None);
    }
}
