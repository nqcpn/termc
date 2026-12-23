//! Async SFTP client, pure POSIX path / formatting helpers, and the
//! concurrent transfer queue.
//!
//! The UI layer (not yet wired) creates one [`SftpClient`] per SSH session.
//! [`SftpClient::connect`] returns immediately and runs all SFTP traffic on a
//! task spawned onto the supplied Tokio runtime. Results flow back through an
//! unbounded channel drained with [`SftpClient::try_recv`], and `on_event` is
//! invoked whenever the UI should redraw.
//!
//! Transfers (upload / download) are spawned as their own tasks that share the
//! underlying [`SftpSession`] via `Arc`, so a large transfer never blocks
//! directory navigation.

// The UI (`ui/sftp.rs`) and app state machine will consume this module next;
// until then its public API looks unused to rustc.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use parking_lot::Mutex as ParkMutex;
use russh::client::Handle;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc as tokio_mpsc;

use crate::session::ssh::SshClientHandler;

/// Transfer I/O chunk size: 32 KiB.
const CHUNK_SIZE: usize = 32 * 1024;
/// Minimum interval between progress events for a running transfer.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(60);
/// How long a connect attempt waits for the SFTP subsystem handshake before
/// reporting a timeout error.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------------------
// Public data model
// ---------------------------------------------------------------------------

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

/// Sort key for [`sort_and_filter_entries`].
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

/// Events emitted by an [`SftpClient`].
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
        reload_dir: String,
        message: String,
    },
    TransferUpdated(TransferItem),
    Error(String),
}

// ---------------------------------------------------------------------------
// Pure POSIX path helpers
// ---------------------------------------------------------------------------

/// Join a remote POSIX directory and an entry name.
///
/// * `("/", "etc")` -> `"/etc"`
/// * `("/home/u/", "a.txt")` -> `"/home/u/a.txt"`
/// * `("", "a")` -> `"a"`
pub fn join_remote_path(dir: &str, name: &str) -> String {
    if name.is_empty() {
        return dir.to_string();
    }
    if dir.is_empty() {
        return name.to_string();
    }
    if name.starts_with('/') {
        return name.to_string();
    }
    let dir_trimmed = dir.trim_end_matches('/');
    if dir_trimmed.is_empty() {
        // dir was "/" or "///"
        return format!("/{name}");
    }
    format!("{dir_trimmed}/{name}")
}

/// Return the POSIX parent directory of `path`.
///
/// * `"/"` -> `"/"`
/// * `"/etc"` -> `"/"`
/// * `"/a/b/c/"` -> `"/a/b"`
/// * `"foo/bar"` -> `"foo"`
/// * `"foo"` -> `""`
pub fn parent_remote_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        // "" or "/" or "///" - the root (or empty input) is its own parent.
        return "/".to_string();
    }
    match trimmed.rfind('/') {
        Some(0) => "/".to_string(),
        Some(idx) => {
            let parent = &trimmed[..idx];
            let parent = parent.trim_end_matches('/');
            if parent.is_empty() {
                "/".to_string()
            } else {
                parent.to_string()
            }
        }
        None => String::new(),
    }
}

/// Single-quote a path for a POSIX shell: wrap in `'...'` and escape any
/// embedded single quote as `'\''`. Safe for `cd <quoted>` on a remote shell
/// even when the path contains spaces or shell metacharacters.
pub fn shell_quote_single(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    out.push('\'');
    for ch in path.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

// ---------------------------------------------------------------------------
// Pure sorting & formatting helpers
// ---------------------------------------------------------------------------

/// Filter and sort directory entries for display.
///
/// * `.` and `..` are always dropped.
/// * Names starting with `.` are dropped when `!show_hidden`.
/// * Directories (`SftpEntryKind::Dir`) always sort before everything else.
/// * Within each group entries are ordered by `sort_key` in the requested
///   direction; equal keys fall back to a case-insensitive name comparison
///   (with an exact-name tie-break) so the order is deterministic.
pub fn sort_and_filter_entries(
    entries: &[SftpEntry],
    show_hidden: bool,
    sort_key: SftpSortKey,
    ascending: bool,
) -> Vec<SftpEntry> {
    let mut out: Vec<SftpEntry> = entries
        .iter()
        .filter(|e| {
            if e.name == "." || e.name == ".." {
                return false;
            }
            show_hidden || !e.name.starts_with('.')
        })
        .cloned()
        .collect();

    out.sort_by(|a, b| {
        // Directories first regardless of direction/key.
        let a_dir = a.kind == SftpEntryKind::Dir;
        let b_dir = b.kind == SftpEntryKind::Dir;
        if a_dir != b_dir {
            return if a_dir {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }

        let primary = match sort_key {
            SftpSortKey::Name => std::cmp::Ordering::Equal,
            SftpSortKey::Size => a.size.cmp(&b.size),
            SftpSortKey::Modified => a.mtime.unwrap_or(0).cmp(&b.mtime.unwrap_or(0)),
        };
        let primary = if ascending {
            primary
        } else {
            primary.reverse()
        };
        if primary != std::cmp::Ordering::Equal {
            return primary;
        }

        // Name tie-break (case-insensitive, exact-name tie-break) follows the
        // requested direction so equal sizes/mtimes stay symmetric.
        let name_order = a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name));
        if ascending {
            name_order
        } else {
            name_order.reverse()
        }
    });

    out
}

