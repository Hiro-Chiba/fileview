//! Code analysis handlers

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use regex::Regex;

use super::file::run_search;
use super::process::{self, Keep};
use super::{error_result, success_result, ToolCallResult};
use crate::mcp::security::validate_path;
use crate::workspace::INCOMPLETE;

#[derive(Debug, Clone, Copy)]
pub enum SymbolKind {
    Function,
    Class,
    Struct,
    Enum,
    Interface,
    Trait,
    Const,
    Type,
    Module,
    Variable,
}

impl SymbolKind {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Class => "class",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Interface => "interface",
            Self::Trait => "trait",
            Self::Const => "const",
            Self::Type => "type",
            Self::Module => "module",
            Self::Variable => "variable",
        }
    }
}

#[derive(Debug)]
pub struct CodeSymbol {
    pub kind: SymbolKind,
    pub name: String,
    pub line: usize,
    pub signature: Option<String>,
}

pub fn get_file_symbols(root: &Path, path: &str) -> ToolCallResult {
    let canonical = match validate_path(root, path) {
        Ok(p) => p,
        Err(e) => return error_result(&e.to_string()),
    };

    if canonical.is_dir() {
        return error_result("Path is a directory, not a file");
    }

    let content = match fs::read_to_string(&canonical) {
        Ok(c) => c,
        Err(e) => return error_result(&format!("Failed to read file: {}", e)),
    };

    let ext = canonical.extension().and_then(|e| e.to_str()).unwrap_or("");
    let symbols = extract_symbols(&content, ext);

    if symbols.is_empty() {
        return success_result(format!("No symbols found in {}", path));
    }

    let mut result = String::new();
    result.push_str(&format!(
        "Symbols in {} ({} found):\n\n",
        path,
        symbols.len()
    ));

    for symbol in symbols {
        if let Some(sig) = &symbol.signature {
            result.push_str(&format!(
                "  L{}: {} {} - {}\n",
                symbol.line,
                symbol.kind.as_str(),
                symbol.name,
                sig
            ));
        } else {
            result.push_str(&format!(
                "  L{}: {} {}\n",
                symbol.line,
                symbol.kind.as_str(),
                symbol.name
            ));
        }
    }

    success_result(result)
}

pub fn get_definitions(
    root: &Path,
    path: &str,
    line: Option<u32>,
    _column: Option<u32>,
) -> ToolCallResult {
    let canonical = match validate_path(root, path) {
        Ok(p) => p,
        Err(e) => return error_result(&e.to_string()),
    };

    if canonical.is_dir() {
        return error_result("Path is a directory, not a file");
    }

    let content = match fs::read_to_string(&canonical) {
        Ok(c) => c,
        Err(e) => return error_result(&format!("Failed to read file: {}", e)),
    };

    let ext = canonical.extension().and_then(|e| e.to_str()).unwrap_or("");
    let all_symbols = extract_symbols(&content, ext);

    let symbols: Vec<_> = if let Some(target_line) = line {
        all_symbols
            .into_iter()
            .filter(|s| {
                let diff = (s.line as i64 - target_line as i64).abs();
                diff <= 3
            })
            .collect()
    } else {
        all_symbols
            .into_iter()
            .filter(|s| {
                matches!(
                    s.kind,
                    SymbolKind::Function
                        | SymbolKind::Class
                        | SymbolKind::Struct
                        | SymbolKind::Trait
                        | SymbolKind::Interface
                )
            })
            .collect()
    };

    if symbols.is_empty() {
        return success_result(format!("No definitions found in {}", path));
    }

    let mut result = String::new();
    result.push_str(&format!("Definitions in {}:\n\n", path));

    for symbol in symbols {
        if let Some(line_content) = content.lines().nth(symbol.line.saturating_sub(1)) {
            result.push_str(&format!(
                "L{}: {} {}\n",
                symbol.line,
                symbol.kind.as_str(),
                symbol.name
            ));
            result.push_str(&format!("  {}\n\n", line_content.trim()));
        }
    }

    success_result(result)
}

pub fn get_references(root: &Path, path: &str, symbol: &str) -> ToolCallResult {
    let canonical = match validate_path(root, path) {
        Ok(p) => p,
        Err(e) => return error_result(&e.to_string()),
    };

    if canonical.is_dir() {
        return error_result("Path is a directory, not a file");
    }

    // `--` stops option parsing so a `-`-prefixed symbol is not read as a flag.
    let (cmd, args) = if Command::new("rg").arg("--version").output().is_ok() {
        ("rg", vec!["-n", "--no-heading", "-w", "--", symbol])
    } else {
        ("grep", vec!["-rn", "-w", "--", symbol])
    };

    let mut command = Command::new(cmd);
    command.args(&args).current_dir(root);
    let (found, incomplete) = match run_search(&mut command, symbol, MAX_REFERENCES) {
        Ok(found) => found,
        Err(e) => return error_result(&e),
    };
    if found.is_empty() {
        return success_result(format!("No references found for '{}'", symbol));
    }

    let mut result = format!(
        "References to '{}' ({} found):\n\n{}\n",
        symbol,
        found.total.min(MAX_REFERENCES),
        found.text()
    );
    if found.omitted() > 0 {
        result.push_str(&format!("\n... and {} more references", found.omitted()));
    }
    if incomplete {
        result.push_str(&format!("\n{INCOMPLETE}"));
    }
    success_result(result)
}

