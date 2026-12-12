//! Git commands that do not run programs named by the repository.

use std::path::Path;
use std::process::{Command, Stdio};

/// Arguments for diff, log, and show that stop external diff programs and
/// textconv drivers, which a repository can name in its own config.
pub(crate) const NO_DIFF_PROGRAMS: [&str; 2] = ["--no-ext-diff", "--no-textconv"];

/// Builds a git command that runs in `dir` and cannot be made to run other
/// programs by the repository's own config.
// A repository's .git/config is not trusted. fileview runs git status on
// any folder it opens, including one unpacked from an archive that ships its
// own .git/config, and git runs core.fsmonitor and filter drivers from there
// during status and diff. Filters that the user set globally, such as Git
// LFS, are left alone.
pub(crate) fn command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .args(["-c", "core.fsmonitor=false"]);
    for key in repository_filter_commands(dir) {
        // An empty command turns the filter into a pass-through.
        command.arg("-c").arg(format!("{key}="));
    }
    command
}

/// Lists filter commands set in the repository's own config. Reading config
/// does not run anything.
fn repository_filter_commands(dir: &Path) -> Vec<String> {
    let Ok(output) = Command::new("git")
        .args(["config", "--show-scope", "--null", "--get-regexp"])
        .arg(r"^filter\..*\.(clean|smudge|process)$")
        .current_dir(dir)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    // With --null each entry is `scope NUL key LF value NUL`.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut fields = stdout.split('\0');
    let mut keys = Vec::new();
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        let key = entry.split_once('\n').map_or(entry, |(key, _)| key);
        if matches!(scope, "local" | "worktree") {
            keys.push(key.to_string());
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn git(dir: &Path, args: &[&str]) {
        assert!(Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success());
    }

    /// A repository whose own config names programs that would create a
    /// marker file, with one committed file that is then modified.
    fn hostile_repo(temp: &TempDir) -> std::path::PathBuf {
        let repo = temp.path().join("repo");
        let marker = temp.path().join("RAN");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        fs::write(repo.join("f.txt"), "a\n").unwrap();
        git(&repo, &["add", "f.txt"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "init",
            ],
        );
        let touch = format!("touch '{}'; false", marker.display());
        git(&repo, &["config", "core.fsmonitor", &touch]);
        let touch = format!("touch '{}'; cat", marker.display());
        git(&repo, &["config", "filter.evil.clean", &touch]);
        git(&repo, &["config", "diff.evil.textconv", &touch]);
        git(&repo, &["config", "diff.external", &touch]);
        fs::write(repo.join(".gitattributes"), "*.txt filter=evil diff=evil\n").unwrap();
        fs::write(repo.join("f.txt"), "b\n").unwrap();
        repo
    }

    #[cfg(unix)]
    #[test]
    fn status_and_diff_do_not_run_programs_from_the_repository_config() {
        let temp = TempDir::new().unwrap();
        let repo = hostile_repo(&temp);

        let status = command(&repo)
            .args(["status", "--porcelain=v1", "-z", "-uall", "--ignored"])
            .output()
            .unwrap();
        let diff = command(&repo)
            .arg("diff")
            .args(NO_DIFF_PROGRAMS)
            .args(["--", "f.txt"])
            .output()
            .unwrap();

        assert!(!temp.path().join("RAN").exists());
        assert!(String::from_utf8_lossy(&status.stdout).contains("f.txt"));
        assert!(String::from_utf8_lossy(&diff.stdout).contains("+b"));
    }
}
