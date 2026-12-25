use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem},
    Frame,
};

use super::ai_activity::change_mark;
use super::layout::LayoutEngine;
use super::theme::theme;
use crate::core::{AppState, FocusTarget, UiDensity};
use crate::git::FileStatus;
use crate::render::icons;
use crate::tree::VisibleEntry;
use crate::util::{utf8_prefix, utf8_suffix};

/// Build the +N/-M annotation spans for the diff scope when applicable.
///
/// Returns spans that can be appended to the end of the entry line. Empty
/// when no diff range is active or the path is outside it. Suppressed in
/// Ultra and Narrow modes to keep the row tight.
fn diff_annotation_spans(
    state: &AppState,
    entry: &VisibleEntry,
    density: UiDensity,
) -> Vec<Span<'static>> {
    if matches!(density, UiDensity::Ultra | UiDensity::Narrow) {
        return Vec::new();
    }
    let range = match state.diff_range.as_ref() {
        Some(r) => r,
        None => return Vec::new(),
    };
    let (added, deleted) = if entry.is_dir {
        range.totals_under(&entry.path)
    } else {
        match range.get(&entry.path) {
            Some(c) => c,
            None => return Vec::new(),
        }
    };
    if added == 0 && deleted == 0 {
        return Vec::new();
    }
    let t = theme();
    vec![
        Span::raw("  "),
        Span::styled(format!("+{}", added), Style::default().fg(t.git_untracked)),
        Span::raw("/"),
        Span::styled(format!("-{}", deleted), Style::default().fg(t.git_deleted)),
    ]
}

pub fn render_tree(frame: &mut Frame, state: &AppState, entries: &[&VisibleEntry], area: Rect) {
    let visible_height = area.height.saturating_sub(2) as usize;
    let density = state.ui_density_for_width(area.width);
    let layout = LayoutEngine::from_rect_with_density(area, density);
    let tree_cols = layout.tree_columns(area);

    let items: Vec<ListItem> = entries
        .iter()
        .skip(state.viewport_top)
        .take(visible_height)
        .enumerate()
        .map(|(i, entry)| {
            let absolute_index = state.viewport_top + i;
            render_entry(state, entry, absolute_index, &layout, &tree_cols)
        })
        .collect();

    let title = format!(
        " {} ",
        abbreviate_path(&state.root, area.width.saturating_sub(4) as usize)
    );

    let t = theme();
    let border_style = if state.preview_visible && state.focus_target == FocusTarget::Tree {
        Style::default().fg(t.border_active)
    } else {
        Style::default().fg(t.border)
    };

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(border_style),
    );

    frame.render_widget(list, area);
}

