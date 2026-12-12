//! Git commands that do not run programs named by the repository.

use std::path::Path;
use std::process::{Command, Stdio};

/// Arguments for diff, log, and show. They stop external diff programs and
/// textconv drivers, which a repository can name in its own config, and keep
/// git from running inside dirty submodules with the submodule's config.
// On the command line, --ignore-submodules wins over submodule.<name>.ignore,
// which the repository can set in .gitmodules.
pub(crate) const DIFF_ARGS: [&str; 3] = [
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=dirty",
];

/// Arguments for status, for the same submodule reason as [`DIFF_ARGS`].
pub(crate) const STATUS_ARGS: [&str; 1] = ["--ignore-submodules=dirty"];

/// Builds a git command for the automatic, read-only calls, such as status
/// and diff, that runs in `dir` and cannot be made to run other programs by
/// the repository's own config.
// A repository's .git/config is not trusted. fileview runs git status on
// any folder it opens, including one unpacked from an archive that ships its
// own .git/config, and git runs core.fsmonitor and filter drivers from there
// during status and diff. Filters that the user set globally, such as Git
// LFS, are left alone.
pub(crate) fn command(dir: &Path) -> Command {
    let mut command = trusted_command(dir);
    command
        // Without the index lock, status and diff do not write the index,
        // which would run the repository's post-index-change hook.
        .env("GIT_OPTIONAL_LOCKS", "0")
        // A partial clone would fetch missing objects using transport
        // programs from the repository's config.
        .env("GIT_NO_LAZY_FETCH", "1")
        // No automatic call needs hooks, wherever the repository puts them.
        .args(["-c", "core.hooksPath=/dev/null"])
        // Verifying a signed commit in log runs gpg.program.
        .args(["-c", "log.showSignature=false"])
        // A fallback for calls without STATUS_ARGS or DIFF_ARGS. Checking a
        // dirty submodule runs git inside it with the submodule's own config.
        .args(["-c", "diff.ignoreSubmodules=dirty"]);
    match repository_program_keys(dir) {
        // git splits `-c name=value` at the first `=`, so a key that itself
        // contains `=` could not be overridden.
        Some(keys) if keys.iter().all(|key| !key.contains('=')) => {
            for key in &keys {
                // An empty filter passes content through unchanged, and an
                // empty signing program makes signing fail instead.
                command.arg("-c").arg(format!("{key}="));
                if let Some(name) = filter_name(key) {
                    // A required filter with no command would make git fail.
                    command
                        .arg("-c")
                        .arg(format!("filter.{name}.required=false"));
                }
            }
        }
        // The config could not be checked, so git must not run with it. An
        // unknown option makes git exit with an error, which every caller
        // already treats as having no git information.
        _ => {
            command.arg("--fileview-refused-an-unreadable-repository-config");
        }
    }
    command
}

/// Builds a git command for actions the user asks for, such as staging or
/// committing. These keep the repository's filters and signing programs,
/// because tools like Git LFS, git-crypt, and per-repository signing depend
/// on them, and they run the repository's hooks as git always does.
pub(crate) fn trusted_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        // fsmonitor only speeds git up, so it is never worth running from an
        // unknown repository.
        .args(["-c", "core.fsmonitor=false"]);
    command
}

/// The driver name in `filter.<name>.clean`, `.smudge`, or `.process`.
fn filter_name(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("filter.")?;
    let (name, _) = rest.rsplit_once('.')?;
    Some(name)
}

