use anyhow::Context;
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
    // A cut item may have been removed or renamed outside fileview since.
    src.symlink_metadata()
        .map_err(|e| anyhow::anyhow!("Cannot move '{}': {}", src.display(), e))?;
    let destination_dir = dest_dir.canonicalize()?;
    // Pasting back into the same folder would otherwise rename the item to
    // name_1, because the item itself already holds the name.
    if src.parent().and_then(|p| p.canonicalize().ok()).as_ref() == Some(&destination_dir) {
        return Ok(src.to_path_buf());
    }
    if is_real_dir(src) && destination_dir.starts_with(src.canonicalize()?) {
        anyhow::bail!("Cannot move directory '{}' into itself", src.display());
    }

    let dest = get_unique_path(&dest_dir.join(file_name));
    match std::fs::rename(src, &dest) {
        Ok(()) => Ok(dest),
        // rename cannot cross filesystems, such as a move onto a USB drive,
        // so copy first and remove the original only after the copy is done.
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
            // with_context keeps OriginalNotRemoved reachable by downcast.
            move_across_devices(src, &dest)
                .with_context(|| format!("Failed to move '{}'", src.display()))?;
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
    let is_link = src
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink());
    if is_link && !cfg!(unix) {
        // Recreating a link needs extra privileges on Windows, and copying
        // would turn the link into a full copy of what it points to.
        anyhow::bail!("Moving a link to another drive is not supported here");
    }
    if is_link {
        // A moved link should stay a link. copy_new would follow it and turn
        // it into a copy of whatever it points to.
        copy_symlink(src, dest)?;
    } else {
        copy_new(src, dest)?;
    }
    if is_real_dir(src) {
        // Entries inside a read-only folder cannot be unlinked, so the owner
        // gets write access first. The folder is about to be removed anyway.
        make_tree_writable(src);
        // remove_dir_all stops at the first entry it cannot delete, so the
        // original may be partly gone. The full copy is the only complete
        // version, so it stays and the message says where it is.
        std::fs::remove_dir_all(src).map_err(|source| OriginalNotRemoved {
            dest: dest.to_path_buf(),
            source,
        })?;
    } else if let Err(error) = std::fs::remove_file(src) {
        // The original is untouched, so removing the copy leaves nothing
        // behind and a retry does not create name_1.
        let _ = std::fs::remove_file(dest);
        anyhow::bail!("Could not remove the original: {}", error);
    }
    Ok(())
}

/// Gives the owner write access to every real folder in the tree, from the
/// top down, so that its entries can be removed.
fn make_tree_writable(root: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            if let Ok(meta) = dir.symlink_metadata() {
                let mode = meta.permissions().mode();
                if mode & 0o700 != 0o700 {
                    let _ = std::fs::set_permissions(
                        &dir,
                        std::fs::Permissions::from_mode(mode | 0o700),
                    );
                }
            }
            if let Ok(entries) = std::fs::read_dir(&dir) {
                pending.extend(
                    entries
                        .flatten()
                        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
                        .map(|entry| entry.path()),
                );
            }
        }
    }
    #[cfg(not(unix))]
    let _ = root;
}

/// A move to another drive copied everything to `dest`, but the original
/// could not be fully removed afterwards.
///
/// Callers should not offer the same move again, because a second paste
/// would copy what is left of the original next to the complete copy.
#[derive(Debug)]
pub struct OriginalNotRemoved {
    pub dest: PathBuf,
    source: std::io::Error,
}

impl std::fmt::Display for OriginalNotRemoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Copied to '{}', but could not fully remove the original: {}",
            self.dest.display(),
            self.source
        )
    }
}

