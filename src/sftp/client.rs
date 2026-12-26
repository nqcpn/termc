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
use russh_sftp::protocol::FileType;
use tokio::sync::mpsc as tokio_mpsc;

use crate::i18n::t;
use crate::session::ssh::SshClientHandler;

use super::join_remote_path;
use super::transfer::{
    collect_remote_tree, download_task, stream_download_task, upload_dir_task, upload_task,
};
use super::types::{
    RemoteEntryMetadata, RemoteTreeEntry, SftpEntry, SftpEntryKind, SftpEvent, StreamChunk,
};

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
        refresh_after: bool,
        cancel: Arc<AtomicBool>,
    },
    UploadDir {
        local_root: PathBuf,
        remote_dir: String,
        refresh_after: bool,
    },
    StreamDownload {
        id: u64,
        remote_path: String,
        display_name: String,
        total_bytes: Option<u64>,
        cancel: Arc<AtomicBool>,
        chunk_tx: tokio_mpsc::Sender<StreamChunk>,
    },
    CollectTree {
        remote_root: String,
        root_name: String,
        reply: std_mpsc::Sender<Result<Vec<RemoteTreeEntry>, String>>,
    },
    StatPath {
        remote_path: String,
        reply: std_mpsc::Sender<Result<RemoteEntryMetadata, String>>,
    },
    CancelTransfer(u64),
    Close,
}

/// Shared state between the control handle and the spawned worker task.
pub(super) struct SftpShared {
    event_tx: ParkMutex<std_mpsc::Sender<SftpEvent>>,
    cancels: ParkMutex<HashMap<u64, Arc<AtomicBool>>>,
    closed: AtomicBool,
    on_event: Arc<dyn Fn() + Send + Sync>,
}

impl SftpShared {
    #[cfg(test)]
    pub(super) fn new_for_test(event_tx: std_mpsc::Sender<SftpEvent>) -> Self {
        Self {
            event_tx: ParkMutex::new(event_tx),
            cancels: ParkMutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            on_event: Arc::new(|| {}),
        }
    }

    pub(super) fn emit(&self, event: SftpEvent) {
        let _ = self.event_tx.lock().send(event);
        (self.on_event)();
    }

    pub(super) fn register_cancel(&self, id: u64, cancel: Arc<AtomicBool>) {
        let mut cancels = self.cancels.lock();
        if self.is_closed() {
            cancel.store(true, Ordering::Relaxed);
            return;
        }
        cancels.insert(id, cancel);
    }

    pub(super) fn take_cancel(&self, id: u64) -> Option<Arc<AtomicBool>> {
        self.cancels.lock().remove(&id)
    }

    pub(super) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(super) fn cancel_all(&self) {
        let map = {
            let mut cancels = self.cancels.lock();
            self.closed.store(true, Ordering::Release);
            std::mem::take(&mut *cancels)
        };
        for cancel in map.values() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Active streaming download returned by [`SftpTransferHandle::start_stream_download`].
#[cfg_attr(not(windows), allow(dead_code))]
pub struct StreamDownloadHandle {
    pub cancel: Arc<AtomicBool>,
    pub chunk_rx: tokio_mpsc::Receiver<StreamChunk>,
}

/// Cloneable, thread-safe handle for initiating streaming downloads or remote
/// directory listings on an active [`SftpClient`] (used by outbound Windows
/// OLE drag-and-drop).
#[derive(Clone)]
pub struct SftpTransferHandle {
    cmd_tx: tokio_mpsc::UnboundedSender<SftpCommand>,
    shared: Arc<SftpShared>,
    next_id: Arc<AtomicU64>,
}

impl SftpTransferHandle {
    /// Start a streaming SFTP download backed by a bounded channel (8 chunks)
    /// so backpressure from Windows Explorer never buffers huge files in RAM
    /// and never blocks Tokio worker threads.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn start_stream_download(
        &self,
        remote_path: String,
        display_name: String,
        total_bytes: Option<u64>,
    ) -> StreamDownloadHandle {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.shared.register_cancel(id, Arc::clone(&cancel));
        let (chunk_tx, chunk_rx) = tokio_mpsc::channel(8);
        if self
            .cmd_tx
            .send(SftpCommand::StreamDownload {
                id,
                remote_path,
                display_name,
                total_bytes,
                cancel: Arc::clone(&cancel),
                chunk_tx,
            })
            .is_err()
        {
            cancel.store(true, Ordering::Relaxed);
            self.shared.take_cancel(id);
        }
        StreamDownloadHandle { cancel, chunk_rx }
    }

    /// Recursively enumerate a remote directory for outbound drag-and-drop,
    /// waiting at most `timeout`.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn collect_tree_blocking(
        &self,
        remote_root: String,
        root_name: String,
        timeout: Duration,
    ) -> Result<Vec<RemoteTreeEntry>, String> {
        let (tx, rx) = std_mpsc::channel();
        self.cmd_tx
            .send(SftpCommand::CollectTree {
                remote_root,
                root_name,
                reply: tx,
            })
            .map_err(|_| t!("sftp.errors.session_closed").into_owned())?;
        rx.recv_timeout(timeout)
            .map_err(|_| t!("sftp.errors.list_timeout").into_owned())?
    }

