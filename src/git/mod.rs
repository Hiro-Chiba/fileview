mod command;
mod diff;
mod operations;
pub mod range;
mod status;

pub(crate) use command::{command, trusted_command, DIFF_ARGS, STATUS_ARGS};
pub use diff::{get_diff, DiffLine, FileDiff};
pub use operations::{is_staged, stage, unstage};
pub use range::{compute as compute_diff_range, DiffRange};
pub use status::{FileStatus, GitStatus};
