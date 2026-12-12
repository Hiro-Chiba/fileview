use std::path::{Path, PathBuf};

/// Reject create/rename names like `../escape` or `/abs/path` that would write
/// outside the current directory.
fn check_component(name: &str) -> anyhow::Result<()> {
    crate::mcp::security::validate_component(name).map_err(|e| anyhow::anyhow!("{}", e))
}

pub fn create_file(parent: &Path, name: &str) -> anyhow::Result<PathBuf> {
    check_component(name)?;
    let path = parent.join(name);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| anyhow::anyhow!("Failed to create file '{}': {}", path.display(), e))?;
    Ok(path)
}

pub fn create_dir(parent: &Path, name: &str) -> anyhow::Result<PathBuf> {
    check_component(name)?;
    let path = parent.join(name);
    std::fs::create_dir(&path)
        .map_err(|e| anyhow::anyhow!("Failed to create directory '{}': {}", path.display(), e))?;
    Ok(path)
}

pub fn rename(path: &Path, new_name: &str) -> anyhow::Result<PathBuf> {
    check_component(new_name)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("Cannot determine parent directory for '{}'", path.display())
        })?;
    let new_path = parent.join(new_name);

    if new_path == path {
        return Ok(new_path);
    }
    if new_path.exists() && path.canonicalize().ok() != new_path.canonicalize().ok() {
        anyhow::bail!(
            "Cannot rename to '{}': destination already exists",
            new_name
        );
    }

    std::fs::rename(path, &new_path).map_err(|e| {
        anyhow::anyhow!(
            "Failed to rename '{}' to '{}': {}",
            path.display(),
            new_name,
            e
        )
    })?;
    Ok(new_path)
}

/// Moves to the trash rather than deleting permanently.
pub fn delete(path: &Path) -> anyhow::Result<()> {
    trash::delete(path).map_err(|e| anyhow::anyhow!("Failed to move to trash: {}", e))
}

pub fn copy_to(src: &Path, dest_dir: &Path) -> anyhow::Result<PathBuf> {
    let file_name = src
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("Cannot copy '{}': no filename", src.display()))?;
    if src.is_dir() {
        let source = src.canonicalize()?;
        let destination_dir = dest_dir.canonicalize()?;
        if destination_dir.starts_with(&source) {
            anyhow::bail!("Cannot copy directory '{}' into itself", src.display());
        }
    }

    let dest = get_unique_path(&dest_dir.join(file_name));
    copy_new(src, &dest)?;
    Ok(dest)
}

/// Move a file or directory into `dest_dir`, allocating a unique name (like
/// [`copy_to`]) so an existing same-named file is never silently overwritten.
pub fn move_to(src: &Path, dest_dir: &Path) -> anyhow::Result<PathBuf> {
    let file_name = src
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("Cannot move '{}': no filename", src.display()))?;
    let destination_dir = dest_dir.canonicalize()?;
    // Pasting back into the same folder would otherwise rename the item to
    // name_1, because the item itself already holds the name.
    if src.parent().and_then(|p| p.canonicalize().ok()).as_ref() == Some(&destination_dir) {
        return Ok(src.to_path_buf());
    }
    if src.is_dir() && destination_dir.starts_with(src.canonicalize()?) {
        anyhow::bail!("Cannot move directory '{}' into itself", src.display());
    }

    let dest = get_unique_path(&dest_dir.join(file_name));
    match std::fs::rename(src, &dest) {
        Ok(()) => Ok(dest),
        // rename cannot cross filesystems, such as a move onto a USB drive,
        // so copy first and remove the original only after the copy is done.
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
            move_across_devices(src, &dest)
                .map_err(|e| anyhow::anyhow!("Failed to move '{}': {}", src.display(), e))?;
            Ok(dest)
        }
        Err(error) => Err(anyhow::anyhow!(
            "Failed to move '{}': {}",
            src.display(),
            error
        )),
    }
}

fn move_across_devices(src: &Path, dest: &Path) -> anyhow::Result<()> {
    copy_new(src, dest)?;
    if src.is_dir() {
        std::fs::remove_dir_all(src)?;
    } else {
        std::fs::remove_file(src)?;
    }
    Ok(())
}