const MAX_REFERENCES: usize = 50;

/// Best-effort diagnostics that try a language-specific tool for the file type.
pub fn get_diagnostics(root: &Path, path: &str) -> ToolCallResult {
    let canonical = match validate_path(root, path) {
        Ok(p) => p,
        Err(e) => return error_result(&e.to_string()),
    };

    if canonical.is_dir() {
        return error_result("Path is a directory, not a file");
    }

    let ext = canonical.extension().and_then(|e| e.to_str()).unwrap_or("");

    let mut command = match ext {
        "rs" => {
            let mut command = Command::new("cargo");
            command.args(["check", "--message-format=short"]);
            command
        }
        // The canonical (absolute) path is passed so a `-`-prefixed name
        // cannot be parsed as a flag.
        "py" if is_installed("ruff", &["--version"]) => {
            let mut command = Command::new("ruff");
            command.arg("check").arg(&canonical);
            command
        }
        "py" if is_installed("flake8", &["--version"]) => {
            let mut command = Command::new("flake8");
            command.arg(&canonical);
            command
        }
        "py" => {
            return success_result("No Python linter found (install ruff or flake8)".to_string());
        }
        "ts" | "tsx" => {
            let mut command = Command::new("npx");
            command.args(["tsc", "--noEmit"]).arg(&canonical);
            command
        }
        "js" | "jsx" if is_installed("npx", &["eslint", "--version"]) => {
            let mut command = Command::new("npx");
            command
                .args(["eslint", "--format", "compact"])
                .arg(&canonical);
            command
        }
        "js" | "jsx" => return success_result("ESLint not found".to_string()),
        _ => {
            return success_result(format!("No diagnostic tool available for .{} files", ext));
        }
    };
    command.current_dir(root);

    let limit = DIAGNOSTICS_TIMEOUT;
    let finished = match process::run(&mut command, limit, Keep::all(), Keep::all()) {
        Ok(finished) => finished,
        Err(e) => return error_result(&format!("Failed to run diagnostic tool: {}", e)),
    };
    if finished.status.is_none() {
        return error_result(&format!(
            "Diagnostics stopped after {} seconds without finishing",
            DIAGNOSTICS_TIMEOUT.as_secs()
        ));
    }
    let output = if finished.stdout.is_empty() {
        finished.stderr.text()
    } else {
        finished.stdout.text()
    };
    if output.trim().is_empty() {
        success_result(format!("No diagnostics for {}", path))
    } else {
        success_result(format!("Diagnostics for {}:\n\n{}", path, output))
    }
}

const DIAGNOSTICS_TIMEOUT: Duration = Duration::from_secs(600);

const VERSION_TIMEOUT: Duration = Duration::from_secs(60);

fn is_installed(program: &str, version_args: &[&str]) -> bool {
    let mut command = Command::new(program);
    command.args(version_args);
    process::run(&mut command, VERSION_TIMEOUT, Keep::head(0), Keep::head(0)).is_ok()
}

pub fn extract_symbols(content: &str, ext: &str) -> Vec<CodeSymbol> {
    match ext {
        "rs" => extract_rust_symbols(content),
        "py" => extract_python_symbols(content),
        "ts" | "tsx" | "js" | "jsx" => extract_typescript_symbols(content),
        "go" => extract_go_symbols(content),
        "java" | "kt" => extract_java_symbols(content),
        _ => extract_generic_symbols(content),
    }
}

fn extract_symbols_with_patterns(
    content: &str,
    patterns: &[(&str, SymbolKind)],
    skip_dunder: bool,
) -> Vec<CodeSymbol> {
    let compiled: Vec<_> = patterns
        .iter()
        .filter_map(|(pattern, kind)| Regex::new(pattern).ok().map(|re| (re, *kind)))
        .collect();

    let mut symbols = Vec::new();

    for (line_num, line) in content.lines().enumerate() {
        for (re, kind) in &compiled {
            if let Some(caps) = re.captures(line) {
                if let Some(name) = caps.get(1) {
                    let name_str = name.as_str();
                    if skip_dunder && name_str.starts_with("__") && name_str.ends_with("__") {
                        continue;
                    }
                    symbols.push(CodeSymbol {
                        kind: *kind,
                        name: name_str.to_string(),
                        line: line_num + 1,
                        signature: Some(line.trim().to_string()),
                    });
                    break;
                }
            }
        }
    }

    symbols
}

