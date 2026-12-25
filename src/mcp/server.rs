//! JSON-RPC server communicating over stdin/stdout.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::json;

use super::handlers::{analysis, context, dependency, file, git, project};
use super::registry;
use super::types::*;
use crate::ai_activity::ActivityEmitter;

pub fn run_server(root: &Path) -> anyhow::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();

    let reader = stdin.lock();
    let mut writer = stdout.lock();

    // Emitter for AI activity reflection. Best-effort: failures are swallowed
    // inside `emit` so the MCP server never fails a tool call because the UI
    // side was unreachable.
    let emitter = ActivityEmitter::new();
    let mut workspace = None;
    super::handlers::process::stop_command_on_exit();

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("Error reading stdin: {}", e);
                continue;
            }
        };

        if line.trim().is_empty() {
            continue;
        }

        let Some(response) = handle_request(root, &line, &emitter, &mut workspace) else {
            continue;
        };
        let response_json = serde_json::to_string(&response)?;
        writeln!(writer, "{}", response_json)?;
        writer.flush()?;
    }

    Ok(())
}

fn handle_request(
    root: &Path,
    request_str: &str,
    emitter: &ActivityEmitter,
    workspace: &mut Option<crate::workspace::WorkspaceEngine>,
) -> Option<JsonRpcResponse> {
    let request: JsonRpcRequest = match serde_json::from_str(request_str) {
        Ok(r) => r,
        Err(e) => {
            return Some(JsonRpcResponse::error(
                None,
                error_codes::PARSE_ERROR,
                format!("Parse error: {}", e),
            ));
        }
    };
    // JSON-RPC forbids replying to a notification, which is a request without
    // an id, such as notifications/initialized.
    let is_notification = request.id.is_none();

    let response = match request.method.as_str() {
        "initialize" => handle_initialize(request.id),
        "initialized" => JsonRpcResponse::success(request.id, json!({})),
        "tools/list" => handle_tools_list(request.id),
        "tools/call" => handle_tools_call(root, request.id, request.params, emitter, workspace),
        "ping" => JsonRpcResponse::success(request.id, json!({})),
        _ => JsonRpcResponse::error(
            request.id,
            error_codes::METHOD_NOT_FOUND,
            format!("Method not found: {}", request.method),
        ),
    };
    (!is_notification).then_some(response)
}

fn handle_initialize(id: Option<serde_json::Value>) -> JsonRpcResponse {
    let result = InitializeResult {
        protocol_version: "2024-11-05".to_string(),
        capabilities: ServerCapabilities {
            tools: ToolsCapability {
                list_changed: false,
            },
        },
        server_info: ServerInfo {
            name: "fileview".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        },
    };

    match serde_json::to_value(result) {
        Ok(v) => JsonRpcResponse::success(id, v),
        Err(e) => JsonRpcResponse::error(id, error_codes::INTERNAL_ERROR, e.to_string()),
    }
}

fn handle_tools_list(id: Option<serde_json::Value>) -> JsonRpcResponse {
    let tools = registry::to_mcp_tools();
    let result = ToolListResult { tools };
    match serde_json::to_value(result) {
        Ok(v) => JsonRpcResponse::success(id, v),
        Err(e) => JsonRpcResponse::error(id, error_codes::INTERNAL_ERROR, e.to_string()),
    }
}