/// Format a byte count with binary-ish units (base 1000, one decimal place
/// above 1 KB) e.g. `"512 B"`, `"1.5 KB"`, `"12.3 MB"`, `"2.1 GB"`.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Format the low permission bits of a Unix mode as `rwxr-xr-x` style text.
/// `None` renders as `"---------"`.
pub fn format_permissions(mode: Option<u32>) -> String {
    let Some(mode) = mode else {
        return "---------".to_string();
    };
    let mut out = String::with_capacity(9);
    const BITS: [(u32, char); 9] = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    for (bit, ch) in BITS {
        out.push(if mode & bit != 0 { ch } else { '-' });
    }
    out
}

/// Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
/// Returns `(year, month, day)`.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m as u32, d as u32)
}

/// Format UNIX seconds as UTC `"YYYY-MM-DD HH:MM"`, or `"-"` when `None`.
pub fn format_mtime(mtime_secs: Option<u64>) -> String {
    let Some(secs) = mtime_secs else {
        return "-".to_string();
    };
    let secs = secs.min(i64::MAX as u64) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

// ---------------------------------------------------------------------------
// Internal commands and transfer bookkeeping
// ---------------------------------------------------------------------------

enum SftpCommand {
    ListDir(String),
    CreateDir {
        parent_dir: String,
        name: String,
    },
    Rename {
        parent_dir: String,
        old_path: String,
        new_name: String,
    },
    Delete {
        parent_dir: String,
        path: String,
        is_dir: bool,
    },
    Download {
        id: u64,
        remote_path: String,
        local_path: PathBuf,
        total_bytes: Option<u64>,
        cancel: Arc<AtomicBool>,
    },
    Upload {
        id: u64,
        local_path: PathBuf,
        remote_dir: String,
        cancel: Arc<AtomicBool>,
    },
    CancelTransfer(u64),
    Close,
}

/// Shared state between the control handle and the spawned worker task.
struct SftpShared {
    event_tx: ParkMutex<std_mpsc::Sender<SftpEvent>>,
    cancels: ParkMutex<HashMap<u64, Arc<AtomicBool>>>,
    on_event: Arc<dyn Fn() + Send + Sync>,
}

impl SftpShared {
    fn emit(&self, event: SftpEvent) {
        let _ = self.event_tx.lock().send(event);
        (self.on_event)();
    }

    fn register_cancel(&self, id: u64, cancel: Arc<AtomicBool>) {
        self.cancels.lock().insert(id, cancel);
    }

    fn take_cancel(&self, id: u64) -> Option<Arc<AtomicBool>> {
        self.cancels.lock().remove(&id)
    }

    fn cancel_all(&self) {
        let map = std::mem::take(&mut *self.cancels.lock());
        for cancel in map.values() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Non-blocking handle to an async SFTP client.
pub struct SftpClient {
    event_rx: ParkMutex<std_mpsc::Receiver<SftpEvent>>,
    cmd_tx: tokio_mpsc::UnboundedSender<SftpCommand>,
    shared: Arc<SftpShared>,
    next_id: AtomicU64,
}

impl SftpClient {
    /// Connect an SFTP client over an existing authenticated SSH handle.
    ///
    /// Never blocks: the channel open, subsystem request, initial directory
    /// resolution and command loop all run on `runtime`. `on_event` is invoked
    /// (from the runtime thread) whenever a new [`SftpEvent`] is queued.
    pub fn connect(
        handle: Arc<Handle<SshClientHandler>>,
        runtime: &tokio::runtime::Handle,
        on_event: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (event_tx, event_rx) = std_mpsc::channel::<SftpEvent>();
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel::<SftpCommand>();
        let shared = Arc::new(SftpShared {
            event_tx: ParkMutex::new(event_tx),
            cancels: ParkMutex::new(HashMap::new()),
            on_event,
        });

        let shared_task = Arc::clone(&shared);
        let rt = runtime.clone();
        runtime.spawn(async move {
            run_client(handle, cmd_rx, rt, shared_task).await;
        });

        Self {
            event_rx: ParkMutex::new(event_rx),
            cmd_tx,
            shared,
            next_id: AtomicU64::new(1),
        }
    }

    fn send(&self, cmd: SftpCommand) {
        if self.cmd_tx.send(cmd).is_err() {
            log::debug!("sftp command dropped: worker task exited");
        }
    }

    pub fn list_dir(&self, path: String) {
        self.send(SftpCommand::ListDir(path));
    }

    pub fn create_dir(&self, parent_dir: String, name: String) {
        self.send(SftpCommand::CreateDir { parent_dir, name });
    }

    pub fn rename(&self, parent_dir: String, old_path: String, new_name: String) {
        self.send(SftpCommand::Rename {
            parent_dir,
            old_path,
            new_name,
        });
    }

    pub fn delete(&self, parent_dir: String, path: String, is_dir: bool) {
        self.send(SftpCommand::Delete {
            parent_dir,
            path,
            is_dir,
        });
    }

    /// Queue a download. Returns the transfer id to pass to
    /// [`SftpClient::cancel_transfer`].
    pub fn download(
        &self,
        remote_path: String,
        local_path: PathBuf,
        total_bytes: Option<u64>,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.shared.register_cancel(id, Arc::clone(&cancel));
        self.send(SftpCommand::Download {
            id,
            remote_path,
            local_path,
            total_bytes,
            cancel,
        });
        id
    }

    /// Queue an upload. Returns the transfer id.
    pub fn upload(&self, local_path: PathBuf, remote_dir: String) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.shared.register_cancel(id, Arc::clone(&cancel));
        self.send(SftpCommand::Upload {
            id,
            local_path,
            remote_dir,
            cancel,
        });
        id
    }

    /// Request cancellation of an in-flight transfer.
    pub fn cancel_transfer(&self, transfer_id: u64) {
        if let Some(cancel) = self.shared.cancels.lock().get(&transfer_id).cloned() {
            cancel.store(true, Ordering::Relaxed);
        } else {
            // The transfer may still be sitting in the command queue.
            self.send(SftpCommand::CancelTransfer(transfer_id));
        }
    }

    /// Pop the next queued event without blocking.
    pub fn try_recv(&self) -> Option<SftpEvent> {
        self.event_rx.lock().try_recv().ok()
    }

    /// Cancel all active transfers and close the SFTP session best-effort.
    pub fn close(&self) {
        self.shared.cancel_all();
        self.send(SftpCommand::Close);
    }
}

impl Drop for SftpClient {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------------------
// Worker task
// ---------------------------------------------------------------------------

async fn run_client(
    handle: Arc<Handle<SshClientHandler>>,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<SftpCommand>,
    runtime: tokio::runtime::Handle,
    shared: Arc<SftpShared>,
) {
    let session = match open_sftp_session(handle).await {
        Ok(session) => Arc::new(session),
        Err(err) => {
            shared.emit(SftpEvent::Error(format!("SFTP connection failed: {err}")));
            // Drain remaining commands so senders do not accumulate messages.
            while let Some(cmd) = cmd_rx.recv().await {
                if matches!(cmd, SftpCommand::Close) {
                    break;
                }
            }
            return;
        }
    };

    let initial_dir = match session.canonicalize(".").await {
        Ok(dir) => {
            if dir.is_empty() {
                "/".to_string()
            } else {
                dir
            }
        }
        Err(_) => "/".to_string(),
    };

    shared.emit(SftpEvent::Connected {
        initial_dir: initial_dir.clone(),
    });
    load_dir_into(&session, &initial_dir, &shared).await;

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            SftpCommand::ListDir(path) => {
                load_dir_into(&session, &path, &shared).await;
            }
            SftpCommand::CreateDir { parent_dir, name } => {
                let target = join_remote_path(&parent_dir, &name);
                match session.create_dir(target.as_str()).await {
                    Ok(()) => {
                        shared.emit(SftpEvent::MutationDone {
                            reload_dir: parent_dir.clone(),
                            message: format!("Created folder {name}"),
                        });
                        load_dir_into(&session, &parent_dir, &shared).await;
                    }
                    Err(err) => shared.emit(SftpEvent::Error(format!(
                        "Failed to create folder {name}: {err}"
                    ))),
                }
            }
            SftpCommand::Rename {
                parent_dir,
                old_path,
                new_name,
            } => {
                let new_path = join_remote_path(&parent_dir, &new_name);
                match session.rename(old_path.as_str(), new_path.as_str()).await {
                    Ok(()) => {
                        shared.emit(SftpEvent::MutationDone {
                            reload_dir: parent_dir.clone(),
                            message: format!("Renamed to {new_name}"),
                        });
                        load_dir_into(&session, &parent_dir, &shared).await;
                    }
                    Err(err) => shared.emit(SftpEvent::Error(format!(
                        "Failed to rename to {new_name}: {err}"
                    ))),
                }
            }
            SftpCommand::Delete {
                parent_dir,
                path,
                is_dir,
            } => {
                let result = if is_dir {
                    session.remove_dir(path.as_str()).await
                } else {
                    session.remove_file(path.as_str()).await
                };
                match result {
                    Ok(()) => {
                        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
                        shared.emit(SftpEvent::MutationDone {
                            reload_dir: parent_dir.clone(),
                            message: format!("Deleted {name}"),
                        });
                        load_dir_into(&session, &parent_dir, &shared).await;
                    }
                    Err(err) => {
                        let name = path.rsplit('/').next().unwrap_or(&path);
                        shared.emit(SftpEvent::Error(format!("Failed to delete {name}: {err}")));
                    }
                }
            }
            SftpCommand::Download {
                id,
                remote_path,
                local_path,
                total_bytes,
                cancel,
            } => {
                let session = Arc::clone(&session);
                let shared = Arc::clone(&shared);
                runtime.spawn(async move {
                    download_task(
                        session,
                        id,
                        remote_path,
                        local_path,
                        total_bytes,
                        cancel,
                        shared,
                    )
                    .await;
                });
            }
            SftpCommand::Upload {
                id,
                local_path,
                remote_dir,
                cancel,
            } => {
                let session = Arc::clone(&session);
                let shared = Arc::clone(&shared);
                runtime.spawn(async move {
                    upload_task(session, id, local_path, remote_dir, cancel, shared).await;
                });
            }
            SftpCommand::CancelTransfer(id) => {
                if let Some(cancel) = shared.cancels.lock().get(&id).cloned() {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
            SftpCommand::Close => {
                shared.cancel_all();
                let _ = session.close().await;
                break;
            }
        }
    }
}

/// Open a session channel, request the `sftp` subsystem and perform the SFTP
/// protocol handshake.
async fn open_sftp_session(handle: Arc<Handle<SshClientHandler>>) -> Result<SftpSession, String> {
    let fut = async {
        let channel = handle
            .channel_open_session()
            .await
            .map_err(|err| format!("channel open failed: {err}"))?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|err| format!("subsystem request failed: {err}"))?;
        SftpSession::new(channel.into_stream())
            .await
            .map_err(|err| format!("handshake failed: {err}"))
    };
    match tokio::time::timeout(CONNECT_TIMEOUT, fut).await {
        Ok(result) => result,
        Err(_) => Err("timed out waiting for SFTP subsystem".to_string()),
    }
}

/// Read `path` and emit `DirLoaded` (or `Error`). Failures do not tear down the
/// session; the caller can navigate elsewhere.
async fn load_dir_into(session: &SftpSession, path: &str, shared: &SftpShared) {
    match list_entries(session, path).await {
        Ok(entries) => {
            shared.emit(SftpEvent::DirLoaded {
                path: path.to_string(),
                entries,
            });
        }
        Err(err) => {
            shared.emit(SftpEvent::Error(format!("Failed to load {path}: {err}")));
        }
    }
}

async fn list_entries(session: &SftpSession, path: &str) -> Result<Vec<SftpEntry>, String> {
    let read_dir = session
        .read_dir(path)
        .await
        .map_err(|err| format!("{err}"))?;
    let mut entries = Vec::new();
    for entry in read_dir {
        let name = entry.file_name();
        if name == "." || name == ".." {
            continue;
        }
        let attrs = entry.metadata();
        let kind = entry.file_type().into();
        let full_path = entry.path();
        entries.push(SftpEntry {
            name,
            full_path,
            kind,
            size: attrs.size.unwrap_or(0),
            mtime: attrs.mtime.map(u64::from),
            permissions: attrs.permissions,
        });
    }
    Ok(entries)
}

impl From<FileType> for SftpEntryKind {
    fn from(kind: FileType) -> Self {
        match kind {
            FileType::Dir => SftpEntryKind::Dir,
            FileType::File => SftpEntryKind::File,
            FileType::Symlink => SftpEntryKind::Symlink,
            FileType::Other => SftpEntryKind::Other,
        }
    }
}

/// Build an `SftpEntry` from raw attributes (used only by tests and future
/// callers that stat a single path).
#[allow(dead_code)]
fn entry_from_attrs(name: &str, full_path: &str, attrs: &FileAttributes) -> SftpEntry {
    SftpEntry {
        name: name.to_string(),
        full_path: full_path.to_string(),
        kind: attrs.file_type().into(),
        size: attrs.size.unwrap_or(0),
        mtime: attrs.mtime.map(u64::from),
        permissions: attrs.permissions,
    }
}

// ---------------------------------------------------------------------------
// Transfers
// ---------------------------------------------------------------------------

struct ProgressEmitter {
    shared: Arc<SftpShared>,
    item: TransferItem,
    last_emit: Instant,
}

impl ProgressEmitter {
    fn new(shared: Arc<SftpShared>, item: TransferItem) -> Self {
        Self {
            shared,
            item,
            last_emit: Instant::now(),
        }
    }

    fn update(&mut self, bytes_done: u64, force: bool) {
        self.item.bytes_done = bytes_done;
        if force || self.last_emit.elapsed() >= PROGRESS_INTERVAL {
            self.last_emit = Instant::now();
            self.shared
                .emit(SftpEvent::TransferUpdated(self.item.clone()));
        }
    }

    fn finish(mut self, status: TransferStatus) {
        self.item.status = status;
        if let Some(total) = self.item.total_bytes
            && self.item.status == TransferStatus::Completed
        {
            self.item.bytes_done = total;
        }
        self.shared
            .emit(SftpEvent::TransferUpdated(self.item.clone()));
        self.shared.take_cancel(self.item.id);
    }
}

async fn download_task(
    session: Arc<SftpSession>,
    id: u64,
    remote_path: String,
    local_path: PathBuf,
    total_bytes: Option<u64>,
    cancel: Arc<AtomicBool>,
    shared: Arc<SftpShared>,
) {
    let file_name = remote_path
        .rsplit('/')
        .next()
        .unwrap_or(&remote_path)
        .to_string();
    let mut emitter = ProgressEmitter::new(
        Arc::clone(&shared),
        TransferItem {
            id,
            direction: TransferDirection::Download,
            file_name,
            local_path: local_path.clone(),
            remote_path: remote_path.clone(),
            bytes_done: 0,
            total_bytes,
            status: TransferStatus::Running,
        },
    );
    emitter.update(0, true);

    // Create missing parent directories for the destination.
    if let Some(parent) = local_path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = tokio::fs::create_dir_all(parent).await
    {
        emitter.finish(TransferStatus::Failed(format!(
            "Could not create local directory: {err}"
        )));
        return;
    }

    let mut remote = match session.open(remote_path.as_str()).await {
        Ok(file) => file,
        Err(err) => {
            emitter.finish(TransferStatus::Failed(format!("Remote open failed: {err}")));
            return;
        }
    };
    let mut local = match tokio::fs::File::create(&local_path).await {
        Ok(file) => file,
        Err(err) => {
            emitter.finish(TransferStatus::Failed(format!(
                "Local create failed: {err}"
            )));
            return;
        }
    };

    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut done: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(local);
            let _ = tokio::fs::remove_file(&local_path).await;
            emitter.finish(TransferStatus::Cancelled);
            return;
        }
        let n = match remote.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) => {
                drop(local);
                let _ = tokio::fs::remove_file(&local_path).await;
                emitter.finish(TransferStatus::Failed(format!("Read failed: {err}")));
                return;
            }
        };
        if let Err(err) = local.write_all(&buf[..n]).await {
            drop(local);
            let _ = tokio::fs::remove_file(&local_path).await;
            emitter.finish(TransferStatus::Failed(format!("Write failed: {err}")));
            return;
        }
        done += n as u64;
        emitter.update(done, false);
    }

    if let Err(err) = local.flush().await {
        emitter.finish(TransferStatus::Failed(format!("Flush failed: {err}")));
        return;
    }
    drop(local);
    let _ = remote.close().await;
    emitter.update(done, true);
    emitter.finish(TransferStatus::Completed);
}

