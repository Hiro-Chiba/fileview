//! Custom preview from external command

use ratatui::{
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use super::common::get_border_style;

/// The environment variable that carries the file path on Unix.
const PATH_VARIABLE: &str = "FILEVIEW_PREVIEW_FILE";

pub struct CustomPreview {
    pub lines: Vec<String>,
    /// The command that was executed
    pub command: String,
    pub scroll: usize,
}

impl CustomPreview {
    /// The command template can use $f as a placeholder for the file path.
    /// Security: File path is shell-escaped to prevent command injection.
    pub fn execute(command_template: &str, file_path: &std::path::Path) -> anyhow::Result<Self> {
        use std::process::Command;

        let output = if cfg!(target_os = "windows") {
            // Security: Shell-escape the file path to prevent command injection
            let escaped_path = Self::shell_escape(&file_path.display().to_string());
            let cmd = command_template.replace("$f", &escaped_path);
            let output = Command::new("cmd").args(["/C", &cmd]).output()?;
            (cmd, output)
        } else {
            // The path reaches the shell only as a variable, so no quoting in
            // the template can make the shell parse it as code.
            let cmd = Self::refer_to_path_variable(command_template);
            let output = Command::new("sh")
                .args(["-c", &cmd])
                .env(PATH_VARIABLE, file_path)
                .output()?;
            (cmd, output)
        };
        let (cmd, output) = output;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<String> = stdout.lines().map(String::from).collect();

        Ok(Self {
            lines,
            command: cmd,
            scroll: 0,
        })
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Replaces each `$f` with a quoted reference to [`PATH_VARIABLE`] that
    /// fits where it stands: bare, inside double quotes, or inside single
    /// quotes, also within `$(...)`. `$f` followed by a letter, digit, or `_`
    /// is another variable and is left alone.
    // Safety does not depend on reading the quotes right, because the path is
    // never part of the script. A misread only leaves the reference unquoted.
    fn refer_to_path_variable(template: &str) -> String {
        #[derive(Clone, Copy, PartialEq)]
        enum Context {
            Bare,
            Single,
            Double,
            Subshell,
        }
        let reference = format!("${{{PATH_VARIABLE}}}");
        let mut stack = vec![Context::Bare];
        let mut out = String::with_capacity(template.len());
        let mut chars = template.chars().peekable();
        while let Some(c) = chars.next() {
            let context = *stack.last().unwrap_or(&Context::Bare);
            let unquoted = matches!(context, Context::Bare | Context::Subshell);
            match c {
                '\\' if context != Context::Single => {
                    out.push(c);
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                    continue;
                }
                '\'' if unquoted => stack.push(Context::Single),
                '\'' if context == Context::Single => {
                    stack.pop();
                }
                '"' if unquoted => stack.push(Context::Double),
                '"' if context == Context::Double => {
                    stack.pop();
                }
                '(' if unquoted => stack.push(Context::Subshell),
                ')' if context == Context::Subshell => {
                    stack.pop();
                }
                '$' if context != Context::Single && chars.peek() == Some(&'(') => {
                    out.push(c);
                    out.extend(chars.next());
                    stack.push(Context::Subshell);
                    continue;
                }
                '$' if chars.peek() == Some(&'f') => {
                    let mut ahead = chars.clone();
                    ahead.next();
                    let is_name = ahead
                        .peek()
                        .is_some_and(|n| n.is_ascii_alphanumeric() || *n == '_');
                    if !is_name {
                        chars.next();
                        match context {
                            Context::Bare | Context::Subshell => {
                                out.push_str(&format!("\"{reference}\""))
                            }
                            Context::Double => out.push_str(&reference),
                            Context::Single => out.push_str(&format!("'\"{reference}\"'")),
                        }
                        continue;
                    }
                }
                _ => {}
            }
            out.push(c);
        }
        out
    }

    /// On Unix: wraps in single quotes and escapes embedded single quotes
    /// On Windows: wraps in double quotes and escapes embedded double quotes
    fn shell_escape(s: &str) -> String {
        if cfg!(target_os = "windows") {
            format!("\"{}\"", s.replace('"', "\\\""))
        } else {
            // Unix: use single quotes (safest) and handle embedded single quotes
            // Single quotes preserve everything literally except single quote itself
            // 'don'\''t' => don't
            format!("'{}'", s.replace('\'', "'\\''"))
        }
    }
}

pub fn render_custom_preview(
    frame: &mut Frame,
    preview: &CustomPreview,
    area: Rect,
    title: &str,
    focused: bool,
) {
    let visible_height = area.height.saturating_sub(2) as usize;
    let start = preview.scroll;
    let end = (start + visible_height).min(preview.lines.len());

    let lines: Vec<Line> = preview.lines[start..end]
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let line_num = start + i + 1;
            Line::from(vec![
                Span::styled(
                    format!("{:4} ", line_num),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::raw(line.as_str()),
            ])
        })
        .collect();

    let widget = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!(" {} ", title))
            .border_style(get_border_style(focused)),
    );

    frame.render_widget(widget, area);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// A file whose name would run commands if the shell parsed it.
    fn hostile_file(temp: &TempDir) -> std::path::PathBuf {
        let name = "a $(touch MARK) `touch MARK` ' \" ; touch MARK; b.txt";
        let path = temp.path().join(name);
        fs::write(&path, "hello\n").unwrap();
        path
    }

    #[test]
    fn the_path_is_not_parsed_by_the_shell_however_f_is_quoted() {
        let temp = TempDir::new().unwrap();
        let path = hostile_file(&temp);
        let marker = temp.path().join("MARK");

        for template in ["cat $f", "cat \"$f\"", "cat '$f'", "cd / && cat -- \"$f\""] {
            let result = std::process::Command::new("sh")
                .current_dir(temp.path())
                .args(["-c", &CustomPreview::refer_to_path_variable(template)])
                .env(PATH_VARIABLE, &path)
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&result.stdout),
                "hello\n",
                "{template}"
            );
            assert!(!marker.exists(), "{template}");
        }
    }

    #[test]
    fn execute_shows_the_output_of_the_command() {
        let temp = TempDir::new().unwrap();
        let path = hostile_file(&temp);

        // Run from the folder, so a command the name smuggled in would
        // leave its marker where the assertion looks.
        let preview =
            CustomPreview::execute("cd \"$(dirname -- \"$f\")\" && cat \"$f\"", &path).unwrap();

        assert_eq!(preview.lines, vec!["hello".to_string()]);
        assert!(!temp.path().join("MARK").exists());
    }

    #[test]
    fn f_is_quoted_to_fit_where_it_stands() {
        let v = format!("${{{PATH_VARIABLE}}}");
        assert_eq!(
            CustomPreview::refer_to_path_variable("a $f \"b $f\" 'c $f' \"$(d \"$f\")\""),
            format!("a \"{v}\" \"b {v}\" 'c '\"{v}\"'' \"$(d \"{v}\")\"")
        );
    }

    #[test]
    fn other_variables_that_start_with_f_are_left_alone() {
        assert_eq!(
            CustomPreview::refer_to_path_variable("echo $foo $f_x \\$f"),
            "echo $foo $f_x \\$f"
        );
    }
}