impl std::error::Error for OriginalNotRemoved {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// is_dir() follows symlinks, so a link to a folder would be treated as the
/// folder itself.
fn is_real_dir(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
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
// Nothing is ever written to a path that existed before this call, so a file
// or folder that appears at dest after get_unique_path checked it is never
// overwritten, and the cleanup only removes what this call created.
fn copy_new(src: &Path, dest: &Path) -> anyhow::Result<()> {
    if src.is_dir() {
        create_private_dir(dest)?;
        let mut folders = Vec::new();
        let copied = copy_dir_contents(src, dest, &mut folders)
            .and_then(|()| apply_folder_permissions(src, dest, &folders));
        if let Err(error) = copied {
            // Folders that already got a read-only mode would block removal.
            make_tree_writable(dest);
            if std::fs::remove_dir_all(dest).is_err() {
                anyhow::bail!("{}. A partial copy was left at '{}'", error, dest.display());
            }
            return Err(error);
        }
        Ok(())
    } else {
        copy_file_exclusive(src, dest)
    }
}

/// Copies a file inside a new private folder next to `dest` and then links
/// it into place, which fails instead of replacing anything that exists.
// Reserving dest with create_new before fs::copy would also be exclusive,
// but fs::copy then finds an existing file and skips the instant copy on
// write clone that APFS offers, so every copy became a full byte copy. A
// temporary file checked only by name could be swapped for a symlink before
// fs::copy writes to it, so the copy happens in a 0700 folder that this call
// created and nobody else can write to.
fn copy_file_exclusive(src: &Path, dest: &Path) -> anyhow::Result<()> {
    let parent = dest.parent().unwrap_or(Path::new("."));
    let staging = (0..)
        .map(|n| parent.join(format!(".fv-copy-{}-{n}", std::process::id())))
        .find_map(|path| match create_private_dir(&path) {
            Ok(()) => Some(Ok(path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
            Err(error) => Some(Err(error)),
        })
        .expect("an unused staging folder name exists")?;
    let temp = staging.join("file");
    let placed = std::fs::copy(src, &temp).and_then(|_| {
        match std::fs::hard_link(&temp, dest) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(error),
            // Some filesystems, such as FAT on USB drives, cannot hard link.
            // The final check and rename there are not atomic.
            Err(_) if dest.symlink_metadata().is_ok() => {
                Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
            }
            Err(_) => std::fs::rename(&temp, dest),
        }
    });
    let _ = std::fs::remove_dir_all(&staging);
    placed.map_err(|e| anyhow::anyhow!("Cannot create '{}': {}", dest.display(), e))
}

/// Folders start private and get the source's permissions only after the
/// whole tree is copied, so a private folder is never briefly readable by
/// others and a read-only source folder cannot block its own copy or the
/// cleanup after a failure.
fn create_private_dir(dest: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dest)
    }
    #[cfg(not(unix))]
    std::fs::create_dir(dest)
}

/// Every folder below `dest` is new and private to us, so its files can be
/// written with plain fs::copy, which keeps APFS clones.
fn copy_dir_contents(
    src: &Path,
    dest: &Path,
    folders: &mut Vec<(PathBuf, PathBuf)>,
) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dest_path = dest.join(entry.file_name());

        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            create_private_dir(&dest_path)?;
            copy_dir_contents(&src_path, &dest_path, folders)?;
            folders.push((src_path, dest_path));
        } else if cfg!(unix) && file_type.is_symlink() {
            // fs::copy follows links, so a link to a folder failed halfway
            // through the copy and a link to a file became a plain file.
            // Windows keeps following links, because creating one there
            // needs extra privileges.
            copy_symlink(&src_path, &dest_path)?;
        } else {
            std::fs::copy(&src_path, &dest_path)?;
        }
    }
    Ok(())
}

