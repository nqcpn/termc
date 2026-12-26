//! Background upload/download transfer tasks and throttled progress emission.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileType, OpenFlags};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Semaphore, mpsc as tokio_mpsc};

use crate::i18n::t;

use super::client::{SftpShared, load_dir_into};
use super::drag_drop::collect_local_dir_plan;
use super::join_remote_path;
use super::types::{
    RemoteTreeEntry, SftpEvent, StreamChunk, TransferDirection, TransferItem, TransferStatus,
};

/// Transfer I/O chunk size: 32 KiB.
const CHUNK_SIZE: usize = 32 * 1024;
/// Streaming drag-download chunk size: 64 KiB.
const STREAM_CHUNK_SIZE: usize = 64 * 1024;
/// Maximum concurrent file uploads when dropping a local directory.
const MAX_CONCURRENT_DIR_UPLOADS: usize = 4;
/// Safety caps when recursively listing a remote directory for drag-out.
const MAX_REMOTE_TREE_DEPTH: usize = 32;
const MAX_REMOTE_TREE_ENTRIES: usize = 4096;
/// Minimum interval between progress events for a running transfer.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(60);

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

pub(super) async fn download_task(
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
        emitter.finish(TransferStatus::Failed(
            t!("sftp.errors.create_local_dir_failed", err = err).into_owned(),
        ));
        return;
    }

    let mut remote = match session.open(remote_path.as_str()).await {
        Ok(file) => file,
        Err(err) => {
            emitter.finish(TransferStatus::Failed(
                t!("sftp.errors.remote_open_failed", err = err).into_owned(),
            ));
            return;
        }
    };
    let mut local = match tokio::fs::File::create(&local_path).await {
        Ok(file) => file,
        Err(err) => {
            emitter.finish(TransferStatus::Failed(
                t!("sftp.errors.local_create_failed", err = err).into_owned(),
            ));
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
                emitter.finish(TransferStatus::Failed(
                    t!("sftp.errors.read_failed", err = err).into_owned(),
                ));
                return;
            }
        };
        if let Err(err) = local.write_all(&buf[..n]).await {
            drop(local);
            let _ = tokio::fs::remove_file(&local_path).await;
            emitter.finish(TransferStatus::Failed(
                t!("sftp.errors.write_failed", err = err).into_owned(),
            ));
            return;
        }
        done += n as u64;
        emitter.update(done, false);
    }

    if let Err(err) = local.flush().await {
        emitter.finish(TransferStatus::Failed(
            t!("sftp.errors.flush_failed", err = err).into_owned(),
        ));
        return;
    }
    drop(local);
    let _ = remote.close().await;
    emitter.update(done, true);
    emitter.finish(TransferStatus::Completed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UploadOptions {
    refresh_after: bool,
    emit_mutation_done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileUploadOutcome {
    Completed,
    Cancelled,
    Failed,
}

pub(super) async fn upload_task(
    session: Arc<SftpSession>,
    id: u64,
    local_path: PathBuf,
    remote_dir: String,
    refresh_after: bool,
    cancel: Arc<AtomicBool>,
    shared: Arc<SftpShared>,
) {
    upload_file_inner(
        session,
        id,
        local_path,
        remote_dir,
        UploadOptions {
            refresh_after,
            emit_mutation_done: true,
        },
        cancel,
        shared,
    )
    .await;
}

async fn upload_file_inner(
    session: Arc<SftpSession>,
    id: u64,
    local_path: PathBuf,
    remote_dir: String,
    options: UploadOptions,
    cancel: Arc<AtomicBool>,
    shared: Arc<SftpShared>,
) -> FileUploadOutcome {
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
            emitter.finish(TransferStatus::Failed(
                t!("sftp.errors.local_open_failed", err = err).into_owned(),
            ));
            return FileUploadOutcome::Failed;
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
            emitter.finish(TransferStatus::Failed(
                t!("sftp.errors.remote_open_failed", err = err).into_owned(),
            ));
            return FileUploadOutcome::Failed;
        }
    };

    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut done: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(remote);
            emitter.finish(TransferStatus::Cancelled);
            return FileUploadOutcome::Cancelled;
        }
        let n = match local.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) => {
                drop(remote);
                emitter.finish(TransferStatus::Failed(
                    t!("sftp.errors.read_failed", err = err).into_owned(),
                ));
                return FileUploadOutcome::Failed;
            }
        };
        if let Err(err) = remote.write_all(&buf[..n]).await {
            emitter.finish(TransferStatus::Failed(
                t!("sftp.errors.write_failed", err = err).into_owned(),
            ));
            return FileUploadOutcome::Failed;
        }
        done += n as u64;
        emitter.update(done, false);
    }

    if let Err(err) = remote.close().await {
        emitter.finish(TransferStatus::Failed(
            t!("sftp.errors.close_failed", err = err).into_owned(),
        ));
        return FileUploadOutcome::Failed;
    }
    emitter.update(done, true);
    emitter.finish(TransferStatus::Completed);
    if options.emit_mutation_done {
        shared.emit(SftpEvent::MutationDone {
            reload_dir: remote_dir.clone(),
            message: t!("sftp.notices.uploaded_file", name = file_name.as_str()).into_owned(),
        });
    }
    if options.refresh_after {
        load_dir_into(&session, &remote_dir, &shared).await;
    }
    FileUploadOutcome::Completed
}

