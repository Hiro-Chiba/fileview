//! Main event loop for the application

use std::io::Stdout;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, MouseEventKind};
use ratatui::prelude::*;

use crate::action::file as file_ops;
use crate::ai_activity::{follow, ActivityWatcher, SessionInfo, SessionRegistry};
use crate::app::{Config, PreviewState};
use crate::core::{AppState, FocusTarget, TabManager, ViewMode};
use crate::handler::{
    action::{
        display::reveal_path_in_tree, get_target_directory, handle_action, reload_tree,
        update_bulk_rename_buffer, ActionContext, ActionResult, EntrySnapshot,
    },
    key::{handle_key_event, update_input_buffer, KeyAction},
    mouse::{handle_mouse_event, BufferedInput, ClickDetector, MouseAction, PathBuffer},
};
use crate::plugin::{PluginAction, PluginEvent, PluginManager};
use crate::render::{fuzzy_match_incremental, visible_height, FuzzyMatch, FuzzyState, Picker};
use crate::tree::TreeNavigator;
use crate::watcher::FileWatcher;

use super::render::{render_frame, RenderContext};

pub struct AppResult {
    pub exit_code: i32,
    pub choosedir_path: Option<PathBuf>,
}

/// Act on buffered input as either a file drop or the keys it started with.
fn flush_path_buffer(
    path_buffer: &mut PathBuffer,
    focused_path: Option<&PathBuf>,
    navigator: &mut TreeNavigator,
    state: &mut AppState,
) -> anyhow::Result<()> {
    match path_buffer.take_input() {
        BufferedInput::Drop(paths) => {
            let root = state.root.clone();
            handle_file_drop(&paths, focused_path, &root, navigator, state)?;
        }
        BufferedInput::Keys(keys) => {
            if let Some(rest) = keys.strip_prefix('/') {
                state.mode = ViewMode::Search {
                    query: rest.to_string(),
                };
            } else if keys == "'" {
                state.mode = ViewMode::BookmarkJump;
            }
        }
    }
    Ok(())
}

/// Whether the event is the person using fileview, as opposed to the terminal
/// reporting a pointer that passes by or a new size.
fn is_use(event: &Event) -> bool {
    match event {
        Event::Key(_) | Event::Paste(_) => true,
        Event::Mouse(mouse) => mouse.kind != MouseEventKind::Moved,
        _ => false,
    }
}

fn focus_is_on(navigator: &mut TreeNavigator, state: &AppState, path: &Path) -> bool {
    navigator.ensure_cache();
    navigator
        .visible_entries()
        .get(state.focus_index)
        .is_some_and(|entry| entry.path == path)
}

/// Keep the focus on `path`, and its row on the same line of the screen, after
/// files above it were added or removed.
fn keep_focus(navigator: &mut TreeNavigator, state: &mut AppState, path: &Path) {
    navigator.ensure_cache();
    let filter = state.filter_pattern.as_deref();
    let position = navigator
        .visible_entries()
        .iter()
        .filter(|entry| {
            entry.is_dir
                || filter.is_none_or(|pattern| {
                    crate::handler::action::matches_filter(&entry.name, pattern)
                })
        })
        .position(|entry| entry.path == path);
    if let Some(index) = position {
        state.viewport_top = (state.viewport_top + index).saturating_sub(state.focus_index);
        state.focus_index = index;
    }
}

/// Copy dropped files into the target directory.
/// Returns the number of files successfully processed.
fn handle_file_drop(
    paths: &[PathBuf],
    focused_path: Option<&PathBuf>,
    root: &Path,
    navigator: &mut TreeNavigator,
    state: &mut AppState,
) -> anyhow::Result<usize> {
    if paths.is_empty() {
        return Ok(0);
    }

    if state.stdin_mode {
        state.set_message("File operations disabled in stdin mode");
        return Ok(0);
    }

    let dest = get_target_directory(focused_path, root);
    let mut success_count = 0;
    let mut fail_count = 0;
    for src in paths {
        match file_ops::copy_to(src, &dest) {
            Ok(_) => success_count += 1,
            Err(_) => fail_count += 1,
        }
    }
    reload_tree(navigator, state)?;

    let message = if fail_count == 0 {
        format!("Dropped {} file(s)", success_count)
    } else {
        format!("Dropped {} file(s), {} failed", success_count, fail_count)
    };
    state.set_message(message);
    Ok(success_count)
}

fn save_active_tab(tab_manager: &mut TabManager, navigator: &TreeNavigator, state: &AppState) {
    let tab = tab_manager.active_mut();
    tab.navigator = navigator.clone();
    tab.focus_index = state.focus_index;
    tab.viewport_top = state.viewport_top;
    tab.selected_paths = state.selected_paths.clone();
    tab.mode = state.mode.clone();
    tab.focus_target = state.focus_target;
    tab.show_hidden = state.show_hidden;
    tab.bookmarks = state.bookmarks.clone();
    tab.filter_pattern = state.filter_pattern.clone();
    tab.sort_mode = state.sort_mode;
}