fn handle_tools_call(
    root: &Path,
    id: Option<serde_json::Value>,
    params: serde_json::Value,
    emitter: &ActivityEmitter,
    workspace: &mut Option<crate::workspace::WorkspaceEngine>,
) -> JsonRpcResponse {
    let call_params: ToolCallParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {}", e),
            );
        }
    };

    // Emit activity BEFORE dispatch so even slow/failing tools register on the UI.
    // Resolve the primary path argument(s) relative to `root` so the emitter can
    // correctly match them against interactive session roots. Batch tools
    // (`read_files`, `estimate_tokens`) get one event per path.
    // They are made canonical now, because a deleted file no longer can be.
    let primary_paths: Vec<PathBuf> = extract_primary_paths(&call_params, root)
        .into_iter()
        .map(|path| path.canonicalize().unwrap_or(path))
        .collect();
    let report = || {
        if primary_paths.is_empty() {
            emitter.emit(&call_params.name, None);
        }
        for p in &primary_paths {
            emitter.emit(&call_params.name, Some(p));
        }
    };
    // The live view marks and counts changed files, so a change is reported
    // only once it was made.
    let changes_file = matches!(call_params.name.as_str(), "write_file" | "delete_file");
    if !changes_file {
        report();
    }

    let result = if call_params.name == "search_workspace" {
        super::handlers::workspace::search(root, &call_params.arguments, workspace)
    } else {
        dispatch_tool_call(root, &call_params)
    };
    if changes_file && result.is_error != Some(true) {
        report();
    }
    match serde_json::to_value(result) {
        Ok(v) => JsonRpcResponse::success(id, v),
        Err(e) => JsonRpcResponse::error(id, error_codes::INTERNAL_ERROR, e.to_string()),
    }
}

/// Extract file-oriented argument(s) from a tool call, each resolved to an
/// absolute path. Returns an empty Vec for tools that do not touch a specific
/// path (e.g. `get_git_status`, `run_build` without args).
pub fn extract_primary_paths(params: &ToolCallParams, root: &Path) -> Vec<PathBuf> {
    let args = &params.arguments;
    let raw: Vec<&str> = match params.name.as_str() {
        "read_file"
        | "write_file"
        | "delete_file"
        | "list_directory"
        | "get_tree"
        | "get_file_symbols"
        | "get_definitions"
        | "get_references"
        | "get_diagnostics"
        | "get_dependency_graph"
        | "get_import_tree"
        | "find_circular_deps"
        | "compress_context"
        | "search_code"
        | "get_git_diff"
        | "run_test"
        | "run_lint"
        | "get_project_stats"
        | "git_log" => args
            .get("path")
            .and_then(|v| v.as_str())
            .into_iter()
            .collect(),
        "get_smart_context" => args
            .get("focus_file")
            .and_then(|v| v.as_str())
            .into_iter()
            .collect(),
        "read_files" | "estimate_tokens" => args
            .get("paths")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    raw.into_iter()
        .map(|s| {
            let path = Path::new(s);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                root.join(path)
            }
        })
        .collect()
}