fn render_entry(
    state: &AppState,
    entry: &VisibleEntry,
    index: usize,
    layout: &LayoutEngine,
    tree_cols: &super::layout::TreeColumns,
) -> ListItem<'static> {
    let t = theme();
    let density = layout.density;

    let indent_str = match density {
        UiDensity::Ultra | UiDensity::Narrow => " ".repeat(entry.depth),
        UiDensity::Compact | UiDensity::Full => "  ".repeat(entry.depth),
    };

    let icon = if tree_cols.show_icons && state.icons_enabled {
        icons::get_icon(&entry.path, entry.is_dir, entry.is_expanded())
    } else if entry.is_dir {
        if entry.is_expanded() {
            "▾"
        } else {
            "▸"
        }
    } else {
        ""
    };

    let is_focused = index == state.focus_index;
    let is_selected = state.selected_paths.contains(&entry.path);
    let is_cut = state
        .clipboard
        .as_ref()
        .is_some_and(|c| c.is_cut() && c.paths().contains(&entry.path));

    let mark_indicator = if is_selected { "*" } else { " " };

    let git_status = state
        .git_status
        .as_ref()
        .map(|g| g.get_status(&entry.path))
        .unwrap_or(FileStatus::Clean);

    let is_staged = state
        .git_status
        .as_ref()
        .is_some_and(|g| g.is_staged(&entry.path));

    let mut style = Style::default();

    style = match git_status {
        FileStatus::Modified => style.fg(t.git_modified),
        FileStatus::Added | FileStatus::Untracked => style.fg(t.git_untracked),
        FileStatus::Deleted => style.fg(t.git_deleted),
        FileStatus::Renamed => style.fg(t.git_renamed),
        FileStatus::Ignored => style.fg(t.git_ignored),
        FileStatus::Conflict => style.fg(t.git_conflict),
        FileStatus::Clean => {
            if entry.is_dir {
                style.fg(t.directory)
            } else {
                style
            }
        }
    };

    if is_cut {
        style = style.fg(t.git_ignored);
    }

    if is_focused {
        style = style.bg(t.selection).add_modifier(Modifier::BOLD);
    }

    let stage_indicator = match density {
        UiDensity::Ultra => {
            // Ultra mode puts this after the name and drops the blank column
            // for clean files, so names get one more column on narrow panes.
            if is_staged {
                Span::styled("✓", Style::default().fg(t.git_staged))
            } else if git_status == FileStatus::Modified {
                Span::styled("M", Style::default().fg(t.git_modified))
            } else {
                Span::raw("")
            }
        }
        _ => {
            if is_staged {
                Span::styled("+", Style::default().fg(t.git_staged))
            } else if git_status == FileStatus::Modified {
                Span::styled("~", Style::default().fg(t.git_modified))
            } else {
                Span::raw(" ")
            }
        }
    };

    let max_name_width = tree_cols.filename_width_at_depth(entry.depth) as usize;
    let display_name = if entry.name.len() > max_name_width && max_name_width > 3 {
        format!("{}…", utf8_prefix(&entry.name, max_name_width - 1))
    } else {
        entry.name.clone()
    };

    // A closed folder stands for the files in it.
    let change = if entry.is_dir && !entry.is_expanded() {
        state.ai_activity.change_below(&entry.path)
    } else {
        state.ai_activity.change(&entry.path)
    };

    let mut line = match density {
        UiDensity::Ultra => {
            let entry_text = if icon.is_empty() {
                format!("{}{}", indent_str, display_name)
            } else {
                format!("{}{} {}", indent_str, icon, display_name)
            };
            Line::from(vec![
                Span::styled(mark_indicator, Style::default().fg(t.mark)),
                Span::styled(entry_text, style),
                stage_indicator,
            ])
        }
        UiDensity::Narrow => {
            let entry_text = if icon.is_empty() {
                format!("{}{}", indent_str, display_name)
            } else {
                format!("{}{} {}", indent_str, icon, display_name)
            };
            Line::from(vec![
                Span::styled(mark_indicator, Style::default().fg(t.mark)),
                stage_indicator,
                Span::styled(entry_text, style),
            ])
        }
        _ => {
            let icon_with_space = if icon.is_empty() {
                String::new()
            } else {
                format!("{} ", icon)
            };
            let mut spans: Vec<Span<'static>> = vec![
                Span::styled(mark_indicator, Style::default().fg(t.mark)),
                stage_indicator,
                Span::styled(
                    format!("{}{}{}", indent_str, icon_with_space, display_name),
                    style,
                ),
            ];
            spans.extend(diff_annotation_spans(state, entry, density));
            Line::from(spans)
        }
    };

    line.spans.extend(change.map(change_mark));
    ListItem::new(line)
}

/// Adaptive abbreviation based on available width:
/// - max_width < 20: filename only, truncated if needed
/// - max_width 20-30: last directory + filename
/// - max_width > 30: single-char abbreviation for parent dirs
fn abbreviate_path(path: &std::path::Path, max_width: usize) -> String {
    let full_path = path.display().to_string();

    if full_path.len() <= max_width {
        return full_path;
    }

    let components: Vec<&str> = full_path.split('/').collect();
    if components.is_empty() {
        return full_path;
    }

    let last = components.last().unwrap_or(&"");

    if max_width < 20 {
        if last.len() > max_width {
            return format!("…{}", utf8_suffix(last, max_width.saturating_sub(1)));
        }
        return (*last).to_string();
    }

    if max_width < 30 {
        if components.len() >= 2 {
            let parent = components[components.len() - 2];
            let short_parent = if parent.len() > 8 {
                format!("{}…", utf8_prefix(parent, 7))
            } else {
                parent.to_string()
            };
            let result = format!("{}/{}", short_parent, last);
            if result.len() <= max_width {
                return result;
            }
        }
        if last.len() > max_width {
            return format!("…{}", utf8_suffix(last, max_width.saturating_sub(1)));
        }
        return (*last).to_string();
    }

    let mut abbreviated: Vec<String> = components[..components.len() - 1]
        .iter()
        .map(|c| {
            if c.is_empty() {
                String::new()
            } else {
                c.chars().next().unwrap_or_default().to_string()
            }
        })
        .collect();
    abbreviated.push((*last).to_string());

    let result = abbreviated.join("/");

    if result.len() > max_width {
        if last.len() > max_width {
            format!("…{}", utf8_suffix(last, max_width.saturating_sub(1)))
        } else {
            (*last).to_string()
        }
    } else {
        result
    }
}

pub fn visible_height(area: Rect) -> usize {
    area.height.saturating_sub(2) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn abbreviate_multibyte_path_at_tiny_width() {
        let result = abbreviate_path(Path::new("/日本語/ファイル"), 4);
        assert_eq!(result, "…ル");
    }

    #[test]
    fn abbreviate_path_handles_zero_width() {
        let result = abbreviate_path(Path::new("/long/path"), 0);
        assert_eq!(result, "…");
    }
}
