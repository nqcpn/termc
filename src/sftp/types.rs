//! Public data model for the SFTP client, directory listings, and transfer queue.

use std::path::PathBuf;

/// Kind of a directory entry as reported by the SFTP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SftpEntryKind {
    Dir,
    File,
    Symlink,
    Other,
}

/// One directory entry returned by [`SftpEvent::DirLoaded`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SftpEntry {
    pub name: String,
    pub full_path: String,
    pub kind: SftpEntryKind,
    pub size: u64,
    pub mtime: Option<u64>,
    pub permissions: Option<u32>,
}

/// One entry discovered when recursively listing a remote directory for
/// outbound drag-and-drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTreeEntry {
    /// Relative POSIX path segments starting with the dragged root folder name.
    pub relative_segments: Vec<String>,
    /// Full POSIX path on the remote host.
    pub remote_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<u64>,
}

/// Resolved target metadata for a remote path (following symlinks via `stat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteEntryMetadata {
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<u64>,
}

/// Chunk message delivered from an SFTP streaming download task to a consumer
/// (such as Windows OLE `IStream`).
///
/// An explicit [`StreamChunk::Eof`] sentinel distinguishes a clean remote EOF
/// from an abnormal channel close or mid-stream disconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum StreamChunk {
    Data(Vec<u8>),
    Eof,
    Error(String),
}

/// Sort key for [`super::sort_and_filter_entries`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SftpSortKey {
    Name,
    Size,
    Modified,
}

/// Direction of a transfer shown in the transfer queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    Upload,
    Download,
}

/// Lifecycle status of a single transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferStatus {
    Running,
    Completed,
    Cancelled,
    Failed(String),
}

/// A transfer queue row. Cloned into every [`SftpEvent::TransferUpdated`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferItem {
    pub id: u64,
    pub direction: TransferDirection,
    pub file_name: String,
    pub local_path: PathBuf,
    pub remote_path: String,
    pub bytes_done: u64,
    pub total_bytes: Option<u64>,
    pub status: TransferStatus,
}

/// Events emitted by an [`super::SftpClient`].
#[derive(Debug, Clone)]
pub enum SftpEvent {
    Connected {
        initial_dir: String,
    },
    DirLoaded {
        path: String,
        entries: Vec<SftpEntry>,
    },
    MutationDone {
        #[allow(dead_code)]
        reload_dir: String,
        message: String,
    },
    TransferUpdated(TransferItem),
    Error(String),
}