fn extract_rust_symbols(content: &str) -> Vec<CodeSymbol> {
    let patterns: &[(&str, SymbolKind)] = &[
        (r"^\s*(?:pub\s+)?fn\s+(\w+)", SymbolKind::Function),
        (r"^\s*(?:pub\s+)?struct\s+(\w+)", SymbolKind::Struct),
        (r"^\s*(?:pub\s+)?enum\s+(\w+)", SymbolKind::Enum),
        (r"^\s*(?:pub\s+)?trait\s+(\w+)", SymbolKind::Trait),
        (r"^\s*(?:pub\s+)?type\s+(\w+)", SymbolKind::Type),
        (r"^\s*(?:pub\s+)?const\s+(\w+)", SymbolKind::Const),
        (r"^\s*(?:pub\s+)?mod\s+(\w+)", SymbolKind::Module),
    ];
    extract_symbols_with_patterns(content, patterns, false)
}

fn extract_python_symbols(content: &str) -> Vec<CodeSymbol> {
    let patterns: &[(&str, SymbolKind)] = &[
        (r"^def\s+(\w+)", SymbolKind::Function),
        (r"^class\s+(\w+)", SymbolKind::Class),
        (r"^\s{4}def\s+(\w+)", SymbolKind::Function), // Method
        (r"^(\w+)\s*=", SymbolKind::Variable),        // Top-level variable
    ];
    extract_symbols_with_patterns(content, patterns, true) // skip dunder
}

fn extract_typescript_symbols(content: &str) -> Vec<CodeSymbol> {
    let patterns: &[(&str, SymbolKind)] = &[
        (r"^\s*(?:export\s+)?function\s+(\w+)", SymbolKind::Function),
        (r"^\s*(?:export\s+)?class\s+(\w+)", SymbolKind::Class),
        (
            r"^\s*(?:export\s+)?interface\s+(\w+)",
            SymbolKind::Interface,
        ),
        (r"^\s*(?:export\s+)?type\s+(\w+)", SymbolKind::Type),
        (r"^\s*(?:export\s+)?enum\s+(\w+)", SymbolKind::Enum),
        (
            r"^\s*(?:export\s+)?const\s+(\w+)\s*=\s*(?:async\s+)?\(",
            SymbolKind::Function,
        ),
    ];
    extract_symbols_with_patterns(content, patterns, false)
}

fn extract_go_symbols(content: &str) -> Vec<CodeSymbol> {
    let patterns: &[(&str, SymbolKind)] = &[
        (r"^func\s+(?:\([^)]+\)\s+)?(\w+)", SymbolKind::Function),
        (r"^type\s+(\w+)\s+struct", SymbolKind::Struct),
        (r"^type\s+(\w+)\s+interface", SymbolKind::Interface),
        (r"^const\s+(\w+)", SymbolKind::Const),
        (r"^var\s+(\w+)", SymbolKind::Variable),
    ];
    extract_symbols_with_patterns(content, patterns, false)
}

fn extract_java_symbols(content: &str) -> Vec<CodeSymbol> {
    let patterns: &[(&str, SymbolKind)] = &[
        (
            r"^\s*(?:public|private|protected)?\s*class\s+(\w+)",
            SymbolKind::Class,
        ),
        (
            r"^\s*(?:public|private|protected)?\s*interface\s+(\w+)",
            SymbolKind::Interface,
        ),
        (
            r"^\s*(?:public|private|protected)?\s*enum\s+(\w+)",
            SymbolKind::Enum,
        ),
        (
            r"^\s*(?:public|private|protected)?\s*(?:static)?\s*(?:final)?\s*\w+\s+(\w+)\s*\([^)]*\)\s*\{",
            SymbolKind::Function,
        ),
    ];
    extract_symbols_with_patterns(content, patterns, false)
}

fn extract_generic_symbols(content: &str) -> Vec<CodeSymbol> {
    let patterns: &[(&str, SymbolKind)] = &[
        (
            r"^\s*(?:function|def|fn|func)\s+(\w+)",
            SymbolKind::Function,
        ),
        (r"^\s*class\s+(\w+)", SymbolKind::Class),
    ];
    extract_symbols_with_patterns(content, patterns, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_references_reports_an_invalid_pattern_as_an_error() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("a.rs"), "fn main() {}\n").unwrap();

        let invalid = get_references(temp.path(), "a.rs", "[");
        assert_eq!(invalid.is_error, Some(true));
        assert!(invalid.content[0].text.starts_with("Search error: "));

        let absent = get_references(temp.path(), "a.rs", "absent");
        assert_eq!(absent.is_error, None);
        assert!(absent.content[0].text.starts_with("No references found"));
    }
}
