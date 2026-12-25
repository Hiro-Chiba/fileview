//! Project management handlers

use std::collections::HashMap;
use std::path::{Component, Path};
use std::process::Command;
use std::time::Duration;

use super::process::{self, Keep};
use super::{error_result, success_result, ToolCallResult};
use crate::mcp::security::{reject_option_like, validate_path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectType {
    Rust,
    Node,
    Python,
    Go,
    Java,
    Unknown,
}

impl ProjectType {
    pub fn detect(root: &Path) -> Self {
        if root.join("Cargo.toml").exists() {
            Self::Rust
        } else if root.join("package.json").exists() {
            Self::Node
        } else if root.join("pyproject.toml").exists()
            || root.join("setup.py").exists()
            || root.join("requirements.txt").exists()
        {
            Self::Python
        } else if root.join("go.mod").exists() {
            Self::Go
        } else if root.join("pom.xml").exists() || root.join("build.gradle").exists() {
            Self::Java
        } else {
            Self::Unknown
        }
    }

    pub fn build_command(&self) -> Option<(&str, Vec<&str>)> {
        match self {
            Self::Rust => Some(("cargo", vec!["build"])),
            Self::Node => Some(("npm", vec!["run", "build"])),
            Self::Python => Some(("python", vec!["-m", "build"])),
            Self::Go => Some(("go", vec!["build", "./..."])),
            Self::Java => Some(("mvn", vec!["compile"])),
            Self::Unknown => None,
        }
    }

    pub fn test_command(&self) -> Option<(&str, Vec<&str>)> {
        match self {
            Self::Rust => Some(("cargo", vec!["test"])),
            Self::Node => Some(("npm", vec!["test"])),
            Self::Python => Some(("pytest", vec![])),
            Self::Go => Some(("go", vec!["test", "./..."])),
            Self::Java => Some(("mvn", vec!["test"])),
            Self::Unknown => None,
        }
    }

    pub fn lint_command(&self) -> Option<(&str, Vec<&str>)> {
        match self {
            Self::Rust => Some(("cargo", vec!["clippy"])),
            Self::Node => Some(("npx", vec!["eslint", "."])),
            Self::Python => Some(("ruff", vec!["check", "."])),
            Self::Go => Some(("golangci-lint", vec!["run"])),
            Self::Java => Some(("mvn", vec!["checkstyle:check"])),
            Self::Unknown => None,
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::Rust => "Rust (Cargo)",
            Self::Node => "Node.js (npm)",
            Self::Python => "Python",
            Self::Go => "Go",
            Self::Java => "Java (Maven)",
            Self::Unknown => "Unknown",
        }
    }
}

/// Allowed build commands (whitelist for security)
const ALLOWED_BUILD_COMMANDS: &[&str] = &[
    "cargo", "npm", "yarn", "pnpm", "make", "cmake", "go", "mvn", "gradle", "pip", "poetry",
];

pub fn run_build(
    root: &Path,
    custom_command: Option<&str>,
    timeout_secs: Option<u64>,
) -> ToolCallResult {
    if let Some(custom) = custom_command {
        let parts: Vec<&str> = custom.split_whitespace().collect();
        if parts.is_empty() {
            return error_result("Empty command");
        }

        let cmd = parts[0];

        // Security: Whitelist allowed commands to prevent command injection
        if !ALLOWED_BUILD_COMMANDS.contains(&cmd) {
            return error_result(&format!(
                "Command '{}' is not in the allowed list. Allowed: {}",
                cmd,
                ALLOWED_BUILD_COMMANDS.join(", ")
            ));
        }

        // Security: Reject arguments containing shell metacharacters
        const FORBIDDEN_CHARS: &[char] = &[
            ';', '&', '|', '$', '`', '(', ')', '{', '}', '<', '>', '\'', '"', '\\', '\n',
        ];
        for arg in &parts[1..] {
            if arg.contains(FORBIDDEN_CHARS) {
                return error_result("Arguments contain forbidden shell metacharacters");
            }
        }

        return run_command(root, cmd, &parts[1..], "Build", timeout_secs);
    }

    let project_type = ProjectType::detect(root);
    match project_type.build_command() {
        Some((cmd, args)) => run_command(root, cmd, &args, "Build", timeout_secs),
        None => error_result(&format!(
            "Could not detect project type. No Cargo.toml, package.json, or similar found.\nDetected: {}",
            project_type.display_name()
        )),
    }
}

pub fn run_test(
    root: &Path,
    path: Option<&str>,
    filter: Option<&str>,
    timeout_secs: Option<u64>,
) -> ToolCallResult {
    let project_type = ProjectType::detect(root);

    let (cmd, mut args) = match project_type.test_command() {
        Some((cmd, args)) => (cmd, args.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
        None => {
            return error_result(&format!(
                "Could not detect test framework for project type: {}",
                project_type.display_name()
            ));
        }
    };

    // Add path filter if specified. The value may be a test-name filter rather
    // than a real path (cargo, pytest `file::test`), so only reject option-like
    // values instead of requiring an existing path.
    if let Some(p) = path {
        if let Err(e) = reject_option_like(p) {
            return error_result(&e.to_string());
        }
        match project_type {
            ProjectType::Rust => match rust_test_args(root, p, filter) {
                Ok(rust_args) => args.extend(rust_args),
                Err(e) => return error_result(&e),
            },
            ProjectType::Node => {
                args.push("--".to_string());
                args.push(p.to_string());
            }
            ProjectType::Python => {
                args.push(p.to_string());
            }
            ProjectType::Go => {
                args.clear();
                args.push("test".to_string());
                args.push(format!("./{}", p));
            }
            _ => {}
        }
    }

    if let Some(f) = filter {
        if let Err(e) = reject_option_like(f) {
            return error_result(&e.to_string());
        }
        match project_type {
            ProjectType::Rust => {
                if !args.contains(&"--".to_string()) {
                    args.push("--".to_string());
                }
                args.push(f.to_string());
            }
            ProjectType::Python => {
                args.push("-k".to_string());
                args.push(f.to_string());
            }
            ProjectType::Go => {
                args.push("-run".to_string());
                args.push(f.to_string());
            }
            _ => {}
        }
    }

    let args_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_command(root, cmd, &args_refs, "Test", timeout_secs)
}

/// The `cargo test` arguments that run the tests in `path`.
///
/// Cargo selects tests by target and by name, never by file, so a file path
/// passed as a name matches nothing and still exits successfully. A value that
/// is neither in the project nor looks like a path is kept as a test name.
fn rust_test_args(root: &Path, path: &str, filter: Option<&str>) -> Result<Vec<String>, String> {
    let to_args = |args: &[&str]| Ok(args.iter().map(|arg| arg.to_string()).collect());
    let target = root.join(path);
    if !target.exists() {
        if path.contains(['/', '\\']) || path.ends_with(".rs") {
            return Err(format!("No such file or directory: {path}"));
        }
        return to_args(&["--", path]);
    }

    let unsupported = || {
        format!(
            "Cargo cannot run the tests of {path} by path. \
             Pass a test or module name as `filter` instead."
        )
    };
    let relative = Path::new(path)
        .strip_prefix(root)
        .unwrap_or(Path::new(path));
    let is_dir = target.is_dir();
    if !is_dir && relative.extension().is_none_or(|ext| ext != "rs") {
        return Err(unsupported());
    }
    let without_extension = if is_dir {
        relative.to_path_buf()
    } else {
        relative.with_extension("")
    };
    let parts: Vec<&str> = without_extension
        .components()
        .filter(|part| !matches!(part, Component::CurDir))
        .filter_map(|part| part.as_os_str().to_str())
        .collect();
    match parts.as_slice() {
        ["tests"] if is_dir => to_args(&["--test", "*"]),
        ["tests", name] | ["tests", name, "main"] => to_args(&["--test", name]),
        ["src", "lib"] => to_args(&["--lib"]),
        ["src", "main"] => to_args(&["--bins"]),
        ["src", "bin", name] | ["src", "bin", name, "main"] => to_args(&["--bin", name]),
        ["src", "bin", ..] => Err(unsupported()),
        // Tests matching any of several names run, so a module would widen the
        // filter instead of narrowing it.
        ["src", _, ..] if filter.is_some() => Ok(Vec::new()),
        ["src", module @ .., "mod"] | ["src", module @ ..] if !module.is_empty() => {
            to_args(&["--", &format!("{}::", module.join("::"))])
        }
        _ => Err(unsupported()),
    }
}

pub fn run_lint(
    root: &Path,
    path: Option<&str>,
    fix: bool,
    timeout_secs: Option<u64>,
) -> ToolCallResult {
    let project_type = ProjectType::detect(root);

    let (cmd, mut args) = match project_type.lint_command() {
        Some((cmd, args)) => (cmd, args.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
        None => {
            return error_result(&format!(
                "Could not detect linter for project type: {}",
                project_type.display_name()
            ));
        }
    };

    if fix {
        match project_type {
            ProjectType::Rust => {
                args.push("--fix".to_string());
            }
            ProjectType::Node => {
                args.push("--fix".to_string());
            }
            ProjectType::Python => {
                // ruff check --fix
                let fix_idx = args.iter().position(|a| a == "check");
                if let Some(idx) = fix_idx {
                    args.insert(idx + 1, "--fix".to_string());
                }
            }
            ProjectType::Go => {
                // golangci-lint run --fix
                args.push("--fix".to_string());
            }
            _ => {}
        }
    }

    if let Some(p) = path {
        if let Err(e) = reject_option_like(p) {
            return error_result(&e.to_string());
        }
        match validate_path(root, p) {
            // Clippy checks whole packages and rejects a path argument.
            Ok(_) if project_type == ProjectType::Rust => {}
            Ok(_) => {
                if let Some(pos) = args.iter().position(|a| a == ".") {
                    args[pos] = p.to_string();
                } else {
                    args.push(p.to_string());
                }
            }
            Err(e) => return error_result(&e.to_string()),
        }
    }

    let args_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_command(root, cmd, &args_refs, "Lint", timeout_secs)
}

pub fn get_project_stats(root: &Path, path: Option<&str>) -> ToolCallResult {
    let start_path = match path {
        Some(p) => match validate_path(root, p) {
            Ok(path) => path,
            Err(e) => return error_result(&e.to_string()),
        },
        None => root.to_path_buf(),
    };

    let project_type = ProjectType::detect(root);

    // Collect statistics (with depth limit for security)
    let mut stats = ProjectStats::default();
    collect_stats(&start_path, &mut stats, 0);

    let mut result = String::new();
    result.push_str(&format!(
        "Project Statistics for: {}\n",
        start_path.display()
    ));
    result.push_str(&format!(
        "Project Type: {}\n\n",
        project_type.display_name()
    ));

    result.push_str("Files by Type:\n");
    let mut sorted_types: Vec<_> = stats.files_by_type.iter().collect();
    sorted_types.sort_by(|a, b| b.1.cmp(a.1));
    for (ext, count) in sorted_types.iter().take(15) {
        result.push_str(&format!("  .{}: {} files\n", ext, count));
    }
    if sorted_types.len() > 15 {
        result.push_str(&format!(
            "  ... and {} more types\n",
            sorted_types.len() - 15
        ));
    }

    result.push_str(&format!("\nTotal Files: {}\n", stats.total_files));
    result.push_str(&format!("Total Directories: {}\n", stats.total_dirs));
    result.push_str(&format!("Total Lines of Code: {}\n", stats.total_lines));
    result.push_str(&format!("Total Size: {}\n", format_size(stats.total_size)));

    if !stats.lines_by_type.is_empty() {
        result.push_str("\nLines by Language:\n");
        let mut sorted_lines: Vec<_> = stats.lines_by_type.iter().collect();
        sorted_lines.sort_by(|a, b| b.1.cmp(a.1));
        for (ext, lines) in sorted_lines.iter().take(10) {
            result.push_str(&format!("  .{}: {} lines\n", ext, lines));
        }
    }

    success_result(result)
}

/// Time limit for a build, test, or lint command when the call sets none.
const DEFAULT_TIMEOUT_SECS: u64 = 600;
const MAX_TIMEOUT_SECS: u64 = 3600;

fn run_command(
    root: &Path,
    cmd: &str,
    args: &[&str],
    operation: &str,
    timeout_secs: Option<u64>,
) -> ToolCallResult {
    let timeout = timeout_secs
        .unwrap_or(DEFAULT_TIMEOUT_SECS)
        .clamp(1, MAX_TIMEOUT_SECS);
    let mut command = Command::new(cmd);
    command.args(args).current_dir(root);
    // Test runners print the failures and the summary last, so the end
    // matters most.
    let finished = match process::run(
        &mut command,
        Duration::from_secs(timeout),
        Keep::ends(50, 250),
        Keep::ends(50, 250),
    ) {
        Ok(finished) => finished,
        Err(e) => return error_result(&format!("Failed to run {}: {}", cmd, e)),
    };

    let mut result = format!("{} Command: {} {}\n", operation, cmd, args.join(" "));
    match finished.status {
        Some(status) => result.push_str(&format!("Exit Status: {}\n\n", status)),
        None => result.push_str(&format!(
            "Stopped after {timeout} seconds without finishing. \
             Set timeout_secs, up to {MAX_TIMEOUT_SECS}, to allow more time.\n\n"
        )),
    }
    if !finished.stdout.is_empty() {
        result.push_str(&format!("Output:\n{}\n", finished.stdout.text()));
    }
    if !finished.stderr.is_empty() {
        result.push_str(&format!("\nErrors/Warnings:\n{}", finished.stderr.text()));
    }

    if finished.status.is_some_and(|status| status.success()) {
        success_result(result)
    } else {
        error_result(&result)
    }
}

#[derive(Default)]
struct ProjectStats {
    total_files: usize,
    total_dirs: usize,
    total_lines: usize,
    total_size: u64,
    files_by_type: HashMap<String, usize>,
    lines_by_type: HashMap<String, usize>,
}

/// Maximum recursion depth for stats collection (security: prevent DoS)
const MAX_STATS_DEPTH: usize = 50;

const MAX_FILE_SIZE_FOR_LINES: u64 = 10 * 1024 * 1024;

fn collect_stats(path: &Path, stats: &mut ProjectStats, depth: usize) {
    // Security: Prevent unbounded recursion
    if depth > MAX_STATS_DEPTH {
        return;
    }

    // Security: Skip symlinks to prevent escape attacks
    if path.is_symlink() {
        return;
    }

    if path.is_dir() {
        let dir_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if matches!(
            dir_name,
            "node_modules"
                | "target"
                | ".git"
                | "__pycache__"
                | "venv"
                | ".venv"
                | "dist"
                | "build"
                | ".next"
        ) {
            return;
        }

        stats.total_dirs += 1;

        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                collect_stats(&entry.path(), stats, depth + 1);
            }
        }
    } else if path.is_file() {
        stats.total_files += 1;

        let file_size = path.metadata().map(|m| m.len()).unwrap_or(0);
        stats.total_size += file_size;

        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("(none)")
            .to_lowercase();

        *stats.files_by_type.entry(ext.clone()).or_insert(0) += 1;

        // Count lines for source files (with size limit for security)
        if is_source_extension(&ext) && file_size <= MAX_FILE_SIZE_FOR_LINES {
            if let Ok(content) = std::fs::read_to_string(path) {
                let lines = content.lines().count();
                stats.total_lines += lines;
                *stats.lines_by_type.entry(ext).or_insert(0) += lines;
            }
        }
    }
}

fn is_source_extension(ext: &str) -> bool {
    matches!(
        ext,
        "rs" | "py"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "go"
            | "java"
            | "kt"
            | "c"
            | "cpp"
            | "h"
            | "hpp"
            | "rb"
            | "php"
            | "swift"
            | "scala"
            | "cs"
            | "vue"
            | "svelte"
    )
}

fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;

    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} bytes", bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust_project(files: &[&str]) -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let manifest = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\n[workspace]\n";
        std::fs::write(temp.path().join("Cargo.toml"), manifest).unwrap();
        for file in files {
            let path = temp.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        temp
    }

    #[test]
    fn rust_test_files_become_cargo_selections() {
        let cases = [
            ("tests/cli.rs", vec!["--test", "cli"]),
            ("tests/e2e/main.rs", vec!["--test", "e2e"]),
            ("src/lib.rs", vec!["--lib"]),
            ("src/main.rs", vec!["--bins"]),
            ("src/bin/tool.rs", vec!["--bin", "tool"]),
            ("src/bin/other/main.rs", vec!["--bin", "other"]),
            ("src/git/diff.rs", vec!["--", "git::diff::"]),
            ("./src/git/mod.rs", vec!["--", "git::"]),
        ];
        let files: Vec<_> = cases.iter().map(|(path, _)| *path).collect();
        let project = rust_project(&files);

        for (path, expected) in cases {
            let args = rust_test_args(project.path(), path, None);
            assert_eq!(args.unwrap(), expected, "{path}");
        }
        for (path, expected) in [
            ("tests", vec!["--test", "*"]),
            ("tests/e2e", vec!["--test", "e2e"]),
            ("src/git/", vec!["--", "git::"]),
            ("src/bin/other", vec!["--bin", "other"]),
        ] {
            let args = rust_test_args(project.path(), path, None);
            assert_eq!(args.unwrap(), expected, "{path}");
        }
        let absolute = project.path().join("tests/cli.rs");
        let args = rust_test_args(project.path(), absolute.to_str().unwrap(), None);
        assert_eq!(args.unwrap(), ["--test", "cli"]);
    }

    #[test]
    fn rust_test_paths_without_a_selection_are_refused() {
        let files = [
            "tests/e2e/git.rs",
            "crates/a/src/b.rs",
            "README.md",
            "src/bin/tool/helper.rs",
        ];
        let project = rust_project(&files);

        for path in files.into_iter().chain(["src", "src/bin", "crates/a"]) {
            let error = rust_test_args(project.path(), path, None).unwrap_err();
            assert!(error.contains("`filter`"), "{path}: {error}");
        }
        for path in ["tests/typo.rs", "src/typo", "typo.rs"] {
            let error = rust_test_args(project.path(), path, None).unwrap_err();
            assert!(error.contains("No such file"), "{path}: {error}");
        }
    }

    #[test]
    fn rust_test_names_are_passed_through() {
        let project = rust_project(&["src/git/diff.rs"]);

        let args = rust_test_args(project.path(), "git::diff", None);
        assert_eq!(args.unwrap(), ["--", "git::diff"]);
        let args = rust_test_args(project.path(), "src/git/diff.rs", Some("parses"));
        assert!(args.unwrap().is_empty());
    }

    #[test]
    fn rust_lint_leaves_the_path_out() {
        let project = rust_project(&["src/lib.rs"]);

        let result = run_lint(project.path(), Some("src/lib.rs"), false, None);
        assert!(
            result.content[0]
                .text
                .starts_with("Lint Command: cargo clippy\n"),
            "{}",
            result.content[0].text
        );
    }

    #[test]
    fn a_command_that_never_ends_is_stopped() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("Makefile"), "hang:\n\t@sleep 300\n").unwrap();
        if Command::new("make").arg("--version").output().is_err() {
            return;
        }

        let result = run_build(project.path(), Some("make hang"), Some(1));

        assert_eq!(result.is_error, Some(true));
        let text = &result.content[0].text;
        assert!(text.contains("Stopped after 1 seconds"), "{text}");
    }
}
