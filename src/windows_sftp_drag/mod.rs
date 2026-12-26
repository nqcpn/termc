//! Windows OLE outbound drag-and-drop for SFTP files and directories
//! (`SFTP sidebar -> Windows Explorer / Desktop`).
//!
//! Architecture:
//! - Implements `IDataObject` + `IDataObjectAsyncCapability` + `IDropSource` +
//!   `IStream` using `windows-sys 0.59` (zero extra crate dependencies).
//! - Exposes `CFSTR_FILEDESCRIPTORW` (`TYMED_HGLOBAL`), `CFSTR_FILECONTENTS`
//!   (`TYMED_ISTREAM`), and `CFSTR_PREFERREDDROPEFFECT` (`DROPEFFECT_COPY`),
//!   plus a dynamic `SetData`/`GetData` format store for `IDragSourceHelper`
//!   and Windows Shell drag tooltips (`DropDescription`, `DragImageBits`, etc.).
//! - Because `IDataObjectAsyncCapability::GetAsyncMode` returns `TRUE`, Windows
//!   Explorer calls `StartOperation` and returns from `DoDragDrop` immediately
//!   upon drop, keeping Termc's UI thread responsive even for multi-gigabyte
//!   downloads.
//! - Each `CFSTR_FILECONTENTS` `IStream` is created on a dedicated background
//!   COM MTA thread (`COINIT_MULTITHREADED`) and marshaled to the calling STA
//!   thread via `CoMarshalInterThreadInterfaceInStream` /
//!   `CoGetInterfaceAndReleaseStream`. Explorer's cross-process `IStream::Read`
//!   calls execute directly in Termc's MTA, pulling chunks from the Tokio SFTP
//!   download task over a bounded channel without ever blocking the UI thread
//!   or leaving temporary files on disk.

#![cfg(windows)]

mod com_types;
mod data_object;
mod drop_source;
mod stream;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use tokio::sync::mpsc as tokio_mpsc;
use windows_sys::Win32::Foundation::{DRAGDROP_S_DROP, HWND};
use windows_sys::Win32::System::Ole::{
    DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, OleInitialize, OleUninitialize,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, PostMessageW, WM_LBUTTONUP,
};

use crate::sftp::{
    SftpEntry, SftpEntryKind, SftpTransferHandle, StreamChunk, VirtualDragEntry,
    build_virtual_drag_entries, sanitize_windows_filename, single_file_virtual_entry,
};

use com_types::com_release;
use data_object::VirtualFileDataObject;
use drop_source::{SftpDropSource, attach_drag_image};

/// Timeout for recursively listing a dragged remote directory when Explorer
/// requests `CFSTR_FILEDESCRIPTORW`.
const REMOTE_TREE_LIST_TIMEOUT: Duration = Duration::from_secs(8);
/// Timeout for resolving a dragged symlink's target metadata via `stat`.
const REMOTE_SYMLINK_STAT_TIMEOUT: Duration = Duration::from_secs(3);

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Outcome of a Windows OLE outbound drag-and-drop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutboundDragOutcome {
    /// Explorer (or another drop target) accepted the copy.
    Dropped,
    /// User pressed Escape, released over an incompatible target, or drag did not start.
    Cancelled,
}

/// Request handed from the SFTP sidebar to `TermcApp::update` to execute a
/// Windows OLE `DoDragDrop` outside `App::ui`.
pub(crate) struct OutboundSftpDrag {
    pub entry: SftpEntry,
    pub transfer: SftpTransferHandle,
    pub source_hwnd: usize,
    pub scale: f32,
}

/// Run a real Windows OLE drag-and-drop session for `request` on the UI STA thread.
///
/// If the user has already released the left mouse button before `App::update`
/// runs, returns [`OutboundDragOutcome::Cancelled`] immediately without entering
/// `DoDragDrop`.
pub(crate) fn start_outbound_drag(request: OutboundSftpDrag) -> OutboundDragOutcome {
    // SAFETY: queries live hardware/logical button state.
    if unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON)) } >= 0 {
        return OutboundDragOutcome::Cancelled;
    }
    if request.transfer.is_closed() {
        return OutboundDragOutcome::Cancelled;
    }
    if !ensure_ole_initialized() {
        log::warn!("OleInitialize failed; cannot start SFTP drag-out");
        return OutboundDragOutcome::Cancelled;
    }

    let label = request.entry.name.clone();
    let provider: Arc<dyn VirtualDragProvider> = Arc::new(SftpDragProvider {
        entry: request.entry,
        transfer: request.transfer,
    });

    let data_obj = VirtualFileDataObject::create_raw(provider);
    let drop_source = SftpDropSource::create_raw();

    // Attach a crisp themed drag preview chip via Windows `IDragSourceHelper`
    // (best-effort; the drag still works cleanly if Shell drag helper is unavailable).
    attach_drag_image(data_obj, &label, request.scale);

    let mut effect: u32 = DROPEFFECT_NONE;
    // SAFETY: `data_obj` and `drop_source` are valid COM pointers with refcount >= 1
    // created on this STA thread.
    let hr = unsafe { DoDragDrop(data_obj, drop_source, DROPEFFECT_COPY, &mut effect) };

    // Release our local references; if Explorer started an async operation via
    // `IDataObjectAsyncCapability::StartOperation`, Explorer holds its own COM
    // reference to `data_obj` until `EndOperation` completes.
    unsafe {
        com_release(drop_source);
        com_release(data_obj);
    }

    // `DoDragDrop` consumes the `WM_LBUTTONUP` inside its modal loop. If focus
    // remained on Termc (e.g. cancelled or dropped over Termc itself) and the
    // left button is now up, synthesize a `WM_LBUTTONUP` so `cpui`'s
    // `input.down` is never left stuck true.
    sync_mouse_release_if_still_focused(request.source_hwnd);

    if hr == DRAGDROP_S_DROP && (effect & DROPEFFECT_COPY) != 0 {
        OutboundDragOutcome::Dropped
    } else {
        OutboundDragOutcome::Cancelled
    }
}