/// Folders were pushed after their contents, so this sets children before
/// their parents and a read-only parent never blocks a child.
fn apply_folder_permissions(
    src: &Path,
    dest: &Path,
    folders: &[(PathBuf, PathBuf)],
) -> anyhow::Result<()> {
    for (from, to) in folders
        .iter()
        .chain(std::iter::once(&(src.to_path_buf(), dest.to_path_buf())))
    {
        std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())?;
    }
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
    fn copying_never_replaces_a_file_that_already_exists() {
        let temp = TempDir::new().unwrap();
        let src = temp.path().join("src.txt");
        let dest = temp.path().join("dest.txt");
        fs::write(&src, "new").unwrap();
        fs::write(&dest, "existing").unwrap();

        assert!(copy_new(&src, &dest).is_err());

        assert_eq!(fs::read_to_string(&dest).unwrap(), "existing");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_folder_copy_leaves_nothing_behind_even_with_read_only_folders() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().unwrap();
        let src = temp.path().join("project");
        fs::create_dir_all(src.join("read_only")).unwrap();
        fs::write(src.join("read_only/file.txt"), "content").unwrap();
        fs::set_permissions(src.join("read_only"), fs::Permissions::from_mode(0o555)).unwrap();
        fs::write(src.join("unreadable.bin"), "secret").unwrap();
        fs::set_permissions(
            src.join("unreadable.bin"),
            fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        let dest = temp.path().join("dest");
        fs::create_dir(&dest).unwrap();

        let result = copy_to(&src, &dest);

        fs::set_permissions(src.join("read_only"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(
            src.join("unreadable.bin"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(result.is_err());
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_copied_read_only_folder_ends_up_read_only() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().unwrap();
        let src = temp.path().join("project");
        fs::create_dir_all(src.join("read_only")).unwrap();
        fs::write(src.join("read_only/file.txt"), "content").unwrap();
        fs::set_permissions(src.join("read_only"), fs::Permissions::from_mode(0o555)).unwrap();
        let dest = temp.path().join("dest");
        fs::create_dir(&dest).unwrap();

        let copy = copy_to(&src, &dest).unwrap();

        let mode = fs::metadata(copy.join("read_only"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        fs::set_permissions(src.join("read_only"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(copy.join("read_only"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(mode, 0o555);
        assert_eq!(
            fs::read_to_string(copy.join("read_only/file.txt")).unwrap(),
            "content"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_a_folder_can_be_moved_into_that_folder() {
        let temp = TempDir::new().unwrap();
        let data = temp.path().join("data");
        fs::create_dir_all(data.join("sub")).unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&data, &link).unwrap();

        let moved = move_to(&link, &data.join("sub")).unwrap();

        assert!(moved.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(link.symlink_metadata().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_cross_device_move_removes_a_folder_with_read_only_subfolders() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().unwrap();
        let src = temp.path().join("project");
        fs::create_dir_all(src.join("vendor")).unwrap();
        fs::write(src.join("vendor/lib.rs"), "code").unwrap();
        fs::set_permissions(src.join("vendor"), fs::Permissions::from_mode(0o555)).unwrap();
        let dest = temp.path().join("moved");

        move_across_devices(&src, &dest).unwrap();

        assert!(src.symlink_metadata().is_err());
        assert_eq!(
            fs::read_to_string(dest.join("vendor/lib.rs")).unwrap(),
            "code"
        );
        fs::set_permissions(dest.join("vendor"), fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_cross_device_move_that_cannot_remove_the_original_file_leaves_no_copy() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().unwrap();
        let locked = temp.path().join("locked");
        fs::create_dir(&locked).unwrap();
        let src = locked.join("photo.jpg");
        fs::write(&src, "pixels").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let dest = temp.path().join("photo.jpg");

        let result = move_across_devices(&src, &dest);

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err());
        assert!(src.exists());
        assert!(dest.symlink_metadata().is_err());
    }

    #[test]
    fn moving_a_file_that_no_longer_exists_fails() {
        let temp = TempDir::new().unwrap();

        assert!(move_to(&temp.path().join("gone.txt"), temp.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_cross_device_move_that_leaves_the_original_folder_says_so() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().unwrap();
        let locked = temp.path().join("locked");
        fs::create_dir_all(locked.join("project")).unwrap();
        fs::write(locked.join("project/file.txt"), "content").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let dest = temp.path().join("project");

        let error = move_across_devices(&locked.join("project"), &dest)
            .with_context(|| "Failed to move")
            .unwrap_err();

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let partial = error.downcast_ref::<OriginalNotRemoved>().unwrap();
        assert_eq!(partial.dest, dest);
        assert_eq!(
            fs::read_to_string(dest.join("file.txt")).unwrap(),
            "content"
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