    /// Resolve target metadata for a remote path (following symlinks via `stat`),
    /// waiting at most `timeout`.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn stat_path_blocking(
        &self,
        remote_path: String,
        timeout: Duration,
    ) -> Result<RemoteEntryMetadata, String> {
        let (tx, rx) = std_mpsc::channel();
        self.cmd_tx
            .send(SftpCommand::StatPath {
                remote_path,
                reply: tx,
            })
            .map_err(|_| t!("sftp.errors.session_closed").into_owned())?;
        rx.recv_timeout(timeout)
            .map_err(|_| t!("sftp.errors.stat_timeout").into_owned())?
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn is_closed(&self) -> bool {
        self.cmd_tx.is_closed()
    }
}

/// Non-blocking handle to an async SFTP client.
pub struct SftpClient {
    event_rx: ParkMutex<std_mpsc::Receiver<SftpEvent>>,
    cmd_tx: tokio_mpsc::UnboundedSender<SftpCommand>,
    shared: Arc<SftpShared>,
    next_id: Arc<AtomicU64>,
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
            closed: AtomicBool::new(false),
            on_event,
        });
        let next_id = Arc::new(AtomicU64::new(1));

        let shared_task = Arc::clone(&shared);
        let next_id_task = Arc::clone(&next_id);
        let rt = runtime.clone();
        runtime.spawn(async move {
            run_client(handle, cmd_rx, rt, shared_task, next_id_task).await;
        });

        Self {
            event_rx: ParkMutex::new(event_rx),
            cmd_tx,
            shared,
            next_id,
        }
    }

    /// Create a cloneable transfer handle suitable for outbound drag-and-drop.
    pub fn transfer_handle(&self) -> SftpTransferHandle {
        SftpTransferHandle {
            cmd_tx: self.cmd_tx.clone(),
            shared: Arc::clone(&self.shared),
            next_id: Arc::clone(&self.next_id),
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

    /// Queue an upload into `remote_dir` and refresh `remote_dir` upon completion.
    pub fn upload(&self, local_path: PathBuf, remote_dir: String) -> u64 {
        self.upload_with_refresh(local_path, remote_dir, true)
    }

    /// Queue an upload into `remote_dir`, optionally reloading `remote_dir`
    /// after completion (`false` when uploading into a subfolder row while
    /// viewing its parent so the user is not navigated unexpectedly).
    pub fn upload_with_refresh(
        &self,
        local_path: PathBuf,
        remote_dir: String,
        refresh_after: bool,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.shared.register_cancel(id, Arc::clone(&cancel));
        self.send(SftpCommand::Upload {
            id,
            local_path,
            remote_dir,
            refresh_after,
            cancel,
        });
        id
    }

    /// Recursively upload a local directory into `remote_dir`.
    pub fn upload_dir(&self, local_root: PathBuf, remote_dir: String, refresh_after: bool) {
        self.send(SftpCommand::UploadDir {
            local_root,
            remote_dir,
            refresh_after,
        });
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
    next_id: Arc<AtomicU64>,
) {
    let session = match open_sftp_session(handle).await {
        Ok(session) => Arc::new(session),
        Err(err) => {
            shared.emit(SftpEvent::Error(
                t!("sftp.errors.connect_failed", err = err).into_owned(),
            ));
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
                            message: t!("sftp.notices.created_folder", name = name.as_str())
                                .into_owned(),
                        });
                        load_dir_into(&session, &parent_dir, &shared).await;
                    }
                    Err(err) => shared.emit(SftpEvent::Error(
                        t!(
                            "sftp.errors.create_folder_failed",
                            name = name.as_str(),
                            err = err
                        )
                        .into_owned(),
                    )),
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
                            message: t!("sftp.notices.renamed", name = new_name.as_str())
                                .into_owned(),
                        });
                        load_dir_into(&session, &parent_dir, &shared).await;
                    }
                    Err(err) => shared.emit(SftpEvent::Error(
                        t!(
                            "sftp.errors.rename_failed",
                            name = new_name.as_str(),
                            err = err
                        )
                        .into_owned(),
                    )),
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
                            message: t!("sftp.notices.deleted", name = name.as_str()).into_owned(),
                        });
                        load_dir_into(&session, &parent_dir, &shared).await;
                    }
                    Err(err) => {
                        let name = path.rsplit('/').next().unwrap_or(&path);
                        shared.emit(SftpEvent::Error(
                            t!("sftp.errors.delete_failed", name = name, err = err).into_owned(),
                        ));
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
                refresh_after,
                cancel,
            } => {
                let session = Arc::clone(&session);
                let shared = Arc::clone(&shared);
                runtime.spawn(async move {
                    upload_task(
                        session,
                        id,
                        local_path,
                        remote_dir,
                        refresh_after,
                        cancel,
                        shared,
                    )
                    .await;
                });
            }
            SftpCommand::UploadDir {
                local_root,
                remote_dir,
                refresh_after,
            } => {
                let session = Arc::clone(&session);
                let shared = Arc::clone(&shared);
                let next_id = Arc::clone(&next_id);
                let rt = runtime.clone();
                runtime.spawn(async move {
                    upload_dir_task(
                        session,
                        local_root,
                        remote_dir,
                        refresh_after,
                        next_id,
                        shared,
                        rt,
                    )
                    .await;
                });
            }
            SftpCommand::StreamDownload {
                id,
                remote_path,
                display_name,
                total_bytes,
                cancel,
                chunk_tx,
            } => {
                let session = Arc::clone(&session);
                let shared = Arc::clone(&shared);
                runtime.spawn(async move {
                    stream_download_task(
                        session,
                        id,
                        remote_path,
                        display_name,
                        total_bytes,
                        cancel,
                        chunk_tx,
                        shared,
                    )
                    .await;
                });
            }
            SftpCommand::CollectTree {
                remote_root,
                root_name,
                reply,
            } => {
                let session = Arc::clone(&session);
                runtime.spawn(async move {
                    let result = collect_remote_tree(&session, &remote_root, &root_name).await;
                    let _ = reply.send(result);
                });
            }
            SftpCommand::StatPath { remote_path, reply } => {
                let session = Arc::clone(&session);
                runtime.spawn(async move {
                    let result = session
                        .metadata(remote_path.as_str())
                        .await
                        .map(|attrs| RemoteEntryMetadata {
                            is_dir: attrs.is_dir(),
                            size: attrs.size.unwrap_or(0),
                            mtime: attrs.mtime.map(u64::from),
                        })
                        .map_err(|err| format!("stat {remote_path} failed: {err}"));
                    let _ = reply.send(result);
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
            .map_err(|err| t!("sftp.errors.channel_open_failed", err = err).into_owned())?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|err| t!("sftp.errors.subsystem_failed", err = err).into_owned())?;
        SftpSession::new(channel.into_stream())
            .await
            .map_err(|err| t!("sftp.errors.handshake_failed", err = err).into_owned())
    };
    match tokio::time::timeout(CONNECT_TIMEOUT, fut).await {
        Ok(result) => result,
        Err(_) => Err(t!("sftp.errors.subsystem_timeout").into_owned()),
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
            shared.emit(SftpEvent::Error(
                t!("sftp.errors.load_dir_failed", path = path, err = err).into_owned(),
            ));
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

#[cfg(test)]
mod tests {
    use super::*;
    use russh_sftp::protocol::FileAttributes;
    use std::sync::Barrier;

    /// Build an `SftpEntry` from raw attributes.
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

    #[test]
    fn register_cancel_never_races_past_cancel_all() {
        for round in 0..64u64 {
            let (tx, _rx) = std_mpsc::channel();
            let shared = Arc::new(SftpShared::new_for_test(tx));
            let barrier = Arc::new(Barrier::new(5));
            let mut handles = Vec::with_capacity(4);
            let mut tokens = Vec::with_capacity(4 * 32);

            for worker in 0..4u64 {
                let shared_c = Arc::clone(&shared);
                let barrier_c = Arc::clone(&barrier);
                let worker_tokens: Vec<(u64, Arc<AtomicBool>)> = (0..32u64)
                    .map(|i| {
                        let id = round * 1000 + worker * 100 + i;
                        (id, Arc::new(AtomicBool::new(false)))
                    })
                    .collect();
                for (_, tok) in &worker_tokens {
                    tokens.push(Arc::clone(tok));
                }
                handles.push(std::thread::spawn(move || {
                    barrier_c.wait();
                    for (id, tok) in worker_tokens {
                        shared_c.register_cancel(id, tok);
                    }
                }));
            }

            barrier.wait();
            shared.cancel_all();

            for h in handles {
                h.join().expect("register thread panicked");
            }

            assert!(shared.is_closed());
            assert!(
                shared.cancels.lock().is_empty(),
                "no cancel token may remain uncancelled in the map after cancel_all"
            );
            assert!(
                tokens.iter().all(|tok| tok.load(Ordering::Relaxed)),
                "every token registered before or during cancel_all must be cancelled"
            );
        }
    }
}
