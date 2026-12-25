//! Live AI activity reflection UI.

use std::path::Path;

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem},
    Frame,
};

use super::theme::theme;
use crate::ai_activity::{ActivityEvent, ActivityKind, Change, FollowState};
use crate::core::{AppState, ViewMode};

/// Mark behind a file the AI edited, or a closed folder with such files. It
/// stands out until the person has looked at the file.
pub fn change_mark(change: Change) -> Span<'static> {
    let color = match change {
        Change::New => theme().mark,
        Change::Seen => theme().git_ignored,
    };
    Span::styled(" ●", Style::default().fg(color))
}

/// Draw what the AI is doing over the bottom border of `area`.
///
/// It has a fixed place and changes at most once per second, so it can be read
/// at a glance or ignored. Nothing is drawn while there is nothing to say.
pub fn render_activity_line(frame: &mut Frame, state: &AppState, area: Rect) {
    let width = usize::from(area.width.saturating_sub(4));
    if area.height < 2 || width < 12 {
        return;
    }
    if let Some(line) = activity_line(state, width) {
        let row = Rect::new(area.x + 2, area.bottom() - 1, line.width() as u16, 1);
        frame.render_widget(line, row);
    }
}

fn activity_line(state: &AppState, width: usize) -> Option<Line<'static>> {
    let (event, follow) = state.ai_activity.line();
    let follow_text = match (follow, event) {
        (FollowState::Off, None) => return None,
        (FollowState::Off, _) => "follow off",
        (FollowState::On, _) => "follow on",
        (FollowState::Paused, _) => "follow paused",
    };
    let t = theme();
    let quiet = Style::default().fg(t.git_ignored);
    let follow_style = match follow {
        FollowState::On => Style::default().fg(t.border_active),
        _ => quiet,
    };

    let mut count = match state.ai_activity.changed_count() {
        0 => String::new(),
        count => format!("{count} changed · "),
    };
    // Spaces at both ends, and the separator behind the event.
    let room = width.saturating_sub(follow_text.len() + 5);
    let event_text = match event {
        None => "AI: no activity yet · ".to_string(),
        Some(event) => {
            let mut text = event_text(event, &state.root);
            // Which file it is matters more than how many there are.
            if width_of(&text) + width_of(&count) > room {
                count.clear();
            }
            if width_of(&text) > room {
                text = shorten(&text, event, room);
            }
            if text.is_empty() {
                text
            } else {
                format!("{text} · ")
            }
        }
    };
    Some(Line::from(vec![
        Span::styled(format!(" {event_text}{count}"), quiet),
        Span::styled(follow_text, follow_style),
        Span::raw(" "),
    ]))
}

fn width_of(text: &str) -> usize {
    Span::raw(text).width()
}

/// For example "claude edited src/auth.rs".
fn event_text(event: &ActivityEvent, root: &Path) -> String {
    let start = event_start(event);
    match event.path {
        Some(_) => format!("{start} {}", event.short_path(Some(root))),
        None => start,
    }
}

fn event_start(event: &ActivityEvent) -> String {
    let verb = match event.kind() {
        ActivityKind::Read => "read",
        ActivityKind::Edited => "edited",
        ActivityKind::Deleted => "deleted",
        ActivityKind::Other => event.tool.as_str(),
    };
    format!("{} {verb}", event.short_source())
}

/// Leave out the first folders of the path, then who it was, then the path,
/// then everything.
fn shorten(text: &str, event: &ActivityEvent, room: usize) -> String {
    let start = event_start(event);
    let path = text[start.len()..].trim_start();
    let verb = start.split_once(' ').map_or("", |(_, verb)| verb);
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    path.match_indices(['/', '\\'])
        .map(|(i, _)| format!("{start} …{}", &path[i..]))
        .chain([format!("{verb} {name}"), start.clone(), String::new()])
        .find(|shorter| width_of(shorter) <= room)
        .unwrap_or_default()
}

