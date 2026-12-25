//! `fv hook claude`: reports the file one agent tool call read or edited.
//!
//! Claude Code runs this after its own Read and Edit tools, which the MCP
//! server never sees. It passes the call as JSON on stdin.

use std::io::{self, BufReader, Read};
use std::path::PathBuf;

use serde::Deserialize;

use super::{ActivityEmitter, SessionRegistry};

/// Only the fields used here are kept, so the content of an edit is skipped
/// while parsing instead of being stored.
#[derive(Deserialize)]
struct HookCall {
    cwd: Option<PathBuf>,
    tool_name: String,
    #[serde(default)]
    tool_input: ToolInput,
}

#[derive(Default, Deserialize)]
struct ToolInput {
    file_path: Option<PathBuf>,
    notebook_path: Option<PathBuf>,
}

/// Read one hook call from stdin and report it to every open fileview whose
/// root contains the file.
pub fn run(source: &str) -> io::Result<()> {
    let registry = SessionRegistry::new().map_err(io::Error::other)?;
    let source = std::env::var("FILEVIEW_AI_SOURCE").unwrap_or_else(|_| source.to_string());
    report(
        io::stdin().lock(),
        &ActivityEmitter::with_registry(registry, source),
    )
}

fn report(input: impl Read, emitter: &ActivityEmitter) -> io::Result<()> {
    let call: HookCall = serde_json::from_reader(BufReader::new(input))?;
    let Some(path) = call.tool_input.file_path.or(call.tool_input.notebook_path) else {
        return Ok(());
    };
    let path = match call.cwd {
        Some(cwd) => cwd.join(path),
        None => path,
    };
    emitter.emit(&call.tool_name, Some(&path));
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::ai_activity::read_session_events;

    fn events_for(
        call: impl Fn(&Path) -> serde_json::Value,
    ) -> Vec<(String, String, Option<PathBuf>)> {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::write(root.join("a.rs"), "").unwrap();
        let sessions = root.join("sessions");
        let registry = SessionRegistry::at(sessions.clone()).unwrap();
        let session = registry.register_current(&root).unwrap();
        let emitter =
            ActivityEmitter::with_registry(SessionRegistry::at(sessions).unwrap(), "claude");

        report(call(&root).to_string().as_bytes(), &emitter).unwrap();

        read_session_events(&session.activity_log)
            .unwrap()
            .into_iter()
            .map(|event| {
                let path = event.path.map(|p| p.strip_prefix(&root).unwrap().into());
                (event.source, event.tool, path)
            })
            .collect()
    }

    #[test]
    fn a_file_tool_call_is_reported_with_its_path() {
        let edit = |cwd: &Path, path: &Path| {
            serde_json::json!({
                "session_id": "s", "cwd": cwd, "hook_event_name": "PostToolUse",
                "tool_name": "Edit",
                "tool_input": {"file_path": path, "old_string": "a", "new_string": "b"},
                "tool_response": {"success": true},
            })
        };
        let expected = vec![("claude".into(), "Edit".into(), Some("a.rs".into()))];

        assert_eq!(events_for(|root| edit(root, &root.join("a.rs"))), expected);
        assert_eq!(events_for(|root| edit(root, Path::new("a.rs"))), expected);
    }

    #[test]
    fn calls_without_a_file_or_outside_the_root_are_not_reported() {
        for input in [
            serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}),
            serde_json::json!({"tool_name": "Read"}),
            serde_json::json!({"tool_name": "Read", "tool_input": {"file_path": "/elsewhere/x"}}),
        ] {
            assert!(events_for(|_| input.clone()).is_empty());
        }
    }
}
