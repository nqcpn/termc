//! Async SFTP client, pure POSIX path / formatting helpers, and concurrent
//! upload/download transfer tasks.
//!
//! Each SSH pane creates one [`SftpClient`] when the SFTP sidebar opens.
//! [`SftpClient::connect`] returns immediately and runs all SFTP traffic on a
//! task spawned onto the supplied Tokio runtime. Results flow back through an
//! unbounded channel drained with [`SftpClient::try_recv`], and `on_event` is
//! invoked whenever the UI should redraw.
//!
//! Transfers (upload / download) run as independent tasks sharing the
//! underlying `SftpSession` via `Arc`, so large transfers never block directory
//! navigation.

mod client;
mod drag_drop;
mod path_fmt;
mod transfer;
mod types;

pub use client::{SftpClient, SftpTransferHandle};
pub use drag_drop::{
    UploadBatchPlan, VirtualDragEntry, build_virtual_drag_entries, plan_local_upload_batch,
    sanitize_windows_filename, single_file_virtual_entry, unix_secs_to_windows_filetime,
};
pub use path_fmt::{
    format_bytes, format_mtime, format_permissions, join_remote_path, parent_remote_path,
    shell_quote_single, sort_and_filter_entries,
};
pub use types::{
    SftpEntry, SftpEntryKind, SftpEvent, SftpSortKey, StreamChunk, TransferDirection, TransferItem,
    TransferStatus,
};
