//! State Transition Tests (Phase 13.2)

use tempfile::TempDir;

use super::*;

/// This was the bug in v0.6.1 where Enter opened fullscreen instead of closing
#[test]
fn test_toggle_expand_file_with_side_preview_closes_panel() {
    let temp = TempDir::new().unwrap();
    let file_path = temp.path().join("test.txt");
    std::fs::write(&file_path, "content").unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    state.preview_visible = true;
    let focused = Some(file_path);

    call_handle_action!(
        KeyAction::ToggleExpand,
        &mut state,
        &mut navigator,
        &focused,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(!state.preview_visible, "Side preview should be closed");
    assert!(
        matches!(state.mode, ViewMode::Browse),
        "Should stay in Browse mode, not open fullscreen"
    );
}

#[test]
fn test_toggle_expand_file_without_preview_opens_fullscreen() {
    let temp = TempDir::new().unwrap();
    let file_path = temp.path().join("test.txt");
    std::fs::write(&file_path, "content").unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    state.preview_visible = false;
    let focused = Some(file_path);

    call_handle_action!(
        KeyAction::ToggleExpand,
        &mut state,
        &mut navigator,
        &focused,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(
        matches!(state.mode, ViewMode::Preview { scroll: 0 }),
        "Should open fullscreen preview for file"
    );
}

#[test]
fn test_toggle_expand_directory_toggles_expand() {
    let temp = TempDir::new().unwrap();
    let dir_path = temp.path().join("subdir");
    std::fs::create_dir(&dir_path).unwrap();
    std::fs::write(dir_path.join("file.txt"), "content").unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    let focused = Some(dir_path.clone());
    navigator.ensure_cache();
    let initial_count = navigator.visible_count();

    call_handle_action!(
        KeyAction::ToggleExpand,
        &mut state,
        &mut navigator,
        &focused,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    navigator.ensure_cache();
    assert!(
        navigator.visible_count() > initial_count,
        "Directory should be expanded"
    );

    call_handle_action!(
        KeyAction::ToggleExpand,
        &mut state,
        &mut navigator,
        &focused,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    navigator.ensure_cache();
    assert_eq!(
        navigator.visible_count(),
        initial_count,
        "Directory should be collapsed"
    );
}

#[test]
fn test_cancel_in_preview_mode_returns_to_browse() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    state.mode = ViewMode::Preview { scroll: 5 };

    call_handle_action!(
        KeyAction::Cancel,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(
        matches!(state.mode, ViewMode::Browse),
        "Should return to Browse mode"
    );
}

#[test]
fn test_cancel_in_browse_pick_mode_returns_cancelled() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    state.pick_mode = true;

    let result = call_handle_action!(
        KeyAction::Cancel,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert_eq!(
        result,
        ActionResult::Quit(exit_code::CANCELLED),
        "Should return Quit with CANCELLED code"
    );
}

#[test]
fn test_cancel_in_browse_normal_mode_sets_quit() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    state.pick_mode = false;

    call_handle_action!(
        KeyAction::Cancel,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(state.should_quit, "Should set should_quit flag");
}

#[test]
fn test_cancel_in_input_mode_returns_to_browse() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    state.mode = ViewMode::Input {
        purpose: crate::core::InputPurpose::CreateFile,
        buffer: "test.txt".to_string(),
        cursor: 8,
    };
    state.set_message("Creating file...");

    call_handle_action!(
        KeyAction::Cancel,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(
        matches!(state.mode, ViewMode::Browse),
        "Should return to Browse mode"
    );
    assert!(state.message.is_none(), "Message should be cleared");
}

#[test]
fn test_preview_scroll_updates_text_preview() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();

    let mut text_preview = Some(TextPreview::new("line1\nline2\nline3\nline4\nline5"));
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;
    text_preview.as_mut().unwrap().scroll = 0;

    call_handle_action!(
        KeyAction::PreviewScrollDown,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert_eq!(
        text_preview.as_ref().unwrap().scroll,
        1,
        "Scroll should increase by 1"
    );

    call_handle_action!(
        KeyAction::PreviewScrollUp,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert_eq!(
        text_preview.as_ref().unwrap().scroll,
        0,
        "Scroll should decrease by 1"
    );
}

#[test]
fn test_preview_scroll_saturates_at_zero() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();

    let mut text_preview = Some(TextPreview::new("line1\nline2"));
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;
    text_preview.as_mut().unwrap().scroll = 0;

    call_handle_action!(
        KeyAction::PreviewScrollUp,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert_eq!(
        text_preview.as_ref().unwrap().scroll,
        0,
        "Scroll should stay at 0 (saturating)"
    );
}

#[test]
fn test_preview_page_scroll() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();

    let mut text_preview = Some(TextPreview::new("a\n".repeat(100).as_str()));
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;
    text_preview.as_mut().unwrap().scroll = 0;

    call_handle_action!(
        KeyAction::PreviewPageDown,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert_eq!(
        text_preview.as_ref().unwrap().scroll,
        20,
        "Page down should move by 20"
    );

    call_handle_action!(
        KeyAction::PreviewPageUp,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert_eq!(
        text_preview.as_ref().unwrap().scroll,
        0,
        "Page up should move back by 20"
    );
}

#[test]
fn test_preview_scroll_updates_viewmode_scroll() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    state.mode = ViewMode::Preview { scroll: 0 };

    call_handle_action!(
        KeyAction::PreviewScrollDown,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    if let ViewMode::Preview { scroll } = state.mode {
        assert_eq!(scroll, 1, "ViewMode scroll should increase");
    } else {
        panic!("Should still be in Preview mode");
    }
}

#[test]
fn test_move_to_top() {
    let temp = TempDir::new().unwrap();
    std::fs::write(temp.path().join("a.txt"), "").unwrap();
    std::fs::write(temp.path().join("b.txt"), "").unwrap();
    std::fs::write(temp.path().join("c.txt"), "").unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    state.focus_index = 3;

    call_handle_action!(
        KeyAction::MoveToTop,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert_eq!(state.focus_index, 0);
}

#[test]
fn test_move_to_bottom() {
    let temp = TempDir::new().unwrap();
    std::fs::write(temp.path().join("a.txt"), "").unwrap();
    std::fs::write(temp.path().join("b.txt"), "").unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    state.focus_index = 0;
    let last_index = entries.len().saturating_sub(1);

    call_handle_action!(
        KeyAction::MoveToBottom,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert_eq!(state.focus_index, last_index);
}

#[test]
fn test_clear_marks() {
    let temp = TempDir::new().unwrap();
    let file1 = temp.path().join("a.txt");
    let file2 = temp.path().join("b.txt");
    std::fs::write(&file1, "").unwrap();
    std::fs::write(&file2, "").unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    state.selected_paths.insert(file1);
    state.selected_paths.insert(file2);
    assert_eq!(state.selected_paths.len(), 2);

    call_handle_action!(
        KeyAction::ClearMarks,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(state.selected_paths.is_empty());
}

#[test]
fn test_start_search() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    call_handle_action!(
        KeyAction::StartSearch,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(matches!(state.mode, ViewMode::Search { query } if query.is_empty()));
}

#[test]
fn test_start_new_file() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    call_handle_action!(
        KeyAction::StartNewFile,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(matches!(
        state.mode,
        ViewMode::Input {
            purpose: crate::core::InputPurpose::CreateFile,
            ..
        }
    ));
}

#[test]
fn test_start_new_dir() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;

    call_handle_action!(
        KeyAction::StartNewDir,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(matches!(
        state.mode,
        ViewMode::Input {
            purpose: crate::core::InputPurpose::CreateDir,
            ..
        }
    ));
}

#[test]
fn creating_an_existing_file_reports_the_error_instead_of_quitting() {
    let temp = TempDir::new().unwrap();
    std::fs::write(temp.path().join("taken.txt"), "keep me").unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;
    let focused = Some(temp.path().to_path_buf());

    for action in [
        KeyAction::StartNewFile,
        KeyAction::ConfirmInput {
            value: "taken.txt".to_string(),
        },
    ] {
        let result = call_handle_action!(
            action,
            &mut state,
            &mut navigator,
            &focused,
            &entries,
            &context,
            &mut text_preview,
            &mut hex_preview,
            &mut archive_preview
        );
        assert!(matches!(result, Ok(ActionResult::Continue)));
    }

    assert!(state.message.as_ref().unwrap().starts_with("Failed:"));
    assert_eq!(
        std::fs::read_to_string(temp.path().join("taken.txt")).unwrap(),
        "keep me"
    );
}

#[test]
fn errors_outside_file_operations_still_propagate() {
    let temp = TempDir::new().unwrap();
    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;
    std::fs::remove_dir(temp.path()).unwrap();

    let result = call_handle_action!(
        KeyAction::Refresh,
        &mut state,
        &mut navigator,
        &None,
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    );

    assert!(result.is_err());
}

#[test]
fn the_root_row_cannot_be_deleted_renamed_or_cut() {
    let temp = TempDir::new().unwrap();
    std::fs::write(temp.path().join("file.txt"), "content").unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;
    let root_row = Some(entries[0].path.clone());
    assert_eq!(root_row.as_ref(), Some(&state.root));

    for action in [
        KeyAction::ConfirmDelete,
        KeyAction::StartRename,
        KeyAction::Cut,
    ] {
        call_handle_action!(
            action,
            &mut state,
            &mut navigator,
            &root_row,
            &entries,
            &context,
            &mut text_preview,
            &mut hex_preview,
            &mut archive_preview
        )
        .unwrap();
        assert!(matches!(state.mode, ViewMode::Browse));
        assert!(state.message.as_ref().unwrap().starts_with("Cannot"));
    }
    assert!(state.clipboard.is_none());
}

#[test]
fn selecting_the_root_with_other_rows_deletes_only_the_other_rows() {
    let temp = TempDir::new().unwrap();
    let file = temp.path().join("file.txt");
    std::fs::write(&file, "content").unwrap();

    let mut state = create_test_state(temp.path());
    state.selected_paths.insert(temp.path().to_path_buf());
    state.selected_paths.insert(file.clone());

    let targets = crate::handler::key::create_delete_targets(&state, None);

    assert_eq!(targets, vec![file]);
}

#[test]
fn a_failed_item_in_a_cut_paste_stays_in_the_clipboard() {
    let temp = TempDir::new().unwrap();
    let dest = temp.path().join("dest");
    std::fs::create_dir(&dest).unwrap();
    let present = temp.path().join("present.txt");
    let missing = temp.path().join("missing.txt");
    std::fs::write(&present, "content").unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;
    state.selected_paths.insert(present.clone());
    state.selected_paths.insert(missing.clone());
    let mut clipboard = crate::action::Clipboard::new();
    clipboard.cut(vec![present.clone(), missing.clone()]);
    state.clipboard = Some(clipboard);

    call_handle_action!(
        KeyAction::Paste,
        &mut state,
        &mut navigator,
        &Some(dest.clone()),
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(dest.join("present.txt").exists());
    assert!(state.message.as_ref().unwrap().starts_with("Moved 1 of 2"));
    assert!(matches!(
        state.clipboard.as_ref().unwrap().content(),
        Some(crate::action::ClipboardContent::Cut(paths)) if paths == &vec![missing.clone()]
    ));
    assert!(!state.selected_paths.contains(&present));
}

#[test]
fn copying_a_folder_with_a_file_inside_it_copies_the_file_once() {
    let temp = TempDir::new().unwrap();
    let dir = temp.path().join("dir");
    let dest = temp.path().join("dest");
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dir.join("a.txt"), "content").unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;
    let mut clipboard = crate::action::Clipboard::new();
    clipboard.copy(vec![dir.join("a.txt"), dir.clone()]);
    state.clipboard = Some(clipboard);

    call_handle_action!(
        KeyAction::Paste,
        &mut state,
        &mut navigator,
        &Some(dest.clone()),
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(dest.join("dir/a.txt").exists());
    assert!(!dest.join("a.txt").exists());
    assert_eq!(state.message.as_deref(), Some("Pasted 1 item(s)"));
}

#[cfg(unix)]
#[test]
fn a_file_reached_through_a_selected_folder_link_is_still_moved() {
    let temp = TempDir::new().unwrap();
    let target = temp.path().join("target");
    let dest = temp.path().join("dest");
    std::fs::create_dir(&target).unwrap();
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(target.join("a.txt"), "content").unwrap();
    let link = temp.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let mut state = create_test_state(temp.path());
    let mut navigator = create_test_navigator(temp.path());
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;
    let mut clipboard = crate::action::Clipboard::new();
    clipboard.cut(vec![link.clone(), link.join("a.txt")]);
    state.clipboard = Some(clipboard);

    call_handle_action!(
        KeyAction::Paste,
        &mut state,
        &mut navigator,
        &Some(dest.clone()),
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert_eq!(state.message.as_deref(), Some("Moved 2 item(s)"));
    assert!(dest.join("a.txt").exists());
    assert!(dest
        .join("link")
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn a_cut_that_contains_the_open_folder_is_kept_but_not_moved() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let mut state = create_test_state(&root);
    let mut navigator = create_test_navigator(&root);
    let entries = create_test_entries(&mut navigator);
    let context = ActionContext::default();
    let mut text_preview: Option<TextPreview> = None;
    let mut hex_preview: Option<HexPreview> = None;
    let mut archive_preview: Option<ArchivePreview> = None;
    let mut clipboard = crate::action::Clipboard::new();
    clipboard.cut(vec![temp.path().to_path_buf()]);
    state.clipboard = Some(clipboard);

    call_handle_action!(
        KeyAction::Paste,
        &mut state,
        &mut navigator,
        &Some(root.clone()),
        &entries,
        &context,
        &mut text_preview,
        &mut hex_preview,
        &mut archive_preview
    )
    .unwrap();

    assert!(root.exists());
    assert!(state.message.as_ref().unwrap().starts_with("Cannot move"));
    assert!(state.clipboard.as_ref().unwrap().is_cut());
}
