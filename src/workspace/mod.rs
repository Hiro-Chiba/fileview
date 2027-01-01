//! Shared workspace metadata and incremental file search.

mod cache;
pub mod cli;
pub mod content;
pub mod content_service;
mod index;
pub mod query;
mod service;

pub use index::{WorkspaceIndex, WorkspaceMatch, WorkspaceResults};
pub use service::{cache_directory, SearchResponse, WorkspaceEngine, WorkspaceStatus};

/// Shown with results that may lack matches because of unreadable paths.
pub const INCOMPLETE: &str = "Some files or folders could not be read and were skipped";

/// Takes the permissions of a folder away until dropped.
#[cfg(all(test, unix))]
pub(crate) struct Locked(std::path::PathBuf);

#[cfg(all(test, unix))]
impl Locked {
    /// `None` when `mode` does not stop this user from reading `file` in
    /// `folder`, as for root.
    pub(crate) fn new(folder: &std::path::Path, mode: u32, file: &str) -> Option<Self> {
        let locked = Self(folder.to_path_buf());
        locked.set(mode);
        folder.join(file).symlink_metadata().err().map(|_| locked)
    }

    fn set(&self, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[cfg(all(test, unix))]
impl Drop for Locked {
    fn drop(&mut self) {
        self.set(0o700);
    }
}
