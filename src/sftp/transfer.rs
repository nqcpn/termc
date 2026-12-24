//! Background upload/download transfer tasks and throttled progress emission.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::client::{SftpShared, load_dir_into};
use super::join_remote_path;
use super::types::{SftpEvent, TransferDirection, TransferItem, TransferStatus};

/// Transfer I/O chunk size: 32 KiB.
const CHUNK_SIZE: usize = 32 * 1024;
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

pub(super) async fn upload_task(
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