fn restore_active_tab(
    tab_manager: &TabManager,
    navigator: &mut TreeNavigator,
    state: &mut AppState,
) {
    let tab = tab_manager.active();
    *navigator = tab.navigator.clone();
    state.root = tab.root.clone();
    state.focus_index = tab.focus_index;
    state.viewport_top = tab.viewport_top;
    state.selected_paths = tab.selected_paths.clone();
    state.mode = tab.mode.clone();
    state.focus_target = tab.focus_target;
    state.show_hidden = tab.show_hidden;
    state.bookmarks = tab.bookmarks.clone();
    state.filter_pattern = tab.filter_pattern.clone();
    state.sort_mode = tab.sort_mode;
}

pub fn run_app(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    config: Config,
    image_picker: &mut Option<Picker>,
) -> anyhow::Result<AppResult> {
    let mut state = AppState::new(config.root.clone());
    state.pick_mode = config.pick_mode;
    state.select_mode = config.select_mode;
    state.multi_select = config.multi_select;
    if let Some(model) = config.budget_default_model {
        state.budget_model = model;
    }

    // Resolve --diff scope. Errors are surfaced to the status bar but never
    // fatal: the user can keep using the tree as a normal browser.
    if let Some(scope) = config.diff_scope.clone() {
        match crate::git::compute_diff_range(&config.root, scope.as_deref()) {
            Ok(range) => {
                let count = range.file_count();
                let label = match &range.revspec {
                    Some(r) => format!("range {}", r),
                    None => "working tree".to_string(),
                };
                state.set_message(format!("Diff scope: {} ({} files)", label, count));
                state.diff_range = Some(range);
            }
            Err(e) => {
                state.set_message(format!("Diff scope unavailable: {}", e));
            }
        }
    }

    // Kick off a one-shot repo fingerprint detection on a background thread.
    // The result is shown in the status bar once it lands; we never block
    // the UI on it. Skip in stdin mode since the "repo" concept doesn't
    // apply when paths come from a pipe.
    let fingerprint_rx: Option<mpsc::Receiver<crate::integrate::Fingerprint>> =
        if config.stdin_paths.is_some() {
            None
        } else {
            let (tx, rx) = mpsc::channel();
            let root_for_fp = config.root.clone();
            thread::Builder::new()
                .name("fv-fingerprint".into())
                .spawn(move || {
                    let fp =
                        crate::integrate::detect_fingerprint(&root_for_fp, Duration::from_secs(2));
                    let _ = tx.send(fp);
                })
                .ok();
            Some(rx)
        };
    let mut fingerprint_shown = false;

    state.show_hidden = config.show_hidden;
    if let Some(icons) = config.icons_enabled {
        state.icons_enabled = icons;
    } else {
        let env_icons = std::env::var("FILEVIEW_ICONS")
            .map(|v| v != "0" && v.to_lowercase() != "false")
            .ok();
        state.icons_enabled = env_icons.unwrap_or(config.icons_from_config);
    }

    let mut navigator = if let Some(paths) = config.stdin_paths.clone() {
        state.stdin_mode = true;
        TreeNavigator::from_paths(&config.root, paths, state.show_hidden)?
    } else {
        TreeNavigator::new(&config.root, state.show_hidden)?
    };
    // Reuse the initial navigator so startup scans the root only once.
    let mut tab_manager =
        TabManager::with_navigator(config.root.clone(), state.show_hidden, navigator.clone());
    let mut click_detector = ClickDetector::new();
    let mut path_buffer = PathBuffer::new();

    let action_context = ActionContext {
        callback: config.callback.clone(),
        output_format: config.output_format,
    };

    let mut preview = PreviewState::new();

    let mut fuzzy_paths: Vec<PathBuf> = Vec::new();
    let mut fuzzy_results: Vec<FuzzyMatch> = Vec::new();
    let mut fuzzy_state = FuzzyState::new();
    let mut workspace: Option<crate::workspace::WorkspaceEngine> = None;
    let mut workspace_root = PathBuf::new();
    let mut workspace_query: Option<(String, bool)> = None;
    let mut workspace_request = 0;
    let mut content_search: Option<crate::workspace::content_service::ContentSearch> = None;
    let mut content_hits: Vec<crate::workspace::content::ContentHit> = Vec::new();
    let mut content_request = 0;

    // Lazy initialization: defer Git detection until after the first frame
    // to improve perceived startup time (first frame renders faster)
    let mut skip_git_init_once = true;

    let mut file_watcher = if !state.stdin_mode {
        match FileWatcher::new(&config.root) {
            Ok(watcher) => {
                state.watch_enabled = true;
                Some(watcher)
            }
            Err(_) => {
                // Watcher initialization failed, continue without watching
                None
            }
        }
    } else {
        None
    };

    // Register this process with the AI activity session registry so the MCP
    // server can deliver tool-call events here. Failures are non-fatal but are
    // surfaced to the status bar so the user isn't left wondering why
    // `--follow-ai` does nothing.
    let ai_session: Option<SessionInfo> = SessionRegistry::new()
        .and_then(|r| r.register_current(&config.root))
        .ok();
    let ai_watcher = ai_session
        .as_ref()
        .and_then(|s| ActivityWatcher::start(s.activity_log.clone()).ok());
    if config.follow_ai || follow::saved() {
        if ai_watcher.is_some() {
            state.ai_activity.follow.set(true);
            state.preview_visible = true;
            state.set_message("Following the AI (Alt+A to stop)");
        } else {
            state.set_message("AI follow requested but activity registry unavailable");
        }
    }

    // Git status polling timer (configurable, default 5 seconds)
    let mut last_git_poll = Instant::now();
    let git_poll_interval = config.git_poll_interval;

    let mut plugin_manager = PluginManager::new().ok();
    if let Some(ref mut pm) = plugin_manager {
        // Load plugins from ~/.config/fileview/plugins/init.lua
        if let Err(e) = pm.load_plugins() {
            state.set_message(format!("Plugin error: {}", e));
        } else {
            let selected: Vec<PathBuf> = state.selected_paths.iter().cloned().collect();
            pm.update_context(None, config.root.clone(), selected);

            let _ = pm.fire_event(PluginEvent::Start, None);

            for msg in pm.take_notifications() {
                state.set_message(msg);
            }
        }
    }

    let mut prev_focused_path: Option<PathBuf> = None;
    let mut prev_root = config.root.clone();
    let mut prev_selection_count = state.selected_paths.len();

    // Dirty-frame rendering: only redraw when state changes
    let mut needs_redraw = true; // first frame always renders
    let mut snapshots: Vec<EntrySnapshot> = Vec::new();
    let mut focused_path: Option<PathBuf> = None;
    // The person pressed a key or clicked since the last frame.
    let mut used = false;

    loop {
        // The index and matcher run off the UI thread. A changed root drops the
        // previous engine, and request IDs prevent late results replacing input.
        if !state.stdin_mode {
            if workspace_root != state.root {
                workspace = None;
                if let Some(search) = &content_search {
                    search.cancel();
                }
                content_hits.clear();
                workspace_root = state.root.clone();
                workspace_query = None;
                fuzzy_results.clear();
            }
            if let ViewMode::FuzzyFinder { query, .. } = &state.mode {
                let key = (query.clone(), state.show_hidden);
                if workspace_query.as_ref() != Some(&key) {
                    workspace_query = Some(key);
                    fuzzy_results.clear();
                    content_hits.clear();
                    if let Some(search) = &content_search {
                        search.cancel();
                    }
                    if let Some(engine) = &workspace {
                        engine.cancel_search();
                    }
                    needs_redraw = true;
                    let query = &workspace_query.as_ref().unwrap().0;
                    if let Some(literal) = query.strip_prefix("text:") {
                        if literal.is_empty() {
                            state.set_message("Type text after text: to search file contents");
                        } else {
                            let search = content_search.get_or_insert_with(
                                crate::workspace::content_service::ContentSearch::new,
                            );
                            content_request = search.request(
                                state.root.clone(),
                                literal.to_owned(),
                                state.show_hidden,
                            );
                            state.set_message("Searching contents…");
                        }
                    } else {
                        if workspace.is_none() {
                            match crate::workspace::WorkspaceEngine::new(&state.root) {
                                Ok(engine) => workspace = Some(engine),
                                Err(error) => state.set_message(format!("Workspace: {error}")),
                            }
                        }
                        if let Some(engine) = &workspace {
                            workspace_request = engine.request_search(
                                &workspace_query.as_ref().unwrap().0,
                                state.show_hidden,
                                15,
                            );
                            if !engine.status().ready {
                                state.set_message("Indexing workspace…");
                            }
                        }
                    }
                }
                if workspace_query
                    .as_ref()
                    .is_some_and(|(query, _)| query.starts_with("text:"))
                {
                    if let Some(response) = content_search.as_ref().and_then(|search| search.poll())
                    {
                        if response.id == content_request {
                            content_hits = response.hits;
                            fuzzy_results = content_hits
                                .iter()
                                .map(|hit| FuzzyMatch {
                                    path: hit.path.clone(),
                                    display: format!(
                                        "{}:{}  {}",
                                        hit.path
                                            .strip_prefix(&state.root)
                                            .unwrap_or(&hit.path)
                                            .display(),
                                        hit.line_number,
                                        hit.snippet
                                    ),
                                    score: 0,
                                    indices: Vec::new(),
                                })
                                .collect();
                            if let Some(error) = response.error {
                                state.set_message(error);
                            } else if response.done {
                                state
                                    .set_message(format!("{} content matches", content_hits.len()));
                            }
                            if let ViewMode::FuzzyFinder { selected, .. } = &mut state.mode {
                                *selected = (*selected).min(fuzzy_results.len().saturating_sub(1));
                            }
                            needs_redraw = true;
                        }
                    }
                } else if let Some(engine) = &workspace {
                    if let Some(response) = engine.poll_search() {
                        if response.request_id == workspace_request {
                            if let Some(error) = response.error.or(response.status.error.clone()) {
                                fuzzy_results.clear();
                                state.set_message(format!("Workspace: {error}"));
                            } else {
                                fuzzy_results = response
                                    .matches
                                    .into_iter()
                                    .map(|m| FuzzyMatch {
                                        path: m.path,
                                        display: m.display,
                                        score: m.score,
                                        indices: m.indices,
                                    })
                                    .collect();
                                if response.status.refreshing {
                                    state.set_message("Refreshing search…");
                                } else if !response.status.ready {
                                    state.set_message("Indexing workspace…");
                                } else if response.incomplete {
                                    state.set_message(crate::workspace::INCOMPLETE);
                                } else {
                                    state.set_message(format!(
                                        "Workspace: {} indexed entries",
                                        response.status.entries
                                    ));
                                }
                            }
                            if let ViewMode::FuzzyFinder { selected, .. } = &mut state.mode {
                                *selected = (*selected).min(fuzzy_results.len().saturating_sub(1));
                            }
                            needs_redraw = true;
                        }
                    }
                }
            } else if workspace_query.take().is_some() {
                if let Some(search) = &content_search {
                    search.cancel();
                }
                content_hits.clear();
                if let Some(engine) = &workspace {
                    engine.cancel_search();
                }
            }
        }
        // Initialize git status after the first frame is rendered.
        // On the first iteration, we skip to render the UI immediately.
        // On the second iteration, we detect Git status.
        if skip_git_init_once {
            skip_git_init_once = false;
        } else if state.init_git_status() && state.git_status.is_some() {
            needs_redraw = true;
        }

        let frame_needs_redraw = needs_redraw;
        needs_redraw = false;

        if frame_needs_redraw {
            navigator.ensure_cache();
            let all_entries = navigator.visible_entries();
            let entries: Vec<_> = if let Some(ref pattern) = state.filter_pattern {
                all_entries
                    .iter()
                    .filter(|e| {
                        // Always show directories for navigation
                        e.is_dir || crate::handler::action::matches_filter(&e.name, pattern)
                    })
                    .collect()
            } else {
                all_entries.iter().collect()
            };
            let total_entries = entries.len();
            snapshots = entries
                .iter()
                .map(|e| EntrySnapshot {
                    path: e.path.clone(),
                    name: e.name.clone(),
                    is_dir: e.is_dir,
                    depth: e.depth,
                })
                .collect();

            if state.focus_index >= total_entries && total_entries > 0 {
                state.focus_index = total_entries - 1;
            }

            focused_path = snapshots.get(state.focus_index).map(|e| e.path.clone());
            if std::mem::take(&mut used) {
                if let Some(path) = &focused_path {
                    state.ai_activity.mark_seen(path);
                }
            }

            // Update preview if needed (side panel or fullscreen mode)
            let needs_preview =
                state.preview_visible || matches!(state.mode, ViewMode::Preview { .. });
            if needs_preview {
                preview.update_with_custom(
                    focused_path.as_ref(),
                    image_picker,
                    &mut state,
                    &config.preview_custom.custom,
                );
            }

            let term_size = terminal.size()?;
            let tree_height = if state.preview_visible {
                term_size.width / 2
            } else {
                term_size.width
            };
            // Account for status bar (3 lines)
            let vis_height = visible_height(ratatui::layout::Rect {
                x: 0,
                y: 0,
                width: tree_height,
                height: term_size.height.saturating_sub(3),
            });
            state.adjust_viewport(vis_height);

            let render_context = RenderContext {
                state: &state,
                entries,
                focused_path: focused_path.as_ref(),
                preview: &mut preview,
                fuzzy_results: &fuzzy_results,
                image_picker,
                tab_manager: Some(&tab_manager),
            };
            terminal.draw(|frame| render_frame(frame, render_context))?;
        } // end if frame_needs_redraw

        // Sync watcher with expanded directories (only when dirty)
        if let Some(ref mut watcher) = file_watcher {
            if navigator.is_watcher_dirty() {
                let expanded = navigator.expanded_paths();
                watcher.sync_with_expanded(&expanded);
                navigator.clear_watcher_dirty();
            }
        }

        if let Some(ref watcher) = file_watcher {
            if watcher.poll() {
                reload_tree(&mut navigator, &mut state)?;
                if let Some(path) = &focused_path {
                    keep_focus(&mut navigator, &mut state, path);
                }
                preview.refresh();
                crate::render::invalidate_file_info_cache();
                last_git_poll = Instant::now();
                needs_redraw = true;
            }
        }

        if let Some(watcher) = ai_watcher.as_ref() {
            let now = Instant::now();
            for event in watcher.drain() {
                state.ai_activity.record(event, now);
            }
            // Never move the view under a text input, a popup, or a filter.
            let may_move = matches!(state.mode, ViewMode::Browse | ViewMode::Preview { .. })
                && state.filter_pattern.is_none();
            if may_move {
                if let Some(target) = state.ai_activity.follow.next(now) {
                    // The tree and the Git status may be older than the edit.
                    reload_tree(&mut navigator, &mut state)?;
                    last_git_poll = now;
                    if target.starts_with(&state.root)
                        && reveal_path_in_tree(&mut navigator, &mut state, &target).is_ok()
                        && focus_is_on(&mut navigator, &state, &target)
                    {
                        state.ai_activity.follow.moved(target, now);
                        preview.switch();
                    } else {
                        state.ai_activity.follow.skip();
                        // The reload may have added files above the focus.
                        if let Some(path) = &focused_path {
                            keep_focus(&mut navigator, &mut state, path);
                        }
                    }
                    needs_redraw = true;
                }
            }
            if state.ai_activity.refresh_line(now) {
                needs_redraw = true;
            }
        }

        // Surface the repo fingerprint once the background thread is done.
        // We only fire it once per session, and only when there is no other
        // user-facing message that would be clobbered by it.
        if !fingerprint_shown {
            if let Some(rx) = fingerprint_rx.as_ref() {
                if let Ok(fp) = rx.try_recv() {
                    fingerprint_shown = true;
                    if state.message.is_none() {
                        state.set_message(fp.describe());
                        needs_redraw = true;
                    }
                }
            } else {
                fingerprint_shown = true;
            }
        }

        // Sync the budget bar's marked-token cache with the current
        // selection set. Bulk operations (Select All, Invert, etc.) mutate
        // selected_paths directly, so we reconcile here rather than wiring
        // every action handler. Then drain any worker results that arrived
        // since the last frame.
        let sync_added = {
            let before = state.marked_token_cache.len();
            state.sync_budget_cache();
            state.marked_token_cache.len() != before
        };
        let drained = state.drain_budget_results();
        if sync_added || drained > 0 {
            needs_redraw = true;
        }

        if last_git_poll.elapsed() >= git_poll_interval {
            if state.refresh_git_status() {
                needs_redraw = true;
            }
            last_git_poll = Instant::now();
        }

        if preview.poll_preview_result(image_picker, &mut state) {
            if state.ai_activity.follow.is_active(Instant::now()) {
                let height = crossterm::terminal::size().map_or(24, |(_, rows)| rows);
                preview.scroll_to_change(usize::from(height.saturating_sub(2)));
            }
            needs_redraw = true;
        }

        // Check drop buffer timeout (for file drop detection via rapid key input)
        if path_buffer.is_ready() {
            needs_redraw = true;
            flush_path_buffer(
                &mut path_buffer,
                focused_path.as_ref(),
                &mut navigator,
                &mut state,
            )?;
        }

        // Handle events (60ms timeout balances responsiveness and CPU usage)
        let poll_ms = if matches!(state.mode, ViewMode::FuzzyFinder { .. }) {
            16
        } else {
            60
        };
        // Crossterm rounds the remaining time down to whole milliseconds, so a
        // timeout of exactly 60 ms waits for 59 and then spins for the last one,
        // which made up nearly all CPU use while idle.
        let poll_timeout = Duration::from_millis(poll_ms) + Duration::from_micros(100);
        if event::poll(poll_timeout)? {
            needs_redraw = true;
            let event = event::read()?;
            let follows = state.ai_activity.follow.is_on();
            if is_use(&event) {
                state.ai_activity.follow.pause(Instant::now());
                used = true;
            }
            match event {
                Event::Key(key) => {
                    // A slow key means the buffered characters were typed, so
                    // apply them before this key, which may then start a search.
                    if !path_buffer.is_empty() && path_buffer.is_stale() {
                        flush_path_buffer(
                            &mut path_buffer,
                            focused_path.as_ref(),
                            &mut navigator,
                            &mut state,
                        )?;
                    }

                    // Handle input buffer updates first
                    if let ViewMode::Input {
                        purpose,
                        buffer,
                        cursor,
                    } = &state.mode
                    {
                        if let Some((new_buf, new_cur)) = update_input_buffer(key, buffer, *cursor)
                        {
                            state.mode = ViewMode::Input {
                                purpose: purpose.clone(),
                                buffer: new_buf,
                                cursor: new_cur,
                            };
                            continue;
                        }
                    }

                    if let ViewMode::Search { query } = &state.mode {
                        if let Some((new_buf, _)) =
                            update_input_buffer(key, query, query.chars().count())
                        {
                            state.mode = ViewMode::Search { query: new_buf };
                            continue;
                        }
                    }

                    if let ViewMode::FuzzyFinder { query, .. } = &state.mode {
                        if let Some((new_buf, _)) =
                            update_input_buffer(key, query, query.chars().count())
                        {
                            // Refresh results when query changes (incremental narrowing)
                            if state.stdin_mode {
                                fuzzy_results = fuzzy_match_incremental(
                                    &new_buf,
                                    &fuzzy_paths,
                                    &state.root,
                                    &mut fuzzy_state,
                                );
                            } else {
                                fuzzy_results.clear();
                            }
                            state.mode = ViewMode::FuzzyFinder {
                                query: new_buf,
                                selected: 0,
                            };
                            continue;
                        }
                    }

                    if let ViewMode::Filter { query } = &state.mode {
                        if let Some((new_buf, _)) =
                            update_input_buffer(key, query, query.chars().count())
                        {
                            state.mode = ViewMode::Filter { query: new_buf };
                            continue;
                        }
                    }

                    if matches!(state.mode, ViewMode::BulkRename { .. })
                        && update_bulk_rename_buffer(key, &mut state)
                    {
                        continue;
                    }

                    // Buffer characters for potential file drop detection (Ghostty, etc.)
                    // Only in Browse mode to avoid interfering with text input
                    if matches!(state.mode, ViewMode::Browse) {
                        if let crossterm::event::KeyCode::Char(c) = key.code {
                            // Start buffering on path-like characters. A
                            // backslash is left out so `\` opens the TODO list.
                            // Only Unix terminals send drops as keystrokes, and
                            // their paths never start with one.
                            if matches!(c, '/' | '\'' | '"') {
                                path_buffer.push(c);
                                continue;
                            }

                            if !path_buffer.is_empty() {
                                path_buffer.push(c);
                                continue;
                            }
                        }
                    }

                    let mut action = handle_key_event(&state, key);

                    match &action {
                        KeyAction::NewTab => {
                            let current_dir = focused_path
                                .as_ref()
                                .and_then(|p| {
                                    if p.is_dir() {
                                        Some(p.clone())
                                    } else {
                                        p.parent().map(|p| p.to_path_buf())
                                    }
                                })
                                .unwrap_or_else(|| state.root.clone());

                            save_active_tab(&mut tab_manager, &navigator, &state);
                            match tab_manager.new_tab(current_dir, state.show_hidden) {
                                Ok(()) => {
                                    restore_active_tab(&tab_manager, &mut navigator, &mut state);
                                    state.set_message(format!(
                                        "Tab {}: {}",
                                        tab_manager.len(),
                                        tab_manager.active().name
                                    ));
                                }
                                Err(e) => {
                                    state.set_message(format!("Failed to create tab: {}", e));
                                }
                            }
                            continue;
                        }
                        KeyAction::CloseTab => {
                            if tab_manager.len() > 1 {
                                save_active_tab(&mut tab_manager, &navigator, &state);

                                if tab_manager.close_tab() {
                                    restore_active_tab(&tab_manager, &mut navigator, &mut state);
                                    state.set_message(format!(
                                        "Closed tab, {} remaining",
                                        tab_manager.len()
                                    ));
                                }
                            } else {
                                state.set_message("Cannot close last tab");
                            }
                            continue;
                        }
                        KeyAction::NextTab => {
                            if tab_manager.len() > 1 {
                                save_active_tab(&mut tab_manager, &navigator, &state);
                                tab_manager.next_tab();
                                restore_active_tab(&tab_manager, &mut navigator, &mut state);
                            }
                            continue;
                        }
                        KeyAction::PrevTab => {
                            if tab_manager.len() > 1 {
                                save_active_tab(&mut tab_manager, &navigator, &state);
                                tab_manager.prev_tab();
                                restore_active_tab(&tab_manager, &mut navigator, &mut state);
                            }
                            continue;
                        }
                        _ => {}
                    }

                    if matches!(action, KeyAction::OpenFuzzyFinder) {
                        fuzzy_results.clear();
                        workspace_query = None;
                        if state.stdin_mode {
                            fuzzy_paths = navigator.collect_all_paths();
                            fuzzy_state.reset();
                            fuzzy_results = fuzzy_match_incremental(
                                "",
                                &fuzzy_paths,
                                &state.root,
                                &mut fuzzy_state,
                            );
                        }
                    }

                    let mut content_jump = None;
                    // Fill in actual path for FuzzyConfirm
                    if matches!(action, KeyAction::FuzzyConfirm { .. }) {
                        if let ViewMode::FuzzyFinder { selected, .. } = &state.mode {
                            let actual_selected =
                                (*selected).min(fuzzy_results.len().saturating_sub(1));
                            if let Some(result) = fuzzy_results.get(actual_selected) {
                                content_jump = content_hits.get(actual_selected).cloned();
                                action = KeyAction::FuzzyConfirm {
                                    path: result.path.clone(),
                                };
                            } else {
                                action = KeyAction::None;
                            }
                        }
                    }

                    if matches!(action, KeyAction::Refresh) {
                        if let Some(engine) = &workspace {
                            engine.refresh();
                        }
                        preview.invalidate();
                        crate::render::invalidate_file_info_cache();
                    }

                    if preview.handle_text_navigation(&action, &mut state) {
                        action = KeyAction::None;
                    }
                    match handle_action(
                        action,
                        &mut state,
                        &mut navigator,
                        &focused_path,
                        &snapshots,
                        &action_context,
                        &mut preview.text,
                        &mut preview.hex,
                        &mut preview.archive,
                        &mut preview.pdf,
                        &mut preview.diff,
                        &mut preview.custom,
                        image_picker,
                    )? {
                        ActionResult::Continue => {
                            let on = state.ai_activity.follow.is_on();
                            if on != follows && follow::save(on).is_err() {
                                state.set_message("Could not save the choice for next time");
                            }
                        }
                        ActionResult::Quit(code) => {
                            if let Some(ref mut pm) = plugin_manager {
                                let _ = pm.fire_event(PluginEvent::BeforeQuit, None);
                            }
                            return Ok(AppResult {
                                exit_code: code,
                                choosedir_path: state.choosedir_path.clone(),
                            });
                        }
                    }

                    if let ViewMode::FuzzyFinder { selected, .. } = &mut state.mode {
                        if fuzzy_results.is_empty() {
                            *selected = 0;
                        } else {
                            *selected = (*selected).min(fuzzy_results.len() - 1);
                        }
                    }

                    if let Some(target) = state.fuzzy_jump_target.take() {
                        // A workspace result can be outside the current tree filter.
                        // Tree focus indices must use the same unfiltered entries below.
                        state.filter_pattern = None;
                        if let Err(e) = navigator.reveal_path(&target) {
                            state.set_message(format!("Failed: reveal path - {}", e));
                        } else {
                            navigator.ensure_cache();
                            let entries = navigator.visible_entries();
                            if let Some(idx) = entries.iter().position(|e| e.path == target) {
                                state.focus_index = idx;
                                if let Some(hit) = content_jump.take() {
                                    let anchor = crate::render::preview::window::TextAnchor {
                                        line_number: hit.line_number,
                                        byte_offset: hit.line_start,
                                        stamp: hit.stamp,
                                    };
                                    preview.open_content_match(
                                        hit.path,
                                        anchor,
                                        hit.match_offset,
                                        &mut state,
                                    );
                                    state.preview_visible = true;
                                    state.set_focus(FocusTarget::Preview);
                                }
                            }
                        }
                    }
                }
                Event::Mouse(mouse) => {
                    let tree_top = 0; // Assuming tree starts at row 0
                    let action = handle_mouse_event(mouse, &mut click_detector, tree_top);

                    let preview_boundary = if state.preview_visible {
                        crossterm::terminal::size()
                            .map(|(w, _)| w / 2)
                            .unwrap_or(u16::MAX)
                    } else {
                        u16::MAX // No preview, all clicks go to tree
                    };

                    match action {
                        MouseAction::Click { row, col } => {
                            if state.preview_visible {
                                if col >= preview_boundary {
                                    state.set_focus(FocusTarget::Preview);
                                } else {
                                    state.set_focus(FocusTarget::Tree);
                                    // Only update file selection when clicking on tree
                                    let idx = state.viewport_top + row as usize;
                                    if idx < snapshots.len() {
                                        state.focus_index = idx;
                                    }
                                }
                            } else {
                                let idx = state.viewport_top + row as usize;
                                if idx < snapshots.len() {
                                    state.focus_index = idx;
                                }
                            }
                        }
                        MouseAction::DoubleClick { row, col } => {
                            if col < preview_boundary {
                                state.set_focus(FocusTarget::Tree);
                                let idx = state.viewport_top + row as usize;
                                if idx < snapshots.len() {
                                    state.focus_index = idx;
                                    if let Some(entry) = snapshots.get(idx) {
                                        if entry.is_dir {
                                            let _ = navigator.toggle_expand(&entry.path);
                                        }
                                    }
                                }
                            }
                        }
                        MouseAction::ScrollUp { amount, col } => {
                            if state.preview_visible && col >= preview_boundary {
                                // Scroll preview (text, hex, or archive)
                                for _ in 0..amount.min(100) {
                                    if !preview.handle_text_navigation(
                                        &KeyAction::PreviewScrollUp,
                                        &mut state,
                                    ) {
                                        if let Some(tp) = &mut preview.text {
                                            tp.scroll = tp.scroll.saturating_sub(1);
                                        }
                                    }
                                }
                                if let Some(ref mut hp) = preview.hex {
                                    hp.scroll = hp.scroll.saturating_sub(amount);
                                }
                                if let Some(ref mut ap) = preview.archive {
                                    ap.scroll = ap.scroll.saturating_sub(amount);
                                }
                            } else {
                                state.focus_index = state.focus_index.saturating_sub(amount);
                            }
                        }
                        MouseAction::ScrollDown { amount, col } => {
                            if state.preview_visible && col >= preview_boundary {
                                // Scroll preview (text, hex, or archive)
                                for _ in 0..amount.min(100) {
                                    if !preview.handle_text_navigation(
                                        &KeyAction::PreviewScrollDown,
                                        &mut state,
                                    ) {
                                        if let Some(tp) = &mut preview.text {
                                            tp.scroll = tp
                                                .scroll
                                                .saturating_add(1)
                                                .min(tp.lines.len().saturating_sub(1));
                                        }
                                    }
                                }
                                if let Some(ref mut hp) = preview.hex {
                                    hp.scroll += amount;
                                }
                                if let Some(ref mut ap) = preview.archive {
                                    ap.scroll += amount;
                                }
                            } else {
                                state.focus_index = (state.focus_index + amount)
                                    .min(snapshots.len().saturating_sub(1));
                            }
                        }
                        MouseAction::FileDrop { paths } => {
                            let root = state.root.clone();
                            handle_file_drop(
                                &paths,
                                focused_path.as_ref(),
                                &root,
                                &mut navigator,
                                &mut state,
                            )?;
                        }
                        MouseAction::None => {}
                    }
                }
                Event::Paste(text) => {
                    // Handle terminal paste - might be file drop
                    for c in text.chars() {
                        path_buffer.push(c);
                    }
                    let paths = path_buffer.take_paths();
                    if !paths.is_empty() {
                        let root = state.root.clone();
                        handle_file_drop(
                            &paths,
                            focused_path.as_ref(),
                            &root,
                            &mut navigator,
                            &mut state,
                        )?;
                    }
                    path_buffer.clear();
                }
                Event::Resize(..) => {
                    // Terminal resized - redraw is already flagged
                }
                _ => {}
            }
        }

        // Only process plugin events when we have fresh snapshots to avoid
        // spurious FileSelected events from stale focused_path values.
        if frame_needs_redraw {
            if let Some(ref mut pm) = plugin_manager {
                let selected: Vec<PathBuf> = state.selected_paths.iter().cloned().collect();
                pm.update_context(focused_path.clone(), state.root.clone(), selected);

                if focused_path != prev_focused_path {
                    if let Some(ref path) = focused_path {
                        let _ =
                            pm.fire_event(PluginEvent::FileSelected, Some(&path.to_string_lossy()));
                    }
                    prev_focused_path = focused_path.clone();
                }

                if state.root != prev_root {
                    let _ = pm.fire_event(
                        PluginEvent::DirectoryChanged,
                        Some(&state.root.to_string_lossy()),
                    );
                    prev_root = state.root.clone();
                }

                if state.selected_paths.len() != prev_selection_count {
                    let _ = pm.fire_event(PluginEvent::SelectionChanged, None);
                    prev_selection_count = state.selected_paths.len();
                }

                for msg in pm.take_notifications() {
                    state.set_message(msg);
                }

                for action in pm.take_actions() {
                    match action {
                        PluginAction::Navigate(path) => {
                            if path.is_dir() {
                                match TreeNavigator::new(&path, state.show_hidden) {
                                    Ok(new_nav) => {
                                        navigator = new_nav;
                                        state.root = path;
                                        state.focus_index = 0;
                                        state.viewport_top = 0;
                                    }
                                    Err(e) => {
                                        state.set_message(format!("Navigate failed: {}", e));
                                    }
                                }
                            }
                        }
                        PluginAction::Select(path) => {
                            state.selected_paths.insert(path);
                        }
                        PluginAction::Deselect(path) => {
                            state.selected_paths.remove(&path);
                        }
                        PluginAction::ClearSelection => {
                            state.selected_paths.clear();
                        }
                        PluginAction::Refresh => {
                            let _ = reload_tree(&mut navigator, &mut state);
                            preview.invalidate();
                            crate::render::invalidate_file_info_cache();
                        }
                        PluginAction::SetClipboard(text) => {
                            #[cfg(feature = "clipboard")]
                            {
                                if let Ok(mut clipboard) = arboard::Clipboard::new() {
                                    let _ = clipboard.set_text(&text);
                                }
                            }
                            #[cfg(not(feature = "clipboard"))]
                            {
                                let _ = text;
                            }
                        }
                        PluginAction::Focus(path) => {
                            if let Err(e) = navigator.reveal_path(&path) {
                                state.set_message(format!("Focus failed: {}", e));
                            } else {
                                navigator.ensure_cache();
                                let entries = navigator.visible_entries();
                                if let Some(idx) = entries.iter().position(|e| e.path == path) {
                                    state.focus_index = idx;
                                }
                            }
                        }
                    }
                }
            }
        } // end if frame_needs_redraw (plugin events)

        if state.should_quit {
            if let Some(ref mut pm) = plugin_manager {
                let _ = pm.fire_event(PluginEvent::BeforeQuit, None);
            }
            // Unregister this AI activity session so stale dirs don't linger.
            if let (Ok(registry), Some(session)) = (SessionRegistry::new(), ai_session.as_ref()) {
                registry.unregister(session);
            }
            drop(ai_watcher);
            return Ok(AppResult {
                exit_code: crate::integrate::exit_code::SUCCESS,
                choosedir_path: state.choosedir_path.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn tab_switch_restores_saved_state() {
        let temp = tempdir().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let mut navigator = TreeNavigator::new(&first, false).unwrap();
        let mut tabs = TabManager::with_navigator(first.clone(), false, navigator.clone());
        let mut state = AppState::new(first.clone());
        state.focus_index = 3;
        state.viewport_top = 2;
        state.selected_paths.insert(first.join("selected.txt"));
        state.filter_pattern = Some("*.rs".to_string());

        save_active_tab(&mut tabs, &navigator, &state);
        tabs.new_tab(second.clone(), false).unwrap();
        restore_active_tab(&tabs, &mut navigator, &mut state);
        assert_eq!(state.root, second);
        assert_eq!(state.focus_index, 0);

        tabs.prev_tab();
        restore_active_tab(&tabs, &mut navigator, &mut state);
        assert_eq!(state.root, first);
        assert_eq!(state.focus_index, 3);
        assert_eq!(state.viewport_top, 2);
        assert_eq!(state.filter_pattern.as_deref(), Some("*.rs"));
        assert_eq!(state.selected_paths.len(), 1);
    }

    #[test]
    fn a_reload_keeps_the_focused_file_on_its_line_of_the_screen() {
        let temp = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for i in 10..60 {
            std::fs::write(root.join(format!("f{i}")), "").unwrap();
        }
        let mut navigator = TreeNavigator::new(&root, false).unwrap();
        let mut state = AppState::new(root.clone());
        let focused = root.join("f40");
        reveal_path_in_tree(&mut navigator, &mut state, &focused).unwrap();
        state.viewport_top = state.focus_index - 5;

        std::fs::write(root.join("a1"), "").unwrap();
        std::fs::write(root.join("a2"), "").unwrap();
        reload_tree(&mut navigator, &mut state).unwrap();
        assert!(!focus_is_on(&mut navigator, &state, &focused));
        keep_focus(&mut navigator, &mut state, &focused);

        assert!(focus_is_on(&mut navigator, &state, &focused));
        assert_eq!(state.focus_index - state.viewport_top, 5);
        state.filter_pattern = Some("f4*".to_string());
        keep_focus(&mut navigator, &mut state, &focused);
        // The root folder comes first, and folders are never filtered out.
        assert_eq!(state.focus_index, 1);
    }
}