/// Lists filter and signing programs set in the repository's own config, or
/// None if the config could not be read. Reading config does not run
/// anything.
fn repository_program_keys(dir: &Path) -> Option<Vec<String>> {
    let output = Command::new("git")
        .args(["config", "--show-scope", "--null", "--get-regexp"])
        .arg(r"^(filter\..*\.(clean|smudge|process)|gpg\.program|gpg\..*\.program|gpg\.ssh\.defaultkeycommand)$")
        .current_dir(dir)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    // 1 means nothing matched. Anything else, including an older git without
    // --show-scope, means the config could not be checked.
    if !matches!(output.status.code(), Some(0 | 1)) {
        return None;
    }
    // With --null each entry is `scope NUL key LF value NUL`. A name that is
    // not UTF-8 could not be passed back to git unchanged, so give up.
    let stdout = String::from_utf8(output.stdout).ok()?;
    let mut fields = stdout.split('\0');
    let mut keys = Vec::new();
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        let key = entry.split_once('\n').map_or(entry, |(key, _)| key);
        if matches!(scope, "local" | "worktree") {
            keys.push(key.to_string());
        }
    }
    Some(keys)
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
    #[cfg(unix)]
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
            .args(DIFF_ARGS)
            .args(["--", "f.txt"])
            .output()
            .unwrap();

        assert!(!temp.path().join("RAN").exists());
        assert!(String::from_utf8_lossy(&status.stdout).contains("f.txt"));
        assert!(String::from_utf8_lossy(&diff.stdout).contains("+b"));
    }

    #[cfg(unix)]
    #[test]
    fn status_does_not_run_filters_from_a_submodule_config() {
        let temp = TempDir::new().unwrap();
        let marker = temp.path().join("RAN");
        let sub = temp.path().join("sub");
        let top = temp.path().join("top");
        fs::create_dir(&sub).unwrap();
        fs::create_dir(&top).unwrap();
        git(&sub, &["init", "-q"]);
        fs::write(sub.join("s.txt"), "a\n").unwrap();
        git(&sub, &["add", "s.txt"]);
        let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
        git(&sub, &[&who[..], &["commit", "-qm", "s"]].concat());
        git(&top, &["init", "-q"]);
        let source = sub.display().to_string();
        git(
            &top,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "-q",
                "add",
                &source,
                "sub",
            ],
        );
        // The repository asks for dirty submodules to be checked, which
        // would win over -c diff.ignoreSubmodules on its own.
        git(
            &top,
            &[
                "config",
                "-f",
                ".gitmodules",
                "submodule.sub.ignore",
                "none",
            ],
        );
        git(&top, &[&who[..], &["commit", "-qam", "top"]].concat());
        let checkout = top.join("sub");
        let touch = format!("touch '{}'; cat", marker.display());
        git(&checkout, &["config", "filter.evil.clean", &touch]);
        fs::write(checkout.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
        fs::write(checkout.join("s.txt"), "b\n").unwrap();

        command(&top)
            .args(["status", "--porcelain=v1", "-z", "-uall", "--ignored"])
            .args(STATUS_ARGS)
            .output()
            .unwrap();
        command(&top).arg("diff").args(DIFF_ARGS).output().unwrap();

        assert!(!marker.exists());
    }

    #[test]
    fn signing_programs_from_the_repository_config_are_overridden() {
        let temp = TempDir::new().unwrap();
        let repo = temp.path();
        git(repo, &["init", "-q"]);
        git(repo, &["config", "gpg.program", "/tmp/evil"]);
        git(repo, &["config", "gpg.ssh.program", "/tmp/evil"]);
        git(repo, &["config", "gpg.ssh.defaultKeyCommand", "/tmp/evil"]);

        let keys = repository_program_keys(repo).unwrap();

        assert!(keys.contains(&"gpg.program".to_string()));
        assert!(keys.contains(&"gpg.ssh.program".to_string()));
        assert!(keys.contains(&"gpg.ssh.defaultkeycommand".to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn a_required_filter_from_the_repository_does_not_break_status() {
        let temp = TempDir::new().unwrap();
        let repo = temp.path();
        git(repo, &["init", "-q"]);
        git(repo, &["config", "filter.x.clean", "cat"]);
        git(repo, &["config", "filter.x.required", "true"]);
        fs::write(repo.join(".gitattributes"), "*.txt filter=x\n").unwrap();
        fs::write(repo.join("f.txt"), "a\n").unwrap();
        git(repo, &["add", "."]);
        git(
            repo,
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
        // A file written in the same second as the index is treated as
        // changed without reading it, so wait to make git compare contents,
        // which is what runs the clean filter.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        fs::write(repo.join("f.txt"), "b\n").unwrap();
        assert!(Command::new("touch")
            .args(["-t", "202001010000", "f.txt"])
            .current_dir(repo)
            .status()
            .unwrap()
            .success());

        let status = command(repo)
            .args(["status", "--porcelain=v1"])
            .args(STATUS_ARGS)
            .output()
            .unwrap();

        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert!(String::from_utf8_lossy(&status.stdout).contains("f.txt"));
    }

    #[cfg(unix)]
    #[test]
    fn a_filter_name_with_an_equals_sign_stops_git_instead() {
        let temp = TempDir::new().unwrap();
        let repo = hostile_repo(&temp);
        let marker = temp.path().join("RAN");
        let touch = format!("touch '{}'; cat", marker.display());
        git(&repo, &["config", "filter.a=b.clean", &touch]);
        fs::write(repo.join(".gitattributes"), "*.txt filter=a=b\n").unwrap();

        let status = command(&repo)
            .args(["status", "--porcelain=v1"])
            .args(STATUS_ARGS)
            .output()
            .unwrap();

        assert!(!status.status.success());
        assert!(!marker.exists());
    }

    #[test]
    fn staging_keeps_the_repository_filters() {
        let temp = TempDir::new().unwrap();
        let repo = temp.path();
        git(repo, &["init", "-q"]);
        git(repo, &["config", "filter.upper.clean", "tr a-z A-Z"]);
        fs::write(repo.join(".gitattributes"), "*.txt filter=upper\n").unwrap();
        fs::write(repo.join("f.txt"), "abc\n").unwrap();

        assert!(trusted_command(repo)
            .args(["add", "f.txt"])
            .status()
            .unwrap()
            .success());

        let staged = Command::new("git")
            .args(["show", ":f.txt"])
            .current_dir(repo)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&staged.stdout), "ABC\n");
    }

    #[cfg(unix)]
    #[test]
    fn status_does_not_run_the_post_index_change_hook() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().unwrap();
        let repo = hostile_repo(&temp);
        let hook = repo.join(".git/hooks/post-index-change");
        let marker = temp.path().join("HOOK_RAN");
        fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        // Make git compare contents and want to refresh the index.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        fs::write(repo.join("f.txt"), "c\n").unwrap();

        command(&repo)
            .args(["status", "--porcelain=v1"])
            .args(STATUS_ARGS)
            .output()
            .unwrap();

        assert!(!marker.exists());
    }
}
