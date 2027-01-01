//! File operation handlers

use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use regex::Regex;

use super::process::{self, Excerpt, Keep};
use super::{error_result, success_result, ToolCallResult, ToolContent};
use crate::mcp::security::{
    is_sensitive_path, is_sensitive_target, truncate_entry_name, validate_delete_path,
    validate_new_path, validate_path,
};
use crate::util::{utf8_prefix, utf8_suffix};
use crate::workspace::INCOMPLETE;

pub fn list_directory(root: &Path, path: Option<&str>) -> ToolCallResult {
    let target = match path {
        Some(p) => match validate_path(root, p) {
            Ok(path) => path,
            Err(e) => return error_result(&e.to_string()),
        },
        None => root.to_path_buf(),
    };

    match fs::read_dir(&target) {
        Ok(entries) => {
            let mut items: Vec<String> = entries
                .filter_map(|e| e.ok())
                .map(|e| {
                    let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                    let name = truncate_entry_name(e.file_name().to_string_lossy().to_string());
                    if is_dir {
                        format!("{}/", name)
                    } else {
                        name
                    }
                })
                .collect();
            items.sort();

            success_result(items.join("\n"))
        }
        Err(e) => error_result(&format!("Failed to read directory: {}", e)),
    }
}

/// Maximum tree depth (prevent DoS from unbounded recursion)
const MAX_TREE_DEPTH: usize = 20;

pub fn get_tree(root: &Path, path: Option<&str>, depth: Option<usize>) -> ToolCallResult {
    let target = match path {
        Some(p) => match validate_path(root, p) {
            Ok(path) => path,
            Err(e) => return error_result(&e.to_string()),
        },
        None => root.to_path_buf(),
    };

    // Security: Limit depth to prevent DoS
    let safe_depth = depth
        .map(|d| d.min(MAX_TREE_DEPTH))
        .or(Some(MAX_TREE_DEPTH));

    let mut output = Vec::new();
    if let Err(e) = write_tree(&mut output, &target, safe_depth) {
        return error_result(&format!("Failed to generate tree: {}", e));
    }

    success_result(String::from_utf8_lossy(&output).to_string())
}

fn write_tree<W: std::io::Write>(
    out: &mut W,
    path: &Path,
    depth: Option<usize>,
) -> std::io::Result<()> {
    writeln!(out, "{}", path.display())?;
    crate::integrate::tree::print_tree_recursive_pub(out, path, "", depth, 0, false)
}

/// Read a whole file, or up to `max_lines` lines from `start_line` (counted
/// from 1) on.
pub fn read_file(
    root: &Path,
    path: &str,
    start_line: Option<usize>,
    max_lines: Option<usize>,
) -> ToolCallResult {
    let canonical = match validate_path(root, path) {
        Ok(p) => p,
        Err(e) => return error_result(&e.to_string()),
    };

    if canonical.is_dir() {
        return error_result("Path is a directory, not a file");
    }

    let content = if start_line.is_none() && max_lines.is_none() {
        fs::read_to_string(&canonical)
    } else {
        let start = start_line.unwrap_or(1).max(1);
        read_lines(&canonical, start, max_lines.unwrap_or(usize::MAX))
    };
    match content {
        Ok(content) => success_result(content),
        Err(e) => error_result(&format!("Failed to read file: {}", e)),
    }
}

fn read_lines(path: &Path, start: usize, max_lines: usize) -> io::Result<String> {
    let mut reader = BufReader::new(fs::File::open(path)?);
    for passed in 0..start - 1 {
        if reader.skip_until(b'\n')? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("start_line {start} is past the end, the file has {passed} lines"),
            ));
        }
    }

    let mut content = String::new();
    let mut lines = 0;
    while lines < max_lines && reader.read_line(&mut content)? > 0 {
        lines += 1;
    }
    if !reader.fill_buf()?.is_empty() {
        content.push_str(&format!(
            "\n... (more lines follow; pass start_line={} to read on)",
            start + lines
        ));
    }
    Ok(content)
}

