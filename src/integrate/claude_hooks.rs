//! Claude Code settings for the live view (`fv init claude-hooks`).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

const HOOK_COMMAND: &str = "fv hook claude";

/// Claude Code's file tools. Other tools do not name a file to show.
const FILE_TOOLS: &str = "Read|Edit|Write|NotebookEdit";

fn default_settings_path() -> Result<PathBuf> {
    let dir = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => dirs::home_dir()
            .ok_or_else(|| anyhow!("home directory not found"))?
            .join(".claude"),
    };
    Ok(dir.join("settings.json"))
}

/// Add the hook that reports Claude Code's reads and edits, or remove it.
///
/// Everything else in the file is kept. Returns the file and whether it
/// changed.
pub fn claude_hooks(settings: Option<&Path>, remove: bool) -> Result<(PathBuf, bool)> {
    let path = match settings {
        Some(path) => path.to_path_buf(),
        None => default_settings_path()?,
    };
    // Write through a symlink, as dotfile managers use, instead of replacing it.
    let target = path.canonicalize().unwrap_or_else(|_| path.clone());
    let mut settings = match fs::read_to_string(&target) {
        Ok(text) if text.trim().is_empty() => json!({}),
        Ok(text) => {
            serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };

    let changed = if remove {
        remove_hook(&mut settings)
    } else {
        add_hook(&mut settings)
            .ok_or_else(|| anyhow!("unexpected \"hooks\" format in {}", path.display()))?
    };
    if changed {
        write_settings(&target, &settings).with_context(|| format!("write {}", path.display()))?;
    }
    Ok((path, changed))
}

fn is_ours(hook: &Value) -> bool {
    hook["command"] == HOOK_COMMAND
}

/// `None` when the settings do not have the documented shape.
fn add_hook(settings: &mut Value) -> Option<bool> {
    let entries = settings
        .as_object_mut()?
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()?
        .entry("PostToolUse")
        .or_insert_with(|| json!([]))
        .as_array_mut()?;
    let installed = entries
        .iter()
        .filter_map(|entry| entry["hooks"].as_array())
        .any(|hooks| hooks.iter().any(is_ours));
    if !installed {
        // `async` keeps Claude Code from waiting for the report.
        entries.push(json!({
            "matcher": FILE_TOOLS,
            "hooks": [{"type": "command", "command": HOOK_COMMAND, "async": true}],
        }));
    }
    Some(!installed)
}

fn remove_hook(settings: &mut Value) -> bool {
    let Some(events) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return false;
    };
    let Some(entries) = events.get_mut("PostToolUse").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut removed = false;
    entries.retain_mut(|entry| {
        let Some(hooks) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = hooks.len();
        hooks.retain(|hook| !is_ours(hook));
        let ours = hooks.len() < before;
        removed |= ours;
        !(ours && hooks.is_empty())
    });
    if removed && entries.is_empty() {
        // Plain `remove` moves the last key into the gap.
        events.shift_remove("PostToolUse");
        if events.is_empty() {
            settings
                .as_object_mut()
                .map(|all| all.shift_remove("hooks"));
        }
    }
    removed
}

/// Replace the file in one step, so a crash cannot leave Claude Code with half
/// of its settings.
fn write_settings(path: &Path, settings: &Value) -> Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut file = tempfile::Builder::new()
        .prefix(".fileview-settings-")
        .tempfile_in(dir)?;
    serde_json::to_writer_pretty(&mut file, settings)?;
    file.write_all(b"\n")?;
    if let Ok(metadata) = fs::metadata(path) {
        file.as_file().set_permissions(metadata.permissions())?;
    }
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hook_is_added_once_and_removed_again() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("new/settings.json");

        assert!(claude_hooks(Some(&path), false).unwrap().1);
        assert!(!claude_hooks(Some(&path), false).unwrap().1);
        let settings: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let entries = settings["hooks"]["PostToolUse"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["hooks"][0]["command"], HOOK_COMMAND);

        assert!(claude_hooks(Some(&path), true).unwrap().1);
        assert!(!claude_hooks(Some(&path), true).unwrap().1);
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}\n");
    }

    #[test]
    fn other_settings_keep_their_content_and_order() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        let before = serde_json::to_string_pretty(&json!({
            "theme": "dark",
            "hooks": {
                "Stop": [{"hooks": [{"type": "command", "command": "say done"}]}],
                "PostToolUse": [{"matcher": "Edit", "hooks": [{"type": "command", "command": "fmt"}]}]
            },
            "env": {"B": "1", "A": "2"}
        }))
        .unwrap()
            + "\n";
        fs::write(&path, &before).unwrap();

        claude_hooks(Some(&path), false).unwrap();
        let with_hook = fs::read_to_string(&path).unwrap();
        assert!(with_hook.contains("\"fmt\"") && with_hook.contains(HOOK_COMMAND));

        claude_hooks(Some(&path), true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn removing_the_only_hook_keeps_the_order_of_later_settings() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        fs::write(&path, r#"{"model": "x"}"#).unwrap();
        claude_hooks(Some(&path), false).unwrap();
        let mut settings: Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        for key in ["env", "theme", "zeta"] {
            settings[key] = json!(1);
        }
        fs::write(&path, settings.to_string()).unwrap();

        claude_hooks(Some(&path), true).unwrap();

        let settings: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let keys: Vec<_> = settings.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "env", "theme", "zeta"]);
    }

    #[test]
    fn settings_that_cannot_be_understood_are_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        for text in ["{ not json", "[]", r#"{"hooks": []}"#] {
            fs::write(&path, text).unwrap();
            assert!(claude_hooks(Some(&path), false).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_settings_file_stays_a_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("dotfiles.json");
        let link = temp.path().join("settings.json");
        fs::write(&real, "{}").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        claude_hooks(Some(&link), false).unwrap();

        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(fs::read_to_string(&real).unwrap().contains(HOOK_COMMAND));
    }
}