struct OleThreadGuard(bool);

impl Drop for OleThreadGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the single `OleInitialize` performed on this thread.
            unsafe { OleUninitialize() };
        }
    }
}

fn ensure_ole_initialized() -> bool {
    thread_local! {
        static OLE_GUARD: OleThreadGuard = {
            // SAFETY: safe to call once per STA thread (`S_OK` or `S_FALSE` both succeed
            // and require one matching `OleUninitialize` on thread exit).
            let hr = unsafe { OleInitialize(std::ptr::null()) };
            OleThreadGuard(hr >= 0)
        };
    }
    OLE_GUARD.with(|guard| guard.0)
}

fn sync_mouse_release_if_still_focused(source_hwnd: usize) {
    if source_hwnd == 0 {
        return;
    }
    let hwnd = source_hwnd as HWND;
    // SAFETY: read-only window/key queries and harmless `PostMessageW` to our own HWND.
    unsafe {
        if GetForegroundWindow() == hwnd && GetAsyncKeyState(i32::from(VK_LBUTTON)) >= 0 {
            PostMessageW(hwnd, WM_LBUTTONUP, 0, 0);
        }
    }
}

// ---------------------------------------------------------------------------
// Provider abstraction (real SFTP backend + mockable for unit tests)
// ---------------------------------------------------------------------------

pub(crate) struct OpenedVirtualStream {
    pub chunk_rx: tokio_mpsc::Receiver<StreamChunk>,
    pub cancel: Arc<AtomicBool>,
    pub total_size: u64,
    pub display_name: String,
    pub mtime: Option<u64>,
}

pub(crate) trait VirtualDragProvider: Send + Sync {
    fn resolve_entries(&self) -> Vec<VirtualDragEntry>;
    fn open_stream(&self, entry: &VirtualDragEntry) -> Option<OpenedVirtualStream>;
}

struct SftpDragProvider {
    entry: SftpEntry,
    transfer: SftpTransferHandle,
}

impl VirtualDragProvider for SftpDragProvider {
    fn resolve_entries(&self) -> Vec<VirtualDragEntry> {
        match self.entry.kind {
            SftpEntryKind::Dir => match self.transfer.collect_tree_blocking(
                self.entry.full_path.clone(),
                self.entry.name.clone(),
                REMOTE_TREE_LIST_TIMEOUT,
            ) {
                Ok(tree) => build_virtual_drag_entries(&tree),
                Err(err) => {
                    log::warn!("Failed to list remote folder for drag-out: {err}");
                    Vec::new()
                }
            },
            SftpEntryKind::Symlink => {
                match self
                    .transfer
                    .stat_path_blocking(self.entry.full_path.clone(), REMOTE_SYMLINK_STAT_TIMEOUT)
                {
                    Ok(meta) if meta.is_dir => match self.transfer.collect_tree_blocking(
                        self.entry.full_path.clone(),
                        self.entry.name.clone(),
                        REMOTE_TREE_LIST_TIMEOUT,
                    ) {
                        Ok(tree) => build_virtual_drag_entries(&tree),
                        Err(err) => {
                            log::warn!(
                                "Failed to list symlinked remote folder for drag-out: {err}"
                            );
                            Vec::new()
                        }
                    },
                    Ok(meta) => {
                        let sanitized = sanitize_windows_filename(&self.entry.name);
                        vec![VirtualDragEntry {
                            windows_relative_path: sanitized.clone(),
                            remote_path: self.entry.full_path.clone(),
                            display_name: sanitized,
                            is_dir: false,
                            size: meta.size,
                            mtime: meta.mtime.or(self.entry.mtime),
                        }]
                    }
                    Err(err) => {
                        log::warn!("Failed to resolve remote symlink for drag-out: {err}");
                        Vec::new()
                    }
                }
            }
            _ => vec![single_file_virtual_entry(&self.entry)],
        }
    }

    fn open_stream(&self, entry: &VirtualDragEntry) -> Option<OpenedVirtualStream> {
        if entry.is_dir || self.transfer.is_closed() {
            return None;
        }
        let handle = self.transfer.start_stream_download(
            entry.remote_path.clone(),
            entry.display_name.clone(),
            Some(entry.size),
        );
        Some(OpenedVirtualStream {
            chunk_rx: handle.chunk_rx,
            cancel: handle.cancel,
            total_size: entry.size,
            display_name: entry.display_name.clone(),
            mtime: entry.mtime,
        })
    }
}