/// Recursively upload a local directory tree into `remote_dir`, creating remote
/// subdirectories in parent-before-child order and streaming files through the
/// standard transfer queue with bounded concurrency.
pub(super) async fn upload_dir_task(
    session: Arc<SftpSession>,
    local_root: PathBuf,
    remote_dir: String,
    refresh_after: bool,
    next_id: Arc<AtomicU64>,
    shared: Arc<SftpShared>,
    runtime: tokio::runtime::Handle,
) {
    if shared.is_closed() {
        return;
    }

    let plan = match tokio::task::spawn_blocking(move || collect_local_dir_plan(&local_root)).await
    {
        Ok(Ok(plan)) => plan,
        Ok(Err(err)) => {
            shared.emit(SftpEvent::Error(
                t!("sftp.errors.scan_local_folder_failed", err = err).into_owned(),
            ));
            return;
        }
        Err(err) => {
            shared.emit(SftpEvent::Error(
                t!("sftp.errors.scan_local_folder_task_failed", err = err).into_owned(),
            ));
            return;
        }
    };

    if shared.is_closed() {
        return;
    }

    // 1. Create remote directories shallow-to-deep.
    for segments in &plan.dirs {
        if shared.is_closed() {
            return;
        }
        let mut target = remote_dir.clone();
        for seg in segments {
            target = join_remote_path(&target, seg);
        }
        if let Err(err) = session.create_dir(target.as_str()).await {
            if shared.is_closed() {
                return;
            }
            // Tolerate pre-existing remote directories so merging/re-uploading works.
            let already_dir = session
                .metadata(target.as_str())
                .await
                .is_ok_and(|meta| meta.is_dir());
            if !already_dir {
                shared.emit(SftpEvent::Error(
                    t!(
                        "sftp.errors.create_remote_folder_failed",
                        path = target.as_str(),
                        err = err
                    )
                    .into_owned(),
                ));
                return;
            }
        }
    }

    if shared.is_closed() {
        return;
    }

    // 2. Upload discovered files with bounded concurrency, suppressing per-file
    //    `MutationDone` spam while preserving individual `TransferUpdated`
    //    progress rows and failure reporting, then emit one folder-level summary.
    run_upload_dir_files(
        &plan.root_name,
        plan.files,
        &remote_dir,
        &shared,
        |local_file, target_dir, permit| {
            let id = next_id.fetch_add(1, Ordering::Relaxed);
            let cancel = Arc::new(AtomicBool::new(false));
            shared.register_cancel(id, Arc::clone(&cancel));
            let session_c = Arc::clone(&session);
            let shared_c = Arc::clone(&shared);
            let handle = runtime.spawn(async move {
                let _permit = permit;
                upload_file_inner(
                    session_c,
                    id,
                    local_file,
                    target_dir,
                    UploadOptions {
                        refresh_after: false,
                        emit_mutation_done: false,
                    },
                    cancel,
                    shared_c,
                )
                .await
            });
            async move { handle.await.unwrap_or(FileUploadOutcome::Failed) }
        },
    )
    .await;

    if refresh_after && !shared.is_closed() {
        load_dir_into(&session, &remote_dir, &shared).await;
    }
}

