//! AI activity reflection.
//!
//! Bridges an AI agent such as Claude Code and the interactive `fv` TUI so that
//! the TUI can surface live AI activity. Events come from `fv --mcp-server` for
//! its own tools and from `fv hook` for the agent's built-in file tools.
//!
//! ## Architecture overview
//!
//! The MCP server and the interactive TUI run as independent OS processes.
//! They rendezvous through a file-based protocol in the user's cache
//! directory: each interactive TUI registers a `sessions/<pid>/` directory
//! containing `session.json` (metadata) and `activity.jsonl` (append-only
//! event log). On every tool dispatch, the MCP server appends an event to
//! each matching session's log. The interactive TUI uses `notify` to watch
//! its own log and surface events in the status bar, optionally following
//! the AI by auto-focusing its last accessed file.

pub mod emitter;
pub mod event;
pub mod follow;
pub mod hook;
pub mod replay;
pub mod session;
pub mod watcher;

use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub use emitter::ActivityEmitter;
pub use event::{ActivityEvent, ActivityKind};
pub use follow::Follow;
pub use replay::read_session_events;
pub use session::{SessionInfo, SessionMeta, SessionRegistry};
pub use watcher::ActivityWatcher;

/// How many recent events to retain in memory for the activity log view.
pub const MAX_RECENT_EVENTS: usize = 100;

/// How often the activity line and the marks change at most, so that they stay
/// readable and a busy agent does not cause a redraw per call.
const LINE_INTERVAL: Duration = Duration::from_secs(1);

/// What the activity line shows besides the event itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FollowState {
    #[default]
    Off,
    On,
    Paused,
}

/// Whether the AI changed a file, and whether the person has seen it since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    New,
    Seen,
}

/// UI-facing AI activity state. Attached to `AppState`.
#[derive(Debug, Default)]
pub struct AiActivityState {
    pub follow: Follow,
    /// Bounded ring buffer of recent events for the activity log view.
    /// Newest events at the front.
    pub recent_events: VecDeque<ActivityEvent>,
    /// Cursor for the activity log view.
    pub log_selected: usize,
    /// Files the AI edited since fileview started. Sorted, so that everything
    /// below a folder is next to it.
    changed: BTreeMap<PathBuf, Change>,
    line: Option<ActivityEvent>,
    line_since: Option<Instant>,
    line_follow: FollowState,
    outdated: bool,
}

impl AiActivityState {
    /// Record a freshly observed event, bounding the ring buffer.
    ///
    /// When events arrive while a cursor is already set (e.g. the activity
    /// log popup is open), `log_selected` is compensated so that it continues
    /// to point at the same event after the new one is pushed to the front.
    /// This prevents the silently-shifting-selection bug where the cursor
    /// changes meaning without the user moving it.
    pub fn record(&mut self, event: ActivityEvent, now: Instant) {
        if let (ActivityKind::Edited, Some(path)) = (event.kind(), &event.path) {
            self.changed.insert(path.clone(), Change::New);
            self.follow.edited(path, now);
        }
        self.outdated = true;
        self.recent_events.push_front(event);
        self.recent_events.truncate(MAX_RECENT_EVENTS);
        // Shift the cursor by one to keep it on the same event. If the ring
        // buffer was capped and truncated, the shifted cursor is bounded to
        // the new length so it never points past the end.
        let max_idx = self.recent_events.len().saturating_sub(1);
        self.log_selected = (self.log_selected + 1).min(max_idx);
    }

    /// Bring the activity line up to date. Returns whether the screen has to be
    /// drawn again.
    pub fn refresh_line(&mut self, now: Instant) -> bool {
        let follow = match (self.follow.is_on(), self.follow.is_active(now)) {
            (false, _) => FollowState::Off,
            (true, true) => FollowState::On,
            (true, false) => FollowState::Paused,
        };
        let mut redraw = std::mem::replace(&mut self.line_follow, follow) != follow;
        let due = self
            .line_since
            .is_none_or(|since| now.duration_since(since) >= LINE_INTERVAL);
        if self.outdated && due {
            self.outdated = false;
            self.line_since = Some(now);
            self.line = self.recent_events.front().cloned();
            redraw = true;
        }
        redraw
    }