fn dispatch_tool_call(root: &Path, params: &ToolCallParams) -> ToolCallResult {
    let args = &params.arguments;
    let timeout_secs = args.get("timeout_secs").and_then(|v| v.as_u64());

    match params.name.as_str() {
        // File operations
        "list_directory" => {
            let path = args.get("path").and_then(|v| v.as_str());
            file::list_directory(root, path)
        }
        "get_tree" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let depth = args
                .get("depth")
                .and_then(|v| v.as_u64())
                .map(|d| d as usize);
            file::get_tree(root, path, depth)
        }
        "read_file" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let number = |name: &str| args.get(name).and_then(|v| v.as_u64()).map(|n| n as usize);
            match path {
                Some(p) => file::read_file(root, p, number("start_line"), number("max_lines")),
                None => missing_param("path"),
            }
        }
        "read_files" => {
            let paths = args.get("paths").and_then(|v| v.as_array());
            match paths {
                Some(arr) => {
                    let path_strs: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
                    file::read_files(root, &path_strs)
                }
                None => missing_param("paths"),
            }
        }
        "write_file" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let content = args.get("content").and_then(|v| v.as_str());
            let create_dirs = args
                .get("create_dirs")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match (path, content) {
                (Some(p), Some(c)) => file::write_file(root, p, c, create_dirs),
                _ => missing_param("path, content"),
            }
        }
        "delete_file" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let recursive = args
                .get("recursive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let use_trash = args
                .get("use_trash")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            match path {
                Some(p) => file::delete_file(root, p, recursive, use_trash),
                None => missing_param("path"),
            }
        }
        "search_code" => {
            let pattern = args.get("pattern").and_then(|v| v.as_str());
            let path = args.get("path").and_then(|v| v.as_str());
            match pattern {
                Some(p) => file::search_code(root, p, path),
                None => missing_param("pattern"),
            }
        }

        // Git operations
        "get_git_status" => git::get_git_status(root),
        "get_git_diff" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let staged = args
                .get("staged")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match path {
                Some(p) => git::get_git_diff(root, p, staged),
                None => missing_param("path"),
            }
        }
        "git_log" => {
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|l| l as usize);
            let path = args.get("path").and_then(|v| v.as_str());
            git::git_log(root, limit, path)
        }
        "stage_files" => {
            let paths = args.get("paths").and_then(|v| v.as_array());
            let path_strs: Vec<&str> = paths
                .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            git::stage_files(root, &path_strs)
        }
        "create_commit" => {
            let message = args.get("message").and_then(|v| v.as_str());
            match message {
                Some(m) => git::create_commit(root, m),
                None => missing_param("message"),
            }
        }

        // Analysis operations
        "get_file_symbols" => {
            let path = args.get("path").and_then(|v| v.as_str());
            match path {
                Some(p) => analysis::get_file_symbols(root, p),
                None => missing_param("path"),
            }
        }
        "get_definitions" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let line = args.get("line").and_then(|v| v.as_u64()).map(|l| l as u32);
            let column = args
                .get("column")
                .and_then(|v| v.as_u64())
                .map(|c| c as u32);
            match path {
                Some(p) => analysis::get_definitions(root, p, line, column),
                None => missing_param("path"),
            }
        }
        "get_references" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let symbol = args.get("symbol").and_then(|v| v.as_str());
            match (path, symbol) {
                (Some(p), Some(s)) => analysis::get_references(root, p, s),
                _ => missing_param("path, symbol"),
            }
        }
        "get_diagnostics" => {
            let path = args.get("path").and_then(|v| v.as_str());
            match path {
                Some(p) => analysis::get_diagnostics(root, p),
                None => missing_param("path"),
            }
        }

        // Dependency operations
        "get_dependency_graph" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let depth = args
                .get("depth")
                .and_then(|v| v.as_u64())
                .map(|d| d as usize);
            match path {
                Some(p) => dependency::get_dependency_graph(root, p, depth),
                None => missing_param("path"),
            }
        }
        "get_import_tree" => {
            let path = args.get("path").and_then(|v| v.as_str());
            match path {
                Some(p) => dependency::get_import_tree(root, p),
                None => missing_param("path"),
            }
        }
        "find_circular_deps" => {
            let path = args.get("path").and_then(|v| v.as_str());
            dependency::find_circular_deps(root, path)
        }

        // Context operations
        "get_smart_context" => {
            let focus_file = args.get("focus_file").and_then(|v| v.as_str());
            let max_tokens = args
                .get("max_tokens")
                .and_then(|v| v.as_u64())
                .map(|t| t as usize);
            let include_deps = args
                .get("include_deps")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let include_tests = args
                .get("include_tests")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            match focus_file {
                Some(f) => {
                    context::get_smart_context(root, f, max_tokens, include_deps, include_tests)
                }
                None => missing_param("focus_file"),
            }
        }
        "estimate_tokens" => {
            let paths = args.get("paths").and_then(|v| v.as_array());
            match paths {
                Some(arr) => {
                    let path_strs: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
                    context::estimate_tokens_handler(root, &path_strs)
                }
                None => missing_param("paths"),
            }
        }
        "compress_context" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let max_tokens = args
                .get("max_tokens")
                .and_then(|v| v.as_u64())
                .map(|t| t as usize);
            match path {
                Some(p) => context::compress_context_handler(root, p, max_tokens),
                None => missing_param("path"),
            }
        }

        // Project operations
        "run_build" => {
            let command = args.get("command").and_then(|v| v.as_str());
            project::run_build(root, command, timeout_secs)
        }
        "run_test" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let filter = args.get("filter").and_then(|v| v.as_str());
            project::run_test(root, path, filter, timeout_secs)
        }
        "run_lint" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let fix = args.get("fix").and_then(|v| v.as_bool()).unwrap_or(false);
            project::run_lint(root, path, fix, timeout_secs)
        }
        "get_project_stats" => {
            let path = args.get("path").and_then(|v| v.as_str());
            project::get_project_stats(root, path)
        }

        _ => ToolCallResult {
            content: vec![ToolContent::text(format!("Unknown tool: {}", params.name))],
            is_error: Some(true),
        },
    }
}