async fn run_upload_dir_files<F, Fut>(
    root_name: &str,
    files: Vec<(PathBuf, Vec<String>)>,
    remote_dir: &str,
    shared: &Arc<SftpShared>,
    mut spawn_one: F,
) where
    F: FnMut(PathBuf, String, tokio::sync::OwnedSemaphorePermit) -> Fut,
    Fut: std::future::Future<Output = FileUploadOutcome>,
{
    let total_files = files.len();
    let handles = dispatch_upload_dir_files(files, remote_dir, shared, &mut spawn_one).await;

    let mut completed = 0usize;
    let mut failed = 0usize;
    let mut cancelled = 0usize;
    for handle in handles {
        match handle.await {
            FileUploadOutcome::Completed => completed += 1,
            FileUploadOutcome::Cancelled => cancelled += 1,
            FileUploadOutcome::Failed => failed += 1,
        }
    }

    if !shared.is_closed() && failed == 0 && cancelled == 0 && completed == total_files {
        shared.emit(SftpEvent::MutationDone {
            reload_dir: remote_dir.to_string(),
            message: t!("sftp.notices.uploaded_folder", name = root_name).into_owned(),
        });
    }
}

async fn dispatch_upload_dir_files<T, F>(
    files: Vec<(PathBuf, Vec<String>)>,
    remote_dir: &str,
    shared: &Arc<SftpShared>,
    mut spawn_one: F,
) -> Vec<T>
where
    F: FnMut(PathBuf, String, tokio::sync::OwnedSemaphorePermit) -> T,
{
    let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_DIR_UPLOADS));
    let mut handles = Vec::with_capacity(files.len());

    for (local_file, parent_segments) in files {
        if shared.is_closed() {
            break;
        }
        let Ok(permit) = Arc::clone(&sem).acquire_owned().await else {
            break;
        };
        if shared.is_closed() {
            drop(permit);
            break;
        }
        let mut target_dir = remote_dir.to_string();
        for seg in &parent_segments {
            target_dir = join_remote_path(&target_dir, seg);
        }
        handles.push(spawn_one(local_file, target_dir, permit));
    }

    handles
}

