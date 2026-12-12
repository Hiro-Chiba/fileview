use std::path::PathBuf;

use crate::action::{file as file_ops, ClipboardContent};
use crate::core::{AppState, InputPurpose, PendingAction, ViewMode};
use crate::handler::key::{create_delete_targets, KeyAction};
use crate::tree::TreeNavigator;

use super::{get_filename_str, get_target_directory, reload_tree, EntrySnapshot};

pub fn handle(
    action: KeyAction,
    state: &mut AppState,
    navigator: &mut TreeNavigator,
    focused_path: &Option<PathBuf>,
    _entries: &[EntrySnapshot],
) -> anyhow::Result<()> {
    match action {
        KeyAction::Paste => {
            let content = state.clipboard.as_mut().and_then(|c| c.take());
            if let Some(content) = content {
                let dest = get_target_directory(focused_path.as_ref(), &state.root);
                // Each item is tried on its own. Stopping at the first error
                // used to drop the rest of the clipboard and skip the reload,
                // so the tree hid the items that had already been pasted.
                let (is_cut, paths) = match content {
                    ClipboardContent::Copy(paths) => (false, paths),
                    ClipboardContent::Cut(paths) => (true, paths),
                };
                // An item inside another item travels with its parent. Moving
                // it again fails as missing, and copying it again duplicates it.
                let mut paths = without_nested(&paths);
                // The clipboard outlives tab switches, so a cut folder may
                // now be the open root or contain it. Moving it would leave
                // the tree pointing at a path that no longer exists.
                if is_cut {
                    let root = state.root.clone();
                    let original = paths.clone();
                    paths.retain(|path| !root.starts_with(path));
                    if paths.is_empty() {
                        // The cut is still valid from another tab.
                        state
                            .clipboard
                            .get_or_insert_with(Default::default)
                            .cut(original);
                        state.set_message("Cannot move the folder fileview is showing");
                        return Ok(());
                    }
                }
                let total = paths.len();
                let mut failed = Vec::new();
                let mut left_behind = 0;
                let mut first_error = None;
                for src in paths {
                    let result = if is_cut {
                        file_ops::move_to(&src, &dest)
                    } else {
                        file_ops::copy_to(&src, &dest)
                    };
                    match result {
                        Ok(_) => {
                            if is_cut {
                                state.selected_paths.remove(&src);
                            }
                        }
                        Err(error) => {
                            // The complete copy is already at the destination,
                            // so pasting again would only add a second, partial
                            // copy next to it.
                            if error
                                .downcast_ref::<crate::action::OriginalNotRemoved>()
                                .is_some()
                            {
                                state.selected_paths.remove(&src);
                                left_behind += 1;
                            } else {
                                failed.push(src);
                            }
                            first_error.get_or_insert(error);
                        }
                    }
                }

                let verb = if is_cut { "Moved" } else { "Pasted" };
                match first_error {
                    None => state.set_message(format!("{verb} {total} item(s)")),
                    Some(error) => {
                        let done = total - failed.len() - left_behind;
                        state.set_message(format!(
                            "{verb} {done} of {total} item(s). Failed: {error:#}"
                        ));
                        // Keep the failed items so the user can fix the cause
                        // and paste again.
                        if !failed.is_empty() {
                            let clipboard = state.clipboard.get_or_insert_with(Default::default);
                            if is_cut {
                                clipboard.cut(failed);
                            } else {
                                clipboard.copy(failed);
                            }
                        }
                    }
                }
                reload_tree(navigator, state)?;
            }
        }
        KeyAction::ConfirmDelete => {
            let targets = create_delete_targets(state, focused_path.as_ref());
            if targets.is_empty() {
                if focused_path.as_ref() == Some(&state.root) {
                    state.set_message("Cannot delete the folder fileview was opened on");
                }
            } else {
                state.mode = ViewMode::Confirm {
                    action: PendingAction::Delete { targets },
                };
            }
        }
        KeyAction::ExecuteDelete => {
            if let ViewMode::Confirm {
                action: PendingAction::Delete { targets },
            } = &state.mode
            {
                // A target inside another target goes to the trash with its
                // parent, and trashing it again would fail as missing.
                let roots = without_nested(targets);
                let total = roots.len();
                let mut failures = 0;
                let mut first_error = None;
                for path in &roots {
                    if let Err(error) = file_ops::delete(path) {
                        failures += 1;
                        first_error.get_or_insert(error);
                    }
                }
                match first_error {
                    None => state.set_message(format!("Moved {total} item(s) to trash")),
                    Some(error) => state.set_message(format!(
                        "Moved {} of {total} item(s) to trash. Failed: {error:#}",
                        total - failures
                    )),
                }
                state.selected_paths.clear();
                state.mode = ViewMode::Browse;
                reload_tree(navigator, state)?;
            }
        }
        KeyAction::StartRename => {
            if focused_path.as_ref() == Some(&state.root) {
                // Renaming the root would leave the tree pointing at a path
                // that no longer exists.
                state.set_message("Cannot rename the folder fileview was opened on");
            } else if let Some(path) = focused_path {
                let name = get_filename_str(Some(path));
                state.mode = ViewMode::Input {
                    purpose: InputPurpose::Rename {
                        original: path.clone(),
                    },
                    buffer: name.clone(),
                    cursor: name.chars().count(),
                };
            }
        }
        KeyAction::StartNewFile => {
            state.mode = ViewMode::Input {
                purpose: InputPurpose::CreateFile,
                buffer: String::new(),
                cursor: 0,
            };
        }
        KeyAction::StartNewDir => {
            state.mode = ViewMode::Input {
                purpose: InputPurpose::CreateDir,
                buffer: String::new(),
                cursor: 0,
            };
        }
        _ => {}
    }
    Ok(())
}

/// Keeps only the paths that are not inside another path in the list, deepest
/// first.
// Only a real folder carries its contents along. A symlink to a folder is
// moved or trashed as the link itself, so paths reached through it stay, and
// they go first because the path through the link stops working once the
// link has moved.
fn without_nested(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut kept: Vec<PathBuf> = paths
        .iter()
        .filter(|path| {
            !paths.iter().any(|other| {
                other != *path
                    && path.starts_with(other)
                    && other.symlink_metadata().is_ok_and(|m| m.is_dir())
            })
        })
        .cloned()
        .collect();
    kept.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    kept
}