fn missing_param(param: &str) -> ToolCallResult {
    ToolCallResult {
        content: vec![ToolContent::text(format!(
            "Missing required parameter: {}",
            param
        ))],
        is_error: Some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn params(name: &str, args: serde_json::Value) -> ToolCallParams {
        ToolCallParams {
            name: name.to_string(),
            arguments: args,
        }
    }

    fn send(line: &str) -> Option<JsonRpcResponse> {
        let root = tempfile::tempdir().unwrap();
        handle_request(root.path(), line, &ActivityEmitter::new(), &mut None)
    }

    #[test]
    fn a_change_is_reported_only_when_it_was_made() {
        use crate::ai_activity::{read_session_events, SessionRegistry};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let sessions = temp.path().join("sessions");
        let registry = SessionRegistry::at(sessions.clone()).unwrap();
        let session = registry.register_current(&root).unwrap();
        let emitter =
            ActivityEmitter::with_registry(SessionRegistry::at(sessions).unwrap(), "test");
        let call = |tool: &str, args: serde_json::Value| {
            let params = json!({"name": tool, "arguments": args});
            handle_tools_call(&root, None, params, &emitter, &mut None);
        };

        call(
            "write_file",
            json!({"path": "missing/a.txt", "content": ""}),
        );
        call("write_file", json!({"path": "a.txt", "content": ""}));
        call("delete_file", json!({"path": "a.txt", "use_trash": false}));
        call("delete_file", json!({"path": "a.txt", "use_trash": false}));

        let tools: Vec<String> = read_session_events(&session.activity_log)
            .unwrap()
            .into_iter()
            .map(|event| event.tool)
            .collect();
        assert_eq!(tools, ["write_file", "delete_file"]);
    }

    #[test]
    fn notifications_get_no_response() {
        let initialized = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        let cancelled = r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}"#;
        assert!(send(initialized).is_none());
        assert!(send(cancelled).is_none());
    }

    #[test]
    fn requests_and_parse_errors_still_get_responses() {
        assert!(send(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).is_some());
        assert!(send(r#"{"jsonrpc":"2.0","id":2,"method":"nope"}"#).is_some());
        assert!(send("not json").is_some());
    }

    #[test]
    fn extract_paths_single_from_path_field() {
        let p = params("read_file", json!({"path": "src/a.rs"}));
        let paths = extract_primary_paths(&p, Path::new("/root"));
        assert_eq!(paths, vec![PathBuf::from("/root/src/a.rs")]);
    }

    #[test]
    fn extract_paths_from_focus_file_field() {
        let p = params("get_smart_context", json!({"focus_file": "lib.rs"}));
        let paths = extract_primary_paths(&p, Path::new("/root"));
        assert_eq!(paths, vec![PathBuf::from("/root/lib.rs")]);
    }

    #[test]
    fn extract_paths_batch_returns_all_elements() {
        let p = params("read_files", json!({"paths": ["a.rs", "b.rs", "c.rs"]}));
        let paths = extract_primary_paths(&p, Path::new("/root"));
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/root/a.rs"),
                PathBuf::from("/root/b.rs"),
                PathBuf::from("/root/c.rs"),
            ]
        );
    }

    #[test]
    fn extract_paths_unknown_tool_returns_empty() {
        let p = params("brand_new_tool", json!({"whatever": "x"}));
        let paths = extract_primary_paths(&p, Path::new("/root"));
        assert!(paths.is_empty());
    }

    #[test]
    fn extract_paths_absolute_paths_preserved() {
        let p = params("read_file", json!({"path": "/abs/x"}));
        let paths = extract_primary_paths(&p, Path::new("/root"));
        assert_eq!(paths, vec![PathBuf::from("/abs/x")]);
    }
}
