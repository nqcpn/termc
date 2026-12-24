//! Async SFTP control handle, shared event/cancel state, and session/directory
//! worker loop.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use parking_lot::Mutex as ParkMutex;
use russh::client::Handle;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, FileType};
use tokio::sync::mpsc as tokio_mpsc;

use crate::session::ssh::SshClientHandler;

use super::join_remote_path;
use super::transfer::{download_task, upload_task};
use super::types::{SftpEntry, SftpEntryKind, SftpEvent};

/// How long a connect attempt waits for the SFTP subsystem handshake before
/// reporting a timeout error.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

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
pub(super) struct SftpShared {
    event_tx: ParkMutex<std_mpsc::Sender<SftpEvent>>,
    cancels: ParkMutex<HashMap<u64, Arc<AtomicBool>>>,
    on_event: Arc<dyn Fn() + Send + Sync>,
}

impl SftpShared {
    pub(super) fn emit(&self, event: SftpEvent) {
        let _ = self.event_tx.lock().send(event);
        (self.on_event)();
    }

    fn register_cancel(&self, id: u64, cancel: Arc<AtomicBool>) {
        self.cancels.lock().insert(id, cancel);
    }

    pub(super) fn take_cancel(&self, id: u64) -> Option<Arc<AtomicBool>> {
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
pub(super) async fn load_dir_into(session: &SftpSession, path: &str, shared: &SftpShared) {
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

#[cfg(test)]
mod tests {
    use super::*;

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