/// Appends _1, _2, etc. when the path already exists.
///
/// Uses a bounded counter with timestamp fallback to mitigate TOCTOU race conditions.
fn get_unique_path(path: &Path) -> PathBuf {
    // exists() follows symlinks and reports a dangling link as free, and the
    // copy would then write through it and replace the user's link.
    let taken = |path: &Path| path.symlink_metadata().is_ok();
    if !taken(path) {
        return path.to_path_buf();
    }

    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));

    // Bounded counter to avoid infinite loops
    for counter in 1..=1000 {
        let new_name = format!("{}_{}{}", stem, counter, ext);
        let new_path = parent.join(new_name);
        if !taken(&new_path) {
            return new_path;
        }
    }

    // Fallback: use timestamp for uniqueness (mitigates TOCTOU race)
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    parent.join(format!("{}_{}{}", stem, timestamp, ext))
}

/// Copies `src` to `dest`, which must not exist yet, and removes the partial
/// copy if anything fails.
// dest is created exclusively, so a file or folder that appears at the same
// path after get_unique_path checked it makes the copy fail instead of being
// overwritten, and the cleanup can only ever remove what this call created.
fn copy_new(src: &Path, dest: &Path) -> anyhow::Result<()> {
    if src.is_dir() {
        create_private_dir(dest)?;
        let copied = copy_dir_contents(src, dest);
        if copied.is_err() {
            let _ = std::fs::remove_dir_all(dest);
        }
        copied
    } else {
        reserve_file(dest)?;
        let copied = std::fs::copy(src, dest).map(|_| ()).map_err(Into::into);
        if copied.is_err() {
            let _ = std::fs::remove_file(dest);
        }
        copied
    }
}

/// Claims the name with create_new before fs::copy writes to it. fs::copy
/// stays because it keeps permissions and uses fast clones on APFS.
fn reserve_file(dest: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map(drop)
}

/// Folders start private and get the source's permissions once their
/// contents are copied, so a private folder is never briefly readable by
/// others, and a read-only source folder does not block its own copy.
fn create_private_dir(dest: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dest)
}

fn copy_dir_contents(src: &Path, dest: &Path) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dest_path = dest.join(entry.file_name());

        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            create_private_dir(&dest_path)?;
            copy_dir_contents(&src_path, &dest_path)?;
        } else if cfg!(unix) && file_type.is_symlink() {
            // fs::copy follows links, so a link to a folder failed halfway
            // through the copy and a link to a file became a plain file.
            // Windows keeps following links, because creating one there
            // needs extra privileges.
            copy_symlink(&src_path, &dest_path)?;
        } else {
            reserve_file(&dest_path)?;
            std::fs::copy(&src_path, &dest_path)?;
        }
    }
    std::fs::set_permissions(dest, std::fs::metadata(src)?.permissions())?;
    Ok(())
}

#[cfg(unix)]
fn copy_symlink(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(src)?, dest)
}