/// Stream a remote file directly into a bounded channel consumed by a Windows
/// OLE `IStream` (outbound drag-and-drop), reporting live progress and cancel
/// state in the SFTP Transfers panel without writing temporary files to disk.
#[allow(clippy::too_many_arguments)]
pub(super) async fn stream_download_task(
    session: Arc<SftpSession>,
    id: u64,
    remote_path: String,
    display_name: String,
    total_bytes: Option<u64>,
    cancel: Arc<AtomicBool>,
    chunk_tx: tokio_mpsc::Sender<StreamChunk>,
    shared: Arc<SftpShared>,
) {
    let mut emitter = ProgressEmitter::new(
        Arc::clone(&shared),
        TransferItem {
            id,
            direction: TransferDirection::Download,
            file_name: display_name,
            local_path: PathBuf::from("Explorer"),
            remote_path: remote_path.clone(),
            bytes_done: 0,
            total_bytes,
            status: TransferStatus::Running,
        },
    );
    emitter.update(0, true);

    let mut remote = match session.open(remote_path.as_str()).await {
        Ok(file) => file,
        Err(err) => {
            let msg = t!("sftp.errors.remote_open_failed", err = err).into_owned();
            let _ = chunk_tx.send(StreamChunk::Error(msg.clone())).await;
            emitter.finish(TransferStatus::Failed(msg));
            return;
        }
    };

    let mut buf = vec![0u8; STREAM_CHUNK_SIZE];
    let mut done: u64 = 0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = remote.close().await;
            emitter.finish(TransferStatus::Cancelled);
            return;
        }
        let n = match remote.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) => {
                let msg = t!("sftp.errors.read_failed", err = err).into_owned();
                let _ = chunk_tx.send(StreamChunk::Error(msg.clone())).await;
                let _ = remote.close().await;
                emitter.finish(TransferStatus::Failed(msg));
                return;
            }
        };
        let chunk = buf[..n].to_vec();
        let permit = loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = remote.close().await;
                emitter.finish(TransferStatus::Cancelled);
                return;
            }
            tokio::select! {
                res = chunk_tx.reserve() => match res {
                    Ok(permit) => break permit,
                    Err(_) => {
                        // Explorer closed or cancelled the IStream early.
                        let _ = remote.close().await;
                        emitter.finish(TransferStatus::Cancelled);
                        return;
                    }
                },
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        };
        permit.send(StreamChunk::Data(chunk));
        done += n as u64;
        emitter.update(done, false);
    }

    let _ = remote.close().await;

    // Emit the explicit EOF sentinel while staying responsive to cancellation.
    // If Explorer already released the IStream after reading exact `total_size`
    // bytes (so `cancel` was NOT set), treat a closed receiver here as normal
    // completion rather than cancellation.
    loop {
        if cancel.load(Ordering::Relaxed) {
            emitter.finish(TransferStatus::Cancelled);
            return;
        }
        tokio::select! {
            res = chunk_tx.reserve() => {
                if let Ok(permit) = res {
                    permit.send(StreamChunk::Eof);
                }
                break;
            }
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }

    emitter.update(done, true);
    emitter.finish(TransferStatus::Completed);
}