async fn upload_task(
    session: Arc<SftpSession>,
    id: u64,
    local_path: PathBuf,
    remote_dir: String,
    cancel: Arc<AtomicBool>,
    shared: Arc<SftpShared>,
) {
    let file_name = local_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| local_path.display().to_string());
    let remote_path = join_remote_path(&remote_dir, &file_name);

    let total_bytes = tokio::fs::metadata(&local_path)
        .await
        .ok()
        .map(|meta| meta.len());

    let mut emitter = ProgressEmitter::new(
        Arc::clone(&shared),
        TransferItem {
            id,
            direction: TransferDirection::Upload,
            file_name: file_name.clone(),
            local_path: local_path.clone(),
            remote_path: remote_path.clone(),
            bytes_done: 0,
            total_bytes,
            status: TransferStatus::Running,
        },
    );
    emitter.update(0, true);

    let mut local = match tokio::fs::File::open(&local_path).await {
        Ok(file) => file,
        Err(err) => {
            emitter.finish(TransferStatus::Failed(format!("Local open failed: {err}")));
            return;
        }
    };
    let mut remote = match session
        .open_with_flags(
            remote_path.as_str(),
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
        )
        .await
    {
        Ok(file) => file,
        Err(err) => {
            emitter.finish(TransferStatus::Failed(format!("Remote open failed: {err}")));
            return;
        }
    };

    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut done: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(remote);
            emitter.finish(TransferStatus::Cancelled);
            return;
        }
        let n = match local.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) => {
                drop(remote);
                emitter.finish(TransferStatus::Failed(format!("Read failed: {err}")));
                return;
            }
        };
        if let Err(err) = remote.write_all(&buf[..n]).await {
            emitter.finish(TransferStatus::Failed(format!("Write failed: {err}")));
            return;
        }
        done += n as u64;
        emitter.update(done, false);
    }

    if let Err(err) = remote.close().await {
        emitter.finish(TransferStatus::Failed(format!("Close failed: {err}")));
        return;
    }
    emitter.update(done, true);
    emitter.finish(TransferStatus::Completed);
    shared.emit(SftpEvent::MutationDone {
        reload_dir: remote_dir.clone(),
        message: format!("Uploaded {file_name}"),
    });
    load_dir_into(&session, &remote_dir, &shared).await;
}