#[cfg(not(unix))]
fn copy_symlink(_src: &Path, _dest: &Path) -> std::io::Result<()> {
    unreachable!("only called on unix")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn test_create_file() {
        let temp = TempDir::new().unwrap();
        let result = create_file(temp.path(), "test.txt").unwrap();

        assert!(result.exists());
        assert!(result.is_file());
        assert_eq!(result.file_name().unwrap(), "test.txt");
    }

    #[test]
    fn test_create_file_already_exists() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("test.txt"), "existing").unwrap();

        let result = create_file(temp.path(), "test.txt");
        assert!(result.is_err());
    }

    #[test]
    fn test_create_dir() {
        let temp = TempDir::new().unwrap();
        let result = create_dir(temp.path(), "subdir").unwrap();

        assert!(result.exists());
        assert!(result.is_dir());
        assert_eq!(result.file_name().unwrap(), "subdir");
    }

    #[test]
    fn test_rename_file() {
        let temp = TempDir::new().unwrap();
        let original = temp.path().join("original.txt");
        fs::write(&original, "content").unwrap();

        let result = rename(&original, "renamed.txt").unwrap();

        assert!(!original.exists());
        assert!(result.exists());
        assert_eq!(result.file_name().unwrap(), "renamed.txt");
        assert_eq!(fs::read_to_string(&result).unwrap(), "content");
    }

    #[test]
    fn test_rename_dir() {
        let temp = TempDir::new().unwrap();
        let original = temp.path().join("original_dir");
        fs::create_dir(&original).unwrap();
        fs::write(original.join("file.txt"), "content").unwrap();

        let result = rename(&original, "renamed_dir").unwrap();

        assert!(!original.exists());
        assert!(result.exists());
        assert!(result.is_dir());
        assert!(result.join("file.txt").exists());
    }

    #[test]
    fn test_rename_does_not_overwrite_existing_file() {
        let temp = TempDir::new().unwrap();
        let original = temp.path().join("original.txt");
        let existing = temp.path().join("existing.txt");
        fs::write(&original, "original").unwrap();
        fs::write(&existing, "existing").unwrap();

        assert!(rename(&original, "existing.txt").is_err());
        assert_eq!(fs::read_to_string(&original).unwrap(), "original");
        assert_eq!(fs::read_to_string(&existing).unwrap(), "existing");
    }

    #[test]
    #[ignore] // Requires Finder/trash permissions; run manually
    fn test_delete_file() {
        let temp = TempDir::new().unwrap();
        let file = temp.path().join("to_delete.txt");
        fs::write(&file, "content").unwrap();

        delete(&file).unwrap();
        assert!(!file.exists());
    }

    #[test]
    #[ignore] // Requires Finder/trash permissions; run manually
    fn test_delete_dir() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("to_delete");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file.txt"), "content").unwrap();

        delete(&dir).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn test_copy_to_file() {
        let temp = TempDir::new().unwrap();
        let src = temp.path().join("source.txt");
        fs::write(&src, "content").unwrap();

        let dest_dir = temp.path().join("dest");
        fs::create_dir(&dest_dir).unwrap();

        let result = copy_to(&src, &dest_dir).unwrap();

        assert!(src.exists());
        assert!(result.exists());
        assert_eq!(fs::read_to_string(&result).unwrap(), "content");
    }

    #[test]
    fn test_copy_to_dir() {
        let temp = TempDir::new().unwrap();
        let src = temp.path().join("source_dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("file.txt"), "content").unwrap();

        let dest_dir = temp.path().join("dest");
        fs::create_dir(&dest_dir).unwrap();

        let result = copy_to(&src, &dest_dir).unwrap();

        assert!(src.exists());
        assert!(result.exists());
        assert!(result.is_dir());
        assert!(result.join("file.txt").exists());
    }

    #[test]
    fn test_copy_directory_into_descendant_is_rejected() {
        let temp = TempDir::new().unwrap();
        let src = temp.path().join("source");
        let descendant = src.join("child");
        fs::create_dir_all(&descendant).unwrap();
        fs::write(src.join("file.txt"), "content").unwrap();

        assert!(copy_to(&src, &descendant).is_err());
        assert!(!descendant.join("source").exists());
    }

    #[cfg(unix)]
    #[test]
    fn test_copy_directory_does_not_follow_directory_symlinks() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new().unwrap();
        let src = temp.path().join("source");
        let dest = temp.path().join("dest");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dest).unwrap();
        symlink(&src, src.join("loop")).unwrap();

        let copy = copy_to(&src, &dest).unwrap();

        let loop_link = copy.join("loop");
        assert!(loop_link
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&loop_link).unwrap(), src);
    }

    #[test]
    fn test_rename_rejects_traversal() {
        let temp = TempDir::new().unwrap();
        let original = temp.path().join("file.txt");
        fs::write(&original, "content").unwrap();

        assert!(rename(&original, "../escaped.txt").is_err());
        assert!(rename(&original, "sub/nested.txt").is_err());
        assert!(original.exists());
        assert!(!temp.path().parent().unwrap().join("escaped.txt").exists());
    }

    #[test]
    fn test_create_file_rejects_traversal() {
        let temp = TempDir::new().unwrap();
        assert!(create_file(temp.path(), "../evil.txt").is_err());
        assert!(create_dir(temp.path(), "../evil_dir").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_copied_private_folder_stays_private() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().unwrap();
        let private = temp.path().join("private");
        fs::create_dir(&private).unwrap();
        fs::write(private.join("secret.txt"), "secret").unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        let dest = temp.path().join("dest");
        fs::create_dir(&dest).unwrap();

        let copy = copy_to(&private, &dest).unwrap();

        let mode = fs::metadata(&copy).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert_eq!(
            fs::read_to_string(copy.join("secret.txt")).unwrap(),
            "secret"
        );
    }

    #[test]
    fn moving_into_the_folder_it_is_already_in_keeps_its_name() {
        let temp = TempDir::new().unwrap();
        let src = temp.path().join("file.txt");
        fs::write(&src, "content").unwrap();

        let result = move_to(&src, temp.path()).unwrap();

        assert_eq!(result, src);
        assert!(src.exists());
        assert!(!temp.path().join("file_1.txt").exists());
    }

    #[test]
    fn moving_a_directory_into_its_own_subdirectory_is_refused() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("dir");
        let child = dir.join("child");
        fs::create_dir_all(&child).unwrap();

        let error = move_to(&dir, &child).unwrap_err();

        assert!(error.to_string().contains("into itself"));
        assert!(child.exists());
    }

    #[cfg(unix)]
    #[test]
    fn copying_a_folder_keeps_symlinks_as_links() {
        let temp = TempDir::new().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(project.join("releases/v1")).unwrap();
        fs::write(project.join("file.txt"), "content").unwrap();
        std::os::unix::fs::symlink("releases/v1", project.join("current")).unwrap();
        std::os::unix::fs::symlink("file.txt", project.join("link.txt")).unwrap();
        let dest = temp.path().join("dest");
        fs::create_dir(&dest).unwrap();

        let copy = copy_to(&project, &dest).unwrap();

        for name in ["current", "link.txt"] {
            let link = copy.join(name);
            assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
            assert_eq!(
                fs::read_link(&link).unwrap(),
                fs::read_link(project.join(name)).unwrap()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn copying_next_to_a_dangling_symlink_keeps_the_link() {
        let temp = TempDir::new().unwrap();
        let src = temp.path().join("file.txt");
        fs::write(&src, "content").unwrap();
        let dest = temp.path().join("dest");
        fs::create_dir(&dest).unwrap();
        std::os::unix::fs::symlink("missing.txt", dest.join("file.txt")).unwrap();

        let copy = copy_to(&src, &dest).unwrap();

        assert_eq!(copy.file_name().unwrap(), "file_1.txt");
        assert!(!dest.join("missing.txt").exists());
    }

    #[test]
    fn test_move_to_unique_name() {
        let temp = TempDir::new().unwrap();
        let src_dir = temp.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        let src = src_dir.join("file.txt");
        fs::write(&src, "moved").unwrap();

        let dest_dir = temp.path().join("dest");
        fs::create_dir(&dest_dir).unwrap();
        fs::write(dest_dir.join("file.txt"), "existing").unwrap();

        let result = move_to(&src, &dest_dir).unwrap();

        assert!(!src.exists());
        assert_eq!(result.file_name().unwrap(), "file_1.txt");
        assert_eq!(
            fs::read_to_string(dest_dir.join("file.txt")).unwrap(),
            "existing"
        );
        assert_eq!(fs::read_to_string(&result).unwrap(), "moved");
    }

    #[test]
    fn test_copy_to_unique_name() {
        let temp = TempDir::new().unwrap();
        let src = temp.path().join("file.txt");
        fs::write(&src, "content").unwrap();

        fs::write(temp.path().join("file.txt"), "existing").unwrap();

        let result = copy_to(&src, temp.path()).unwrap();

        assert_eq!(result.file_name().unwrap(), "file_1.txt");
        assert!(result.exists());
    }
}