/// Render the AI activity log popup (`Alt+L`).
pub fn render_ai_activity_popup(frame: &mut Frame, state: &AppState) {
    if !matches!(state.mode, ViewMode::AiActivityLog) {
        return;
    }

    let area = frame.area();
    let width = area.width.saturating_sub(4).clamp(40, 100);
    let height = area.height.saturating_sub(4).clamp(10, 24);
    let x = (area.width.saturating_sub(width)) / 2;
    let y = (area.height.saturating_sub(height)) / 2;
    let popup = Rect::new(x, y, width, height);

    frame.render_widget(Clear, popup);

    let selected = state.ai_activity.log_selected;
    let max_items = (height.saturating_sub(2) as usize).max(1);
    // Scroll offset: keep the selected row in view when log_selected exceeds
    // the number of rows we can draw. Offset is the index of the topmost row.
    let offset = if selected < max_items {
        0
    } else {
        selected + 1 - max_items
    };
    let items: Vec<ListItem> = state
        .ai_activity
        .recent_events
        .iter()
        .enumerate()
        .skip(offset)
        .take(max_items)
        .map(|(idx, event)| {
            let style = if idx == selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(vec![Span::styled(
                format_event_line(event, &state.root),
                style,
            )]))
        })
        .collect();

    let title = format!(
        " AI Activity (follow: {}) ",
        if state.ai_activity.follow.is_on() {
            "on"
        } else {
            "off"
        }
    );
    let widget = List::new(items).block(
        Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan)),
    );
    frame.render_widget(widget, popup);
}

fn format_event_line(event: &ActivityEvent, root: &Path) -> String {
    let age_sec = match event.age().as_secs() {
        seconds if seconds <= 300 => format!("{seconds}s"),
        _ => "old".to_string(),
    };
    format!(
        "[{}] {}: {} {}",
        age_sec,
        event.short_source(),
        event.tool,
        event.short_path(Some(root))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Instant;

    fn line(events: &[(&str, Option<&str>)], follow: bool, width: usize) -> Option<String> {
        let mut state = AppState::new(PathBuf::from("/root"));
        let now = Instant::now();
        state.ai_activity.follow.set(follow);
        for (tool, path) in events {
            let path = path.map(PathBuf::from);
            let event = ActivityEvent::now("claude-pid-1", *tool, path);
            state.ai_activity.record(event, now);
        }
        state.ai_activity.refresh_line(now);
        let line = activity_line(&state, width)?;
        assert!(line.width() <= width, "{line} is wider than {width}");
        Some(line.to_string())
    }

    #[test]
    fn nothing_is_shown_without_an_agent() {
        assert_eq!(line(&[], false, 60), None);
        assert_eq!(
            line(&[], true, 60).unwrap(),
            " AI: no activity yet · follow on "
        );
    }

    #[test]
    fn the_line_says_what_the_ai_did_and_whether_the_view_follows() {
        let read = ("Read", Some("/root/src/a.rs"));
        let edit = ("Edit", Some("/root/src/b.rs"));
        assert_eq!(
            line(&[read], false, 60).unwrap(),
            " claude read src/a.rs · follow off "
        );
        assert_eq!(
            line(&[read, edit], true, 60).unwrap(),
            " claude edited src/b.rs · 1 changed · follow on "
        );
        assert_eq!(
            line(&[("run_test", None)], false, 60).unwrap(),
            " claude run_test · follow off "
        );
    }

    #[test]
    fn a_narrow_pane_keeps_the_end_of_the_path_and_the_follow_state() {
        let edit = [("Edit", Some("/root/src/very/deep/folder/authentication.rs"))];
        assert_eq!(
            line(&edit, true, 56).unwrap(),
            " claude edited …/folder/authentication.rs · follow on "
        );
        assert_eq!(
            line(&edit, true, 42).unwrap(),
            " edited authentication.rs · follow on "
        );
        assert_eq!(
            line(&edit, true, 30).unwrap(),
            " claude edited · follow on "
        );
        for width in 12..80 {
            let text = line(&edit, true, width).unwrap();
            assert!(text.ends_with("follow on "), "{text}");
        }
    }
}