/// Recursively list a remote directory tree in breadth-first (parent-before-child)
/// order for Windows OLE `CFSTR_FILEDESCRIPTORW` export.
pub(super) async fn collect_remote_tree(
    session: &SftpSession,
    remote_root: &str,
    root_name: &str,
) -> Result<Vec<RemoteTreeEntry>, String> {
    let root_meta = session.metadata(remote_root).await.ok();
    let mut result = vec![RemoteTreeEntry {
        relative_segments: vec![root_name.to_string()],
        remote_path: remote_root.to_string(),
        is_dir: true,
        size: 0,
        mtime: root_meta.and_then(|m| m.mtime.map(u64::from)),
    }];

    let mut queue: VecDeque<(String, Vec<String>, usize)> = VecDeque::new();
    queue.push_back((remote_root.to_string(), vec![root_name.to_string()], 0));

    while let Some((dir_path, segments, depth)) = queue.pop_front() {
        if depth >= MAX_REMOTE_TREE_DEPTH || result.len() >= MAX_REMOTE_TREE_ENTRIES {
            break;
        }
        let read_dir = match session.read_dir(dir_path.as_str()).await {
            Ok(rd) => rd,
            Err(err) if depth == 0 => {
                return Err(format!("Failed to read {dir_path}: {err}"));
            }
            Err(err) => {
                // Skip unreadable subdirectories rather than aborting the entire dragged tree.
                log::warn!("Skipping unreadable remote directory {dir_path}: {err}");
                continue;
            }
        };

        let mut children: Vec<(String, String, FileType, u64, Option<u64>)> = Vec::new();
        for entry in read_dir {
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let ft = entry.file_type();
            if ft == FileType::Symlink || ft == FileType::Other {
                continue;
            }
            let attrs = entry.metadata();
            let full_path = join_remote_path(&dir_path, &name);
            children.push((
                name,
                full_path,
                ft,
                attrs.size.unwrap_or(0),
                attrs.mtime.map(u64::from),
            ));
        }

        // Directories first, then alphabetical for deterministic descriptors.
        children.sort_by(|a, b| {
            let a_dir = a.2 == FileType::Dir;
            let b_dir = b.2 == FileType::Dir;
            b_dir.cmp(&a_dir).then_with(|| a.0.cmp(&b.0))
        });

        for (name, full_path, ft, size, mtime) in children {
            if result.len() >= MAX_REMOTE_TREE_ENTRIES {
                break;
            }
            let mut child_segments = segments.clone();
            child_segments.push(name);
            let is_dir = ft == FileType::Dir;
            result.push(RemoteTreeEntry {
                relative_segments: child_segments.clone(),
                remote_path: full_path.clone(),
                is_dir,
                size: if is_dir { 0 } else { size },
                mtime,
            });
            if is_dir {
                queue.push_back((full_path, child_segments, depth + 1));
            }
        }
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc as std_mpsc;

    #[test]
    fn upload_dir_dispatch_stops_immediately_when_shared_closes() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (tx, _rx) = std_mpsc::channel();
        let shared = Arc::new(SftpShared::new_for_test(tx));

        let files: Vec<(PathBuf, Vec<String>)> = (0..10)
            .map(|i| (PathBuf::from(format!("f{i}.txt")), vec!["root".into()]))
            .collect();

        let dispatched = rt.block_on(async {
            let mut count = 0usize;
            dispatch_upload_dir_files(files, "/remote", &shared, |path, dir, permit| {
                count += 1;
                drop(permit);
                if count == 2 {
                    // Simulate closing the tab/window mid-folder-upload.
                    shared.cancel_all();
                }
                (path, dir)
            })
            .await
        });

        assert!(shared.is_closed());
        assert_eq!(
            dispatched.len(),
            2,
            "dispatch loop must stop spawning further uploads as soon as SftpShared closes"
        );
        assert_eq!(dispatched[0].1, "/remote/root");
        assert_eq!(dispatched[1].1, "/remote/root");

        // Any newly registered cancel token on an already-closed SftpShared is cancelled immediately.
        let late_cancel = Arc::new(AtomicBool::new(false));
        shared.register_cancel(999, Arc::clone(&late_cancel));
        assert!(late_cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn upload_dir_emits_single_folder_summary_without_per_file_mutation_spam() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (tx, rx) = std_mpsc::channel();
        let shared = Arc::new(SftpShared::new_for_test(tx));
        let next_id = Arc::new(AtomicU64::new(1));

        let files: Vec<(PathBuf, Vec<String>)> = (0..5)
            .map(|i| (PathBuf::from(format!("f{i}.txt")), vec!["photos".into()]))
            .collect();

        rt.block_on(run_upload_dir_files(
            "photos",
            files,
            "/remote",
            &shared,
            |local_file, target_dir, permit| {
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                let shared_c = Arc::clone(&shared);
                let handle = tokio::spawn(async move {
                    let _permit = permit;
                    let file_name = local_file
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    let remote_path = join_remote_path(&target_dir, &file_name);
                    let mut emitter = ProgressEmitter::new(
                        shared_c,
                        TransferItem {
                            id,
                            direction: TransferDirection::Upload,
                            file_name,
                            local_path: local_file,
                            remote_path,
                            bytes_done: 0,
                            total_bytes: Some(12),
                            status: TransferStatus::Running,
                        },
                    );
                    emitter.update(0, true);
                    emitter.finish(TransferStatus::Completed);
                    FileUploadOutcome::Completed
                });
                async move { handle.await.unwrap_or(FileUploadOutcome::Failed) }
            },
        ));

        let events: Vec<SftpEvent> = rx.try_iter().collect();
        let mutation_msgs: Vec<(String, String)> = events
            .iter()
            .filter_map(|e| match e {
                SftpEvent::MutationDone {
                    reload_dir,
                    message,
                } => Some((reload_dir.clone(), message.clone())),
                _ => None,
            })
            .collect();
        let completed_ids: Vec<u64> = events
            .iter()
            .filter_map(|e| match e {
                SftpEvent::TransferUpdated(item) if item.status == TransferStatus::Completed => {
                    Some(item.id)
                }
                _ => None,
            })
            .collect();

        assert_eq!(
            completed_ids.len(),
            5,
            "every uploaded file must still report its own TransferUpdated completion row"
        );
        assert_eq!(
            mutation_msgs,
            vec![(
                "/remote".to_string(),
                t!("sftp.notices.uploaded_folder", name = "photos").into_owned()
            )],
            "bulk folder upload must emit exactly one folder-level MutationDone summary"
        );
    }

    #[test]
    fn upload_dir_preserves_per_file_failure_and_skips_false_success_summary() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (tx, rx) = std_mpsc::channel();
        let shared = Arc::new(SftpShared::new_for_test(tx));
        let next_id = Arc::new(AtomicU64::new(1));

        let files = vec![
            (PathBuf::from("ok1.txt"), vec!["batch".into()]),
            (PathBuf::from("bad.txt"), vec!["batch".into()]),
            (PathBuf::from("ok2.txt"), vec!["batch".into()]),
        ];

        rt.block_on(run_upload_dir_files(
            "batch",
            files,
            "/remote",
            &shared,
            |local_file, target_dir, permit| {
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                let shared_c = Arc::clone(&shared);
                let handle = tokio::spawn(async move {
                    let _permit = permit;
                    let file_name = local_file
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    let fail = file_name == "bad.txt";
                    let remote_path = join_remote_path(&target_dir, &file_name);
                    let mut emitter = ProgressEmitter::new(
                        shared_c,
                        TransferItem {
                            id,
                            direction: TransferDirection::Upload,
                            file_name,
                            local_path: local_file,
                            remote_path,
                            bytes_done: 0,
                            total_bytes: Some(8),
                            status: TransferStatus::Running,
                        },
                    );
                    emitter.update(0, true);
                    if fail {
                        emitter.finish(TransferStatus::Failed("permission denied".into()));
                        FileUploadOutcome::Failed
                    } else {
                        emitter.finish(TransferStatus::Completed);
                        FileUploadOutcome::Completed
                    }
                });
                async move { handle.await.unwrap_or(FileUploadOutcome::Failed) }
            },
        ));

        let events: Vec<SftpEvent> = rx.try_iter().collect();
        let mutation_count = events
            .iter()
            .filter(|e| matches!(e, SftpEvent::MutationDone { .. }))
            .count();
        let failed_files: Vec<(String, String)> = events
            .iter()
            .filter_map(|e| match e {
                SftpEvent::TransferUpdated(item) => match &item.status {
                    TransferStatus::Failed(reason) => {
                        Some((item.file_name.clone(), reason.clone()))
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect();

        assert_eq!(mutation_count, 0);
        assert_eq!(
            failed_files,
            vec![("bad.txt".to_string(), "permission denied".to_string())]
        );
    }

    #[test]
    fn upload_dir_empty_folder_emits_single_folder_summary() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (tx, rx) = std_mpsc::channel();
        let shared = Arc::new(SftpShared::new_for_test(tx));

        rt.block_on(run_upload_dir_files(
            "empty_dir",
            Vec::new(),
            "/remote",
            &shared,
            |_, _, _| async { FileUploadOutcome::Completed },
        ));

        let events: Vec<SftpEvent> = rx.try_iter().collect();
        assert_eq!(events.len(), 1);
        match &events[0] {
            SftpEvent::MutationDone {
                reload_dir,
                message,
            } => {
                assert_eq!(reload_dir, "/remote");
                assert_eq!(
                    message,
                    &t!("sftp.notices.uploaded_folder", name = "empty_dir").into_owned()
                );
            }
            other => panic!("expected MutationDone, got {other:?}"),
        }
    }
}