pub fn read_files(root: &Path, paths: &[&str]) -> ToolCallResult {
    let mut results = Vec::new();
    let mut success_count = 0;
    let mut error_count = 0;

    for path in paths {
        match validate_path(root, path) {
            Ok(canonical) => {
                if canonical.is_dir() {
                    results.push(format!("--- {} ---\nError: Path is a directory\n", path));
                    error_count += 1;
                    continue;
                }

                match fs::read_to_string(&canonical) {
                    Ok(content) => {
                        results.push(format!("--- {} ---\n{}\n", path, content));
                        success_count += 1;
                    }
                    Err(e) => {
                        results.push(format!("--- {} ---\nError: {}\n", path, e));
                        error_count += 1;
                    }
                }
            }
            Err(e) => {
                results.push(format!("--- {} ---\nError: {}\n", path, e));
                error_count += 1;
            }
        }
    }

    let summary = format!(
        "Read {} file(s) successfully, {} error(s)\n\n",
        success_count, error_count
    );

    ToolCallResult {
        content: vec![ToolContent::text(format!(
            "{}{}",
            summary,
            results.join("\n")
        ))],
        is_error: if error_count > 0 && success_count == 0 {
            Some(true)
        } else {
            None
        },
    }
}

pub fn write_file(root: &Path, path: &str, content: &str, create_dirs: bool) -> ToolCallResult {
    let target = match validate_new_path(root, path) {
        Ok(p) => p,
        Err(e) => return error_result(&e.to_string()),
    };

    // Refuse sensitive files (a planted git hook would run on the next git
    // command). The raw argument and the resolved target are both checked, and
    // both relative to the root to avoid false positives on the root itself.
    if is_sensitive_path(Path::new(path)) || is_sensitive_target(root, &target) {
        return error_result(&format!("Refusing to write to sensitive path: {}", path));
    }

    if create_dirs {
        if let Some(parent) = target.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                return error_result(&format!("Failed to create directories: {}", e));
            }
        }
    }

    match fs::write(&target, content) {
        Ok(_) => {
            let bytes = content.len();
            success_result(format!("Successfully wrote {} bytes to {}", bytes, path))
        }
        Err(e) => error_result(&format!("Failed to write file: {}", e)),
    }
}

pub fn delete_file(root: &Path, path: &str, recursive: bool, use_trash: bool) -> ToolCallResult {
    let canonical = match validate_delete_path(root, path) {
        Ok(p) => p,
        Err(e) => return error_result(&e.to_string()),
    };

    if let Ok(root_canonical) = root.canonicalize() {
        if canonical == root_canonical {
            return error_result("Cannot delete root directory");
        }
    }

    // Refuse sensitive files. Check the relative path to avoid false positives.
    if is_sensitive_path(Path::new(path)) || is_sensitive_target(root, &canonical) {
        return error_result(&format!("Refusing to delete sensitive path: {}", path));
    }

    let is_dir = canonical.is_dir();

    if use_trash {
        match trash::delete(&canonical) {
            Ok(_) => success_result(format!("Moved to trash: {}", path)),
            Err(e) => error_result(&format!("Failed to move to trash: {}", e)),
        }
    } else if is_dir {
        if recursive {
            match fs::remove_dir_all(&canonical) {
                Ok(_) => success_result(format!("Deleted directory: {}", path)),
                Err(e) => error_result(&format!("Failed to delete directory: {}", e)),
            }
        } else {
            match fs::remove_dir(&canonical) {
                Ok(_) => success_result(format!("Deleted empty directory: {}", path)),
                Err(e) => error_result(&format!("Failed to delete directory (not empty?): {}", e)),
            }
        }
    } else {
        match fs::remove_file(&canonical) {
            Ok(_) => success_result(format!("Deleted file: {}", path)),
            Err(e) => error_result(&format!("Failed to delete file: {}", e)),
        }
    }
}