    /// The event on the activity line, and the follow state next to it.
    pub fn line(&self) -> (Option<&ActivityEvent>, FollowState) {
        (self.line.as_ref(), self.line_follow)
    }

    pub fn changed_count(&self) -> usize {
        self.changed.len()
    }

    pub fn change(&self, path: &Path) -> Option<Change> {
        self.changed.get(path).copied()
    }

    /// The most notable change below a folder.
    pub fn change_below(&self, dir: &Path) -> Option<Change> {
        let mut found = None;
        for (_, change) in self
            .changed
            .range::<Path, _>((Bound::Included(dir), Bound::Unbounded))
            .take_while(|(path, _)| path.starts_with(dir))
        {
            found = Some(*change);
            if *change == Change::New {
                break;
            }
        }
        found
    }

    pub fn mark_seen(&mut self, path: &Path) {
        if let Some(change) = self.changed.get_mut(path) {
            *change = Change::Seen;
        }
    }

    /// Reset the log selection cursor when opening the view.
    pub fn reset_log_cursor(&mut self) {
        self.log_selected = 0;
    }

    /// Event currently under the log cursor, if any.
    pub fn selected_event(&self) -> Option<&ActivityEvent> {
        self.recent_events.get(self.log_selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(path: &str) -> ActivityEvent {
        ActivityEvent::now("claude", "Edit", Some(PathBuf::from(path)))
    }

    #[test]
    fn record_caps_ring_buffer() {
        let mut state = AiActivityState::default();
        for i in 0..(MAX_RECENT_EVENTS + 5) {
            state.record(
                ActivityEvent::now("x", format!("t{}", i), None),
                Instant::now(),
            );
        }
        assert_eq!(state.recent_events.len(), MAX_RECENT_EVENTS);
        assert_eq!(
            state.recent_events[0].tool,
            format!("t{}", MAX_RECENT_EVENTS + 4)
        );
    }

    #[test]
    fn selected_event_returns_entry() {
        let mut state = AiActivityState::default();
        let now = Instant::now();
        state.record(ActivityEvent::now("x", "a", Some(PathBuf::from("/a"))), now);
        state.record(ActivityEvent::now("x", "b", Some(PathBuf::from("/b"))), now);
        state.log_selected = 1;
        assert_eq!(state.selected_event().unwrap().tool, "a");
    }

    #[test]
    fn a_burst_redraws_the_line_once_per_interval() {
        let mut state = AiActivityState::default();
        let start = Instant::now();
        let redraws = (0..300)
            .filter(|i| {
                let now = start + Duration::from_millis(10 * i);
                state.record(edit(&format!("/r/{i}")), now);
                state.refresh_line(now)
            })
            .count();
        assert_eq!(redraws, 3);
        // The last event of the burst still gets its turn.
        assert!(state.refresh_line(start + Duration::from_secs(10)));
        assert!(!state.refresh_line(start + Duration::from_secs(20)));
        let last = state.line().0.unwrap().path.clone();
        assert_eq!(last, Some(PathBuf::from("/r/299")));
    }

    #[test]
    fn only_edits_mark_files_and_the_folders_above_them() {
        let mut state = AiActivityState::default();
        let now = Instant::now();
        let read = ActivityEvent::now("claude", "Read", Some(PathBuf::from("/r/src/x")));
        state.record(read, now);
        assert_eq!(state.changed_count(), 0);

        state.record(edit("/r/src/a"), now);
        state.record(edit("/r/src/b"), now);
        state.record(edit("/r/src-old/c"), now);
        state.mark_seen(Path::new("/r/src/a"));

        assert_eq!(state.changed_count(), 3);
        assert_eq!(state.change(Path::new("/r/src/a")), Some(Change::Seen));
        assert_eq!(state.change_below(Path::new("/r/src")), Some(Change::New));
        state.mark_seen(Path::new("/r/src/b"));
        assert_eq!(state.change_below(Path::new("/r/src")), Some(Change::Seen));
        assert_eq!(state.change_below(Path::new("/r/docs")), None);
        assert_eq!(state.change_below(Path::new("/r")), Some(Change::New));
    }
}