// ---------------------------------------------------------------------------
// Tests (pure helpers)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: SftpEntryKind, size: u64, mtime: Option<u64>) -> SftpEntry {
        SftpEntry {
            name: name.to_string(),
            full_path: format!("/root/{name}"),
            kind,
            size,
            mtime,
            permissions: None,
        }
    }

    // -- join_remote_path ---------------------------------------------------

    #[test]
    fn join_root() {
        assert_eq!(join_remote_path("/", "etc"), "/etc");
        assert_eq!(join_remote_path("/", "a.txt"), "/a.txt");
    }

    #[test]
    fn join_trailing_slash() {
        assert_eq!(join_remote_path("/home/u/", "a.txt"), "/home/u/a.txt");
        assert_eq!(join_remote_path("/home/u///", "a.txt"), "/home/u/a.txt");
        assert_eq!(join_remote_path("/home/u", "a.txt"), "/home/u/a.txt");
    }

    #[test]
    fn join_empty_and_absolute_name() {
        assert_eq!(join_remote_path("", "a"), "a");
        assert_eq!(join_remote_path("/home/u", ""), "/home/u");
        assert_eq!(join_remote_path("", ""), "");
        assert_eq!(join_remote_path("/home/u", "/abs"), "/abs");
    }

    // -- parent_remote_path -------------------------------------------------

    #[test]
    fn parent_of_root() {
        assert_eq!(parent_remote_path("/"), "/");
        assert_eq!(parent_remote_path("///"), "/");
    }

    #[test]
    fn parent_of_top_level() {
        assert_eq!(parent_remote_path("/etc"), "/");
    }

    #[test]
    fn parent_trims_trailing_slashes() {
        assert_eq!(parent_remote_path("/a/b/c/"), "/a/b");
        assert_eq!(parent_remote_path("/a/b/c"), "/a/b");
        assert_eq!(parent_remote_path("/a/b/"), "/a");
    }

    #[test]
    fn parent_of_relative() {
        assert_eq!(parent_remote_path("foo/bar"), "foo");
        assert_eq!(parent_remote_path("foo"), "");
        assert_eq!(parent_remote_path("foo/"), "");
    }

    // -- shell_quote_single -------------------------------------------------

    #[test]
    fn quote_plain() {
        assert_eq!(shell_quote_single("/home/user"), "'/home/user'");
    }

    #[test]
    fn quote_spaces() {
        assert_eq!(shell_quote_single("/tmp/a b c"), "'/tmp/a b c'");
    }

    #[test]
    fn quote_single_quote() {
        assert_eq!(shell_quote_single("/tmp/a'b c"), "'/tmp/a'\\''b c'");
        assert_eq!(shell_quote_single("'"), "''\\'''");
    }

    #[test]
    fn quote_shell_metacharacters() {
        let path = "/tmp/$(rm -rf /); echo `id` & * ? [x] | > < \"q\"";
        let quoted = shell_quote_single(path);
        assert!(quoted.starts_with('\''));
        assert!(quoted.ends_with('\''));
        // Every internal quote is escaped as '\''
        assert_eq!(quoted.matches("'\\''").count(), 0);
        assert_eq!(quoted, format!("'{path}'"));
    }

    // -- sort_and_filter_entries -------------------------------------------

    #[test]
    fn filter_hidden_and_dot_entries() {
        let entries = vec![
            entry(".", SftpEntryKind::Dir, 0, None),
            entry("..", SftpEntryKind::Dir, 0, None),
            entry(".bashrc", SftpEntryKind::File, 10, None),
            entry("readme", SftpEntryKind::File, 20, None),
        ];
        let shown = sort_and_filter_entries(&entries, true, SftpSortKey::Name, true);
        let names: Vec<_> = shown.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec![".bashrc", "readme"]);

        let hidden = sort_and_filter_entries(&entries, false, SftpSortKey::Name, true);
        let names: Vec<_> = hidden.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["readme"]);
    }

    #[test]
    fn dirs_always_first() {
        let entries = vec![
            entry("a.txt", SftpEntryKind::File, 1, Some(10)),
            entry("zzz", SftpEntryKind::Dir, 0, Some(1)),
            entry("m.txt", SftpEntryKind::File, 100, Some(20)),
            entry("aaa", SftpEntryKind::Dir, 0, Some(5)),
            entry("link", SftpEntryKind::Symlink, 0, Some(3)),
        ];
        // Descending name: dirs still first, then non-dirs descending.
        let sorted = sort_and_filter_entries(&entries, true, SftpSortKey::Name, false);
        let names: Vec<_> = sorted.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["zzz", "aaa", "m.txt", "link", "a.txt"]);
    }

    #[test]
    fn name_sort_case_insensitive_with_tiebreak() {
        let entries = vec![
            entry("b", SftpEntryKind::File, 1, None),
            entry("A", SftpEntryKind::File, 1, None),
            entry("a", SftpEntryKind::File, 1, None),
            entry("C", SftpEntryKind::File, 1, None),
        ];
        let asc = sort_and_filter_entries(&entries, true, SftpSortKey::Name, true);
        let names: Vec<_> = asc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["A", "a", "b", "C"]);

        let desc = sort_and_filter_entries(&entries, true, SftpSortKey::Name, false);
        let names: Vec<_> = desc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["C", "b", "a", "A"]);
    }

    #[test]
    fn sort_by_size_asc_and_desc() {
        let entries = vec![
            entry("small", SftpEntryKind::File, 10, None),
            entry("big", SftpEntryKind::File, 1000, None),
            entry("mid", SftpEntryKind::File, 100, None),
        ];
        let asc = sort_and_filter_entries(&entries, true, SftpSortKey::Size, true);
        let names: Vec<_> = asc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["small", "mid", "big"]);

        let desc = sort_and_filter_entries(&entries, true, SftpSortKey::Size, false);
        let names: Vec<_> = desc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["big", "mid", "small"]);
    }

    #[test]
    fn sort_by_modified_asc_and_desc_with_none() {
        let entries = vec![
            entry("old", SftpEntryKind::File, 1, Some(100)),
            entry("new", SftpEntryKind::File, 1, Some(300)),
            entry("none", SftpEntryKind::File, 1, None),
            entry("mid", SftpEntryKind::File, 1, Some(200)),
        ];
        let asc = sort_and_filter_entries(&entries, true, SftpSortKey::Modified, true);
        let names: Vec<_> = asc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["none", "old", "mid", "new"]);

        let desc = sort_and_filter_entries(&entries, true, SftpSortKey::Modified, false);
        let names: Vec<_> = desc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["new", "mid", "old", "none"]);
    }

    #[test]
    fn dirs_first_preserved_by_size_and_modified() {
        let entries = vec![
            entry("file_big", SftpEntryKind::File, 9999, Some(9999)),
            entry("dir_big", SftpEntryKind::Dir, 500, Some(500)),
            entry("dir_small", SftpEntryKind::Dir, 10, Some(10)),
        ];
        let sorted = sort_and_filter_entries(&entries, true, SftpSortKey::Size, true);
        let names: Vec<_> = sorted.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["dir_small", "dir_big", "file_big"]);

        let sorted = sort_and_filter_entries(&entries, true, SftpSortKey::Modified, false);
        let names: Vec<_> = sorted.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["dir_big", "dir_small", "file_big"]);
    }

    // -- format_bytes -------------------------------------------------------

    #[test]
    fn format_bytes_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1500), "1.5 KB");
        assert_eq!(format_bytes(12_300_000), "12.3 MB");
        assert_eq!(format_bytes(2_100_000_000), "2.1 GB");
        assert_eq!(format_bytes(1_000), "1.0 KB");
    }

    // -- format_permissions -------------------------------------------------

    #[test]
    fn format_permissions_masks_type_bits() {
        assert_eq!(format_permissions(Some(0o100_755)), "rwxr-xr-x");
        assert_eq!(format_permissions(Some(0o644)), "rw-r--r--");
        assert_eq!(format_permissions(Some(0o000)), "---------");
        assert_eq!(format_permissions(Some(0o777)), "rwxrwxrwx");
        assert_eq!(format_permissions(Some(0o750)), "rwxr-x---");
    }

    #[test]
    fn format_permissions_none() {
        assert_eq!(format_permissions(None), "---------");
    }

    // -- format_mtime -------------------------------------------------------

    #[test]
    fn format_mtime_none() {
        assert_eq!(format_mtime(None), "-");
    }

    #[test]
    fn format_mtime_epoch() {
        assert_eq!(format_mtime(Some(0)), "1970-01-01 00:00");
        assert_eq!(format_mtime(Some(1)), "1970-01-01 00:00");
        assert_eq!(format_mtime(Some(59)), "1970-01-01 00:00");
        assert_eq!(format_mtime(Some(60)), "1970-01-01 00:01");
    }

    #[test]
    fn format_mtime_known_timestamps() {
        // 2024-02-29 12:34:56 UTC -> "2024-02-29 12:34"
        assert_eq!(format_mtime(Some(1_709_210_096)), "2024-02-29 12:34");
        // 2023-12-31 23:59 UTC
        assert_eq!(format_mtime(Some(1_704_067_140)), "2023-12-31 23:59");
        // 2020-02-29 00:00 UTC (leap day)
        assert_eq!(format_mtime(Some(1_582_934_400)), "2020-02-29 00:00");
        // 2000-02-29 (century leap year rule)
        assert_eq!(format_mtime(Some(951_782_400)), "2000-02-29 00:00");
        // 2100-03-01 00:00 UTC (2100 is not a leap year)
        assert_eq!(format_mtime(Some(4_107_542_400)), "2100-03-01 00:00");
    }

    #[test]
    fn format_mtime_uses_pure_calendar_math() {
        // Verify the civil date algorithm against a known reference:
        // 2025-07-04 15:30 UTC = 1_751_643_000
        assert_eq!(format_mtime(Some(1_751_643_000)), "2025-07-04 15:30");
    }

    // -- small sanity for entry conversion ---------------------------------

    #[test]
    fn entry_from_attrs_maps_fields() {
        let attrs = FileAttributes {
            size: Some(42),
            permissions: Some(0o100_644),
            mtime: Some(1_700_000_000),
            ..Default::default()
        };
        let e = entry_from_attrs("f.txt", "/f.txt", &attrs);
        assert_eq!(e.name, "f.txt");
        assert_eq!(e.full_path, "/f.txt");
        assert_eq!(e.kind, SftpEntryKind::File);
        assert_eq!(e.size, 42);
        assert_eq!(e.mtime, Some(1_700_000_000));
        assert_eq!(e.permissions, Some(0o100_644));
    }
}