/// Maximum search pattern length (prevent ReDoS)
const MAX_SEARCH_PATTERN_LEN: usize = 500;

pub fn search_code(root: &Path, pattern: &str, path: Option<&str>) -> ToolCallResult {
    // Security: Validate pattern length to prevent ReDoS
    if pattern.len() > MAX_SEARCH_PATTERN_LEN {
        return error_result(&format!(
            "Search pattern too long (max {} chars)",
            MAX_SEARCH_PATTERN_LEN
        ));
    }

    // Security: Reject patterns with null bytes
    if pattern.contains('\0') {
        return error_result("Search pattern contains invalid characters");
    }

    // `--` stops option parsing so a `-`-prefixed pattern (e.g. `rg --pre`)
    // cannot be smuggled in as a flag.
    let (cmd, args) = if Command::new("rg").arg("--version").output().is_ok() {
        ("rg", vec!["-n", "--no-heading", "--", pattern])
    } else {
        ("grep", vec!["-rn", "--", pattern])
    };

    let search_path = match path {
        Some(p) => match validate_path(root, p) {
            Ok(path) => path,
            Err(e) => return error_result(&e.to_string()),
        },
        None => root.to_path_buf(),
    };

    let mut command = Command::new(cmd);
    command.args(&args).arg(&search_path).current_dir(root);
    let (found, incomplete) = match run_search(&mut command, pattern, MAX_SEARCH_RESULTS) {
        Ok(found) => found,
        Err(e) => return error_result(&e),
    };
    if found.is_empty() {
        return success_result(format!("No matches found for pattern: {}", pattern));
    }

    let mut result = format!(
        "Search results for '{}' ({} matches):\n\n{}\n",
        pattern,
        found.total.min(MAX_SEARCH_RESULTS),
        found.text()
    );
    if found.omitted() > 0 {
        result.push_str(&format!(
            "\n... and {} more matches (showing first {})",
            found.omitted(),
            MAX_SEARCH_RESULTS
        ));
    }
    if incomplete {
        result.push_str(&format!("\n{INCOMPLETE}"));
    }
    success_result(result)
}

const MAX_SEARCH_RESULTS: usize = 100;

const SEARCH_TIMEOUT: Duration = Duration::from_secs(120);

/// Exit code of both `rg` and `grep` when the search ran and matched nothing.
/// Higher codes are failures, such as an invalid pattern.
const SEARCH_NO_MATCH: i32 = 1;

/// Run `rg` or `grep` and keep the first `limit` matches. The error is the
/// message for the caller. Matches found before a failure are still returned,
/// together with `true` because others may be missing.
pub(super) fn run_search(
    command: &mut Command,
    pattern: &str,
    limit: usize,
) -> Result<(Excerpt, bool), String> {
    let pattern = Regex::new(pattern).ok();
    let shorten = move |line: &str| shorten_match(line, pattern.as_ref());
    let finished = process::run(
        command,
        SEARCH_TIMEOUT,
        Keep::head(limit).shortened_by(shorten),
        Keep::head(20),
    )
    .map_err(|e| format!("Failed to run search: {}", e))?;
    match finished.status {
        None => Err(format!(
            "Search stopped after {} seconds without finishing. Search a smaller path.",
            SEARCH_TIMEOUT.as_secs()
        )),
        Some(status) => {
            let failed = !status.success() && status.code() != Some(SEARCH_NO_MATCH);
            if failed && finished.stdout.is_empty() {
                return Err(format!("Search error: {}", finished.stderr.text().trim()));
            }
            Ok((finished.stdout, failed))
        }
    }
}

/// Longest line shown whole. Source lines stay far below it, while a minified
/// file can hold megabytes in one line and fill the answer with one match.
const MAX_MATCH_LINE: usize = 2000;

/// Show only the surroundings of the match in a line over the limit, and say
/// where the whole line is.
fn shorten_match(line: &str, pattern: Option<&Regex>) -> Option<String> {
    if line.len() <= MAX_MATCH_LINE {
        return None;
    }
    // `path:12:text`, or `12:text` when a single file was searched.
    let location = Regex::new(r"^(?:.*?:)??(\d+):").ok()?.captures(line);
    let (text_start, number) = match &location {
        Some(found) => (found.get(0)?.end(), found.get(1)?.as_str()),
        None => (0, "1"),
    };
    let (location, text) = line.split_at(text_start);
    let found = pattern
        .and_then(|pattern| pattern.find(text))
        .map_or(0, |found| found.start());
    let around = MAX_MATCH_LINE / 2;
    let before = utf8_suffix(&text[..found], around);
    let after = utf8_prefix(&text[found..], around);
    Some(format!(
        "{location}... {before}{after} ... (shortened, the line has {} bytes; \
         read_file with start_line={number} and max_lines=1 returns all of it)",
        text.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn read_file_returns_the_requested_lines() {
        let temp = tempdir().unwrap();
        fs::write(temp.path().join("a.txt"), "1\n2\n3").unwrap();
        let read = |start, max| read_file(temp.path(), "a.txt", start, max);
        let text = |start, max| read(start, max).content[0].text.clone();

        assert_eq!(text(None, None), "1\n2\n3");
        assert_eq!(text(Some(3), None), "3");
        assert_eq!(text(Some(2), Some(2)), "2\n3");
        assert!(text(None, Some(1)).starts_with("1\n\n... (more lines follow"));
        assert!(text(None, Some(1)).contains("start_line=2 "));
        assert_eq!(read(Some(5), None).is_error, Some(true));
    }

    #[test]
    fn read_file_returns_large_files_whole() {
        let temp = tempdir().unwrap();
        let content = "line\n".repeat(200_000);
        fs::write(temp.path().join("large.txt"), &content).unwrap();

        let result = read_file(temp.path(), "large.txt", None, None);
        assert_eq!(result.content[0].text, content);
    }

    #[test]
    fn a_match_in_a_minified_line_is_shown_with_its_surroundings() {
        let temp = tempdir().unwrap();
        let minified = format!("{}needle(1);{}", "a".repeat(300_000), "b".repeat(300_000));
        fs::write(temp.path().join("app.js"), format!("first\n{minified}\n")).unwrap();

        let text = &search_code(temp.path(), "needle", None).content[0].text;
        assert!(text.len() < 3_000, "{}", text.len());
        assert!(text.contains("aaneedle(1);bb"), "{text}");
        assert!(text.contains("app.js:2:"), "{text}");
        assert!(
            text.contains("600010 bytes") && text.contains("start_line=2"),
            "{text}"
        );
    }

    #[test]
    fn search_code_reports_an_invalid_pattern_as_an_error() {
        let temp = tempdir().unwrap();
        fs::write(temp.path().join("a.rs"), "fn main() {}\n").unwrap();

        let invalid = search_code(temp.path(), "[", None);
        assert_eq!(invalid.is_error, Some(true));
        assert!(invalid.content[0].text.starts_with("Search error: "));

        let absent = search_code(temp.path(), "absent", None);
        assert_eq!(absent.is_error, None);
        assert!(absent.content[0].text.starts_with("No matches found"));

        let found = search_code(temp.path(), "main", None);
        assert_eq!(found.is_error, None);
        assert!(found.content[0].text.contains("fn main() {}"));
    }

    #[test]
    fn test_write_file_refuses_sensitive_path() {
        let temp = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();

        let result = write_file(&root, ".env", "SECRET=1", false);
        assert_eq!(result.is_error, Some(true));
        assert!(!root.join(".env").exists());
    }

    #[test]
    fn test_write_file_refuses_git_hook() {
        let temp = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join(".git/hooks")).unwrap();

        let result = write_file(&root, ".git/hooks/pre-commit", "#!/bin/sh\nevil", true);
        assert_eq!(result.is_error, Some(true));
        assert!(!root.join(".git/hooks/pre-commit").exists());
    }

    #[test]
    fn write_file_refuses_git_paths_however_they_are_spelled() {
        let temp = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join(".git/hooks")).unwrap();

        for path in [
            ".git//hooks/pre-commit",
            ".git/./hooks/pre-commit",
            "./.git/hooks/pre-commit",
            "src/../.git/hooks/pre-commit",
            ".GIT/hooks/pre-commit",
            ".git/./config",
            ".git/info/attributes",
        ] {
            let result = write_file(&root, path, "#!/bin/sh\nevil", true);
            assert_eq!(result.is_error, Some(true), "{path} was written");
        }
        assert!(!root.join(".git/hooks/pre-commit").exists());
        assert!(!root.join(".git/config").exists());
        assert!(!root.join(".git/info").exists());
    }

    #[cfg(unix)]
    #[test]
    fn write_file_refuses_a_symlinked_directory_that_points_into_git() {
        let temp = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join(".git/hooks")).unwrap();
        std::os::unix::fs::symlink(root.join(".git/hooks"), root.join("tools")).unwrap();

        let result = write_file(&root, "tools/pre-commit", "#!/bin/sh\nevil", false);
        assert_eq!(result.is_error, Some(true));
        assert!(!root.join(".git/hooks/pre-commit").exists());
    }

    #[test]
    fn delete_file_refuses_the_git_directory_itself() {
        let temp = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join(".git/hooks")).unwrap();

        for path in [".git", ".git/", "./.git", ".git//hooks"] {
            let result = delete_file(&root, path, true, false);
            assert_eq!(result.is_error, Some(true), "{path} was deleted");
        }
        assert!(root.join(".git/hooks").exists());
    }

    #[test]
    fn test_write_file_allows_normal_path() {
        let temp = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();

        let result = write_file(&root, "src/main.rs", "fn main() {}", true);
        assert_eq!(result.is_error, None);
        assert!(root.join("src/main.rs").exists());
    }

    #[test]
    fn test_write_file_allows_normal_path_under_sensitive_named_root() {
        // A project directory whose own name contains a trigger word (e.g.
        // "credentials") must not block writes to ordinary files inside it.
        let temp = tempdir().unwrap();
        let root = temp.path().join("credentials-app");
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();

        let result = write_file(&root, "src/main.rs", "fn main() {}", true);
        assert_eq!(result.is_error, None);
        assert!(root.join("src/main.rs").exists());
    }

    #[test]
    fn test_delete_file_refuses_sensitive_path() {
        let temp = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), "[core]").unwrap();

        let result = delete_file(&root, ".git/config", false, false);
        assert_eq!(result.is_error, Some(true));
        assert!(root.join(".git/config").exists());
    }

    #[cfg(unix)]
    #[test]
    fn test_write_file_refuses_symlink_outside_root() {
        use std::os::unix::fs::symlink;

        let temp = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let target = outside.path().join("target.txt");
        fs::write(&target, "original").unwrap();
        symlink(&target, root.join("alias.txt")).unwrap();

        let result = write_file(&root, "alias.txt", "changed", false);
        assert_eq!(result.is_error, Some(true));
        assert_eq!(fs::read_to_string(target).unwrap(), "original");
    }

    #[cfg(unix)]
    #[test]
    fn test_delete_file_removes_symlink_not_target() {
        use std::os::unix::fs::symlink;

        let temp = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let target = outside.path().join("target.txt");
        fs::write(&target, "keep").unwrap();
        let alias = root.join("alias.txt");
        symlink(&target, &alias).unwrap();

        let result = delete_file(&root, "alias.txt", false, false);
        assert_eq!(result.is_error, None);
        assert!(!alias.exists());
        assert_eq!(fs::read_to_string(target).unwrap(), "keep");
    }
}
