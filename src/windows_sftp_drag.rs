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

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc as std_mpsc};
use std::time::Duration;

use tokio::sync::mpsc as tokio_mpsc;
use windows_sys::Win32::Foundation::{
    BOOL, DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS,
    DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED, E_ABORT, E_FAIL, E_INVALIDARG, E_NOINTERFACE,
    E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, FILETIME, GlobalFree, HGLOBAL, HWND, POINT,
    S_FALSE, S_OK, SIZE, STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION, TRUE,
};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HGDIOBJ,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::Com::Marshal::CoMarshalInterThreadInterfaceInStream;
use windows_sys::Win32::System::Com::StructuredStorage::CoGetInterfaceAndReleaseStream;
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemAlloc,
    CoUninitialize, DVASPECT_CONTENT, FORMATETC, STATFLAG_NONAME, STATSTG, STGMEDIUM, STGMEDIUM_0,
    STGTY_STREAM, STREAM_SEEK_CUR, STREAM_SEEK_SET, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{
    DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, OleInitialize, OleUninitialize, ReleaseStgMedium,
};
use windows_sys::Win32::System::SystemServices::MK_LBUTTON;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows_sys::Win32::UI::Shell::{
    CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, CFSTR_PREFERREDDROPEFFECT, CLSID_DragDropHelper,
    FD_ATTRIBUTES, FD_FILESIZE, FD_PROGRESSUI, FD_WRITESTIME, FILEDESCRIPTORW,
    FILEGROUPDESCRIPTORW, SHCreateStdEnumFmtEtc, SHDRAGIMAGE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, PostMessageW, WM_LBUTTONUP,
};
use windows_sys::core::GUID;

use crate::sftp::{
    SftpEntry, SftpEntryKind, SftpTransferHandle, StreamChunk, VirtualDragEntry,
    build_virtual_drag_entries, sanitize_windows_filename, single_file_virtual_entry,
    unix_secs_to_windows_filetime,
};

/// Timeout for recursively listing a dragged remote directory when Explorer
/// requests `CFSTR_FILEDESCRIPTORW`.
const REMOTE_TREE_LIST_TIMEOUT: Duration = Duration::from_secs(8);
/// Timeout for resolving a dragged symlink's target metadata via `stat`.
const REMOTE_SYMLINK_STAT_TIMEOUT: Duration = Duration::from_secs(3);

// ---------------------------------------------------------------------------
// Standard COM IIDs
// ---------------------------------------------------------------------------

const IID_IUNKNOWN: GUID = GUID::from_u128(0x0000_0000_0000_0000_c000_0000_0000_0046);
const IID_ISEQUENTIAL_STREAM: GUID = GUID::from_u128(0x0c73_3a30_2a1c_11ce_ade5_00aa_0044_773d);
const IID_ISTREAM: GUID = GUID::from_u128(0x0000_000c_0000_0000_c000_0000_0000_0046);
const IID_IDATA_OBJECT: GUID = GUID::from_u128(0x0000_010e_0000_0000_c000_0000_0000_0046);
const IID_IDROP_SOURCE: GUID = GUID::from_u128(0x0000_0121_0000_0000_c000_0000_0000_0046);
const IID_IDATA_OBJECT_ASYNC_CAPABILITY: GUID =
    GUID::from_u128(0x3d8b_0590_f691_11d2_8ea9_0060_97df_5bd4);
const IID_IDRAG_SOURCE_HELPER: GUID = GUID::from_u128(0xde5b_f786_477a_11d2_839d_00c0_4fd9_18d0);

fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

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
// Clipboard format IDs
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ClipboardFormats {
    file_descriptor_w: u16,
    file_contents: u16,
    preferred_drop_effect: u16,
}

fn clipboard_formats() -> ClipboardFormats {
    static FORMATS: OnceLock<ClipboardFormats> = OnceLock::new();
    *FORMATS.get_or_init(|| {
        // SAFETY: `CFSTR_*` constants are valid NUL-terminated UTF-16 literals.
        unsafe {
            ClipboardFormats {
                file_descriptor_w: RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW) as u16,
                file_contents: RegisterClipboardFormatW(CFSTR_FILECONTENTS) as u16,
                preferred_drop_effect: RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16,
            }
        }
    })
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

// ---------------------------------------------------------------------------
// Dedicated MTA factory thread so `IStream::Read` never blocks the STA UI thread
// ---------------------------------------------------------------------------

struct MtaCreateRequest {
    opened: OpenedVirtualStream,
    /// Returns a raw `IStream*` marshaling stream (from
    /// `CoMarshalInterThreadInterfaceInStream`) as `usize` across threads.
    reply: std_mpsc::Sender<Result<usize, i32>>,
}

fn mta_stream_factory() -> Result<&'static std_mpsc::Sender<MtaCreateRequest>, i32> {
    static FACTORY: OnceLock<Result<std_mpsc::Sender<MtaCreateRequest>, ()>> = OnceLock::new();
    FACTORY
        .get_or_init(|| {
            let (tx, rx) = std_mpsc::channel::<MtaCreateRequest>();
            std::thread::Builder::new()
                .name("termc-ole-mta".to_string())
                .spawn(move || {
                    // SAFETY: initialize this worker thread in the process MTA.
                    let init_hr =
                        unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
                    while let Ok(req) = rx.recv() {
                        if init_hr < 0 {
                            let _ = req.reply.send(Err(init_hr));
                            continue;
                        }
                        let raw_stream = VirtualFileStream::create_raw(req.opened);
                        let mut marshal_stm: *mut c_void = std::ptr::null_mut();
                        // SAFETY: `raw_stream` is a live `IStream` created in this MTA.
                        let hr = unsafe {
                            CoMarshalInterThreadInterfaceInStream(
                                &IID_ISTREAM,
                                raw_stream,
                                &mut marshal_stm,
                            )
                        };
                        // Release our local reference; the marshal stream now holds a ref.
                        unsafe { com_release(raw_stream) };
                        if hr >= 0 && !marshal_stm.is_null() {
                            let _ = req.reply.send(Ok(marshal_stm as usize));
                        } else {
                            let _ = req.reply.send(Err(if hr < 0 { hr } else { E_FAIL }));
                        }
                    }
                    if init_hr >= 0 {
                        // SAFETY: balances `CoInitializeEx` on this MTA thread.
                        unsafe { CoUninitialize() };
                    }
                })
                .map(|_| tx)
                .map_err(|err| {
                    log::warn!("Failed to spawn termc-ole-mta thread: {err}");
                })
        })
        .as_ref()
        .map_err(|()| E_OUTOFMEMORY)
}

/// Create a `VirtualFileStream` in the background MTA and unmarshal a proxy for
/// the calling STA thread so cross-process Explorer reads run directly in the MTA.
fn create_mta_marshaled_istream(opened: OpenedVirtualStream) -> Result<*mut c_void, i32> {
    let (reply_tx, reply_rx) = std_mpsc::channel();
    mta_stream_factory()?
        .send(MtaCreateRequest {
            opened,
            reply: reply_tx,
        })
        .map_err(|_| E_FAIL)?;
    let marshal_stm = reply_rx.recv().map_err(|_| E_FAIL)?? as *mut c_void;
    let mut proxy: *mut c_void = std::ptr::null_mut();
    // SAFETY: `marshal_stm` was returned by `CoMarshalInterThreadInterfaceInStream`
    // and is released by `CoGetInterfaceAndReleaseStream`.
    let hr = unsafe { CoGetInterfaceAndReleaseStream(marshal_stm, &IID_ISTREAM, &mut proxy) };
    if hr >= 0 && !proxy.is_null() {
        Ok(proxy)
    } else {
        Err(if hr < 0 { hr } else { E_FAIL })
    }
}

// ---------------------------------------------------------------------------
// Generic COM vtable helper
// ---------------------------------------------------------------------------

#[repr(C)]
struct IUnknownVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

unsafe fn com_release(ptr: *mut c_void) {
    if !ptr.is_null() {
        // SAFETY: every COM interface pointer starts with a pointer to its `IUnknownVtbl`.
        let vtbl = unsafe { *(ptr as *const *const IUnknownVtbl) };
        unsafe { ((*vtbl).release)(ptr) };
    }
}

unsafe fn com_add_ref(ptr: *mut c_void) {
    if !ptr.is_null() {
        // SAFETY: every COM interface pointer starts with a pointer to its `IUnknownVtbl`.
        let vtbl = unsafe { *(ptr as *const *const IUnknownVtbl) };
        unsafe { ((*vtbl).add_ref)(ptr) };
    }
}

// ---------------------------------------------------------------------------
// COM Object 1: VirtualFileStream (IStream / ISequentialStream / IUnknown)
// ---------------------------------------------------------------------------

#[repr(C)]
struct IStreamVtbl {
    base: IUnknownVtbl,
    read: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> i32,
    write: unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut u32) -> i32,
    seek: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> i32,
    set_size: unsafe extern "system" fn(*mut c_void, u64) -> i32,
    copy_to: unsafe extern "system" fn(*mut c_void, *mut c_void, u64, *mut u64, *mut u64) -> i32,
    commit: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    revert: unsafe extern "system" fn(*mut c_void) -> i32,
    lock_region: unsafe extern "system" fn(*mut c_void, u64, u64, u32) -> i32,
    unlock_region: unsafe extern "system" fn(*mut c_void, u64, u64, u32) -> i32,
    stat: unsafe extern "system" fn(*mut c_void, *mut STATSTG, u32) -> i32,
    clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

struct StreamInner {
    rx: tokio_mpsc::Receiver<StreamChunk>,
    buf: Vec<u8>,
    buf_pos: usize,
    bytes_read: u64,
    eof: bool,
    failed: bool,
}

#[repr(C)]
struct VirtualFileStream {
    vtbl: *const IStreamVtbl,
    ref_count: AtomicU32,
    total_size: u64,
    name_utf16: Vec<u16>,
    mtime: Option<u64>,
    cancel: Arc<AtomicBool>,
    inner: Mutex<StreamInner>,
}

static ISTREAM_VTBL: IStreamVtbl = IStreamVtbl {
    base: IUnknownVtbl {
        query_interface: stream_query_interface,
        add_ref: stream_add_ref,
        release: stream_release,
    },
    read: stream_read,
    write: stream_write,
    seek: stream_seek,
    set_size: stream_set_size,
    copy_to: stream_copy_to,
    commit: stream_commit,
    revert: stream_revert,
    lock_region: stream_lock_region,
    unlock_region: stream_unlock_region,
    stat: stream_stat,
    clone: stream_clone,
};

impl VirtualFileStream {
    fn create_raw(opened: OpenedVirtualStream) -> *mut c_void {
        let name_utf16: Vec<u16> = opened.display_name.encode_utf16().chain([0]).collect();
        let boxed = Box::new(Self {
            vtbl: &ISTREAM_VTBL,
            ref_count: AtomicU32::new(1),
            total_size: opened.total_size,
            name_utf16,
            mtime: opened.mtime,
            cancel: opened.cancel,
            inner: Mutex::new(StreamInner {
                rx: opened.chunk_rx,
                buf: Vec::new(),
                buf_pos: 0,
                bytes_read: 0,
                eof: false,
                failed: false,
            }),
        });
        Box::into_raw(boxed).cast()
    }
}

impl Drop for VirtualFileStream {
    fn drop(&mut self) {
        // Explorer frequently reads exact `total_size` bytes (or skips `Read`
        // entirely for 0-byte files) and releases the `IStream` without calling
        // `Read` one extra time to observe `StreamChunk::Eof`. Only mark the
        // transfer cancelled when the consumer actually stopped short of
        // `total_size` without seeing EOF.
        let completed = self
            .inner
            .lock()
            .map(|g| g.eof || (!g.failed && g.bytes_read >= self.total_size))
            .unwrap_or(false);
        if !completed {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }
}

unsafe extern "system" fn stream_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() {
        return E_POINTER;
    }
    unsafe { *ppv = std::ptr::null_mut() };
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = unsafe { &*riid };
    if guid_eq(iid, &IID_IUNKNOWN)
        || guid_eq(iid, &IID_ISEQUENTIAL_STREAM)
        || guid_eq(iid, &IID_ISTREAM)
    {
        unsafe {
            *ppv = this;
            stream_add_ref(this);
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn stream_add_ref(this: *mut c_void) -> u32 {
    let obj = unsafe { &*(this as *const VirtualFileStream) };
    obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn stream_release(this: *mut c_void) -> u32 {
    let obj = unsafe { &*(this as *const VirtualFileStream) };
    let prev = obj.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut VirtualFileStream)) };
    }
    prev - 1
}

unsafe extern "system" fn stream_read(
    this: *mut c_void,
    pv: *mut c_void,
    cb: u32,
    pcb_read: *mut u32,
) -> i32 {
    if !pcb_read.is_null() {
        unsafe { *pcb_read = 0 };
    }
    if cb == 0 {
        return S_OK;
    }
    if pv.is_null() {
        return E_POINTER;
    }

    let obj = unsafe { &*(this as *const VirtualFileStream) };
    let Ok(mut inner) = obj.inner.lock() else {
        return E_FAIL;
    };

    let dst = unsafe { std::slice::from_raw_parts_mut(pv as *mut u8, cb as usize) };
    let mut written = 0usize;

    while written < dst.len() {
        if obj.cancel.load(Ordering::Relaxed) {
            inner.failed = true;
            if !pcb_read.is_null() {
                unsafe { *pcb_read = written as u32 };
            }
            return E_ABORT;
        }

        if inner.buf_pos < inner.buf.len() {
            let avail = inner.buf.len() - inner.buf_pos;
            let take = avail.min(dst.len() - written);
            dst[written..written + take]
                .copy_from_slice(&inner.buf[inner.buf_pos..inner.buf_pos + take]);
            inner.buf_pos += take;
            written += take;
            inner.bytes_read += take as u64;
            continue;
        }

        if inner.eof {
            break;
        }
        if inner.failed {
            if !pcb_read.is_null() {
                unsafe { *pcb_read = written as u32 };
            }
            return E_FAIL;
        }

        match inner.rx.blocking_recv() {
            Some(StreamChunk::Data(chunk)) => {
                if chunk.is_empty() {
                    continue;
                }
                inner.buf = chunk;
                inner.buf_pos = 0;
            }
            Some(StreamChunk::Eof) => {
                inner.eof = true;
                break;
            }
            Some(StreamChunk::Error(_)) => {
                inner.failed = true;
                if !pcb_read.is_null() {
                    unsafe { *pcb_read = written as u32 };
                }
                return E_FAIL;
            }
            None => {
                // Channel closed WITHOUT an explicit `StreamChunk::Eof`: never
                // return `S_FALSE` (which would silently write a 0-byte or
                // truncated file in Explorer).
                inner.failed = true;
                if !pcb_read.is_null() {
                    unsafe { *pcb_read = written as u32 };
                }
                return if obj.cancel.load(Ordering::Relaxed) {
                    E_ABORT
                } else {
                    E_FAIL
                };
            }
        }
    }

    if !pcb_read.is_null() {
        unsafe { *pcb_read = written as u32 };
    }
    if written == dst.len() { S_OK } else { S_FALSE }
}

unsafe extern "system" fn stream_write(
    _: *mut c_void,
    _: *const c_void,
    _: u32,
    _: *mut u32,
) -> i32 {
    STG_E_ACCESSDENIED
}

unsafe extern "system" fn stream_seek(
    this: *mut c_void,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_position: *mut u64,
) -> i32 {
    let obj = unsafe { &*(this as *const VirtualFileStream) };
    let Ok(inner) = obj.inner.lock() else {
        return E_FAIL;
    };
    let pos = match (dw_origin, dlib_move) {
        (STREAM_SEEK_CUR, 0) => inner.bytes_read,
        (STREAM_SEEK_SET, 0) if inner.bytes_read == 0 => 0,
        _ => return STG_E_INVALIDFUNCTION,
    };
    if !plib_new_position.is_null() {
        unsafe { *plib_new_position = pos };
    }
    S_OK
}

unsafe extern "system" fn stream_set_size(_: *mut c_void, _: u64) -> i32 {
    STG_E_ACCESSDENIED
}

unsafe extern "system" fn stream_copy_to(
    this: *mut c_void,
    pstm: *mut c_void,
    cb: u64,
    pcb_read: *mut u64,
    pcb_written: *mut u64,
) -> i32 {
    if pstm.is_null() {
        return E_POINTER;
    }
    let mut total_read = 0u64;
    let mut total_written = 0u64;
    let mut buf = [0u8; 64 * 1024];

    // SAFETY: `pstm` is a valid `IStream*` whose vtable starts with `IStreamVtbl`.
    let dst_vtbl = unsafe { *(pstm as *const *const IStreamVtbl) };

    let mut remaining = cb;
    let mut final_hr = S_OK;
    while remaining > 0 {
        let to_read = remaining.min(buf.len() as u64) as u32;
        let mut n_read = 0u32;
        let hr = unsafe { stream_read(this, buf.as_mut_ptr().cast(), to_read, &mut n_read) };
        total_read += u64::from(n_read);
        if n_read > 0 {
            let mut n_written = 0u32;
            let whr =
                unsafe { ((*dst_vtbl).write)(pstm, buf.as_ptr().cast(), n_read, &mut n_written) };
            total_written += u64::from(n_written);
            if whr < 0 {
                final_hr = whr;
                break;
            }
        }
        if hr < 0 {
            final_hr = hr;
            break;
        }
        if n_read == 0 || hr == S_FALSE {
            break;
        }
        remaining -= u64::from(n_read);
    }

    if !pcb_read.is_null() {
        unsafe { *pcb_read = total_read };
    }
    if !pcb_written.is_null() {
        unsafe { *pcb_written = total_written };
    }
    final_hr
}

unsafe extern "system" fn stream_commit(_: *mut c_void, _: u32) -> i32 {
    S_OK
}

unsafe extern "system" fn stream_revert(_: *mut c_void) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn stream_lock_region(_: *mut c_void, _: u64, _: u64, _: u32) -> i32 {
    STG_E_INVALIDFUNCTION
}

unsafe extern "system" fn stream_unlock_region(_: *mut c_void, _: u64, _: u64, _: u32) -> i32 {
    STG_E_INVALIDFUNCTION
}

unsafe extern "system" fn stream_stat(
    this: *mut c_void,
    pstatstg: *mut STATSTG,
    grf_stat_flag: u32,
) -> i32 {
    if pstatstg.is_null() {
        return E_POINTER;
    }
    let obj = unsafe { &*(this as *const VirtualFileStream) };
    // SAFETY: `STATSTG` is plain integers/pointers; zero-initializing is valid.
    let mut stg: STATSTG = unsafe { std::mem::zeroed() };
    stg.r#type = STGTY_STREAM as u32;
    stg.cbSize = obj.total_size;
    if let Some(secs) = obj.mtime {
        let (lo, hi) = unix_secs_to_windows_filetime(secs);
        stg.mtime = FILETIME {
            dwLowDateTime: lo,
            dwHighDateTime: hi,
        };
    }
    if (grf_stat_flag & STATFLAG_NONAME as u32) == 0 {
        let byte_len = obj.name_utf16.len() * size_of::<u16>();
        // SAFETY: caller frees `pwcsName` via `CoTaskMemFree` per `IStream::Stat` contract.
        let mem = unsafe { CoTaskMemAlloc(byte_len) } as *mut u16;
        if mem.is_null() {
            return E_OUTOFMEMORY;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(obj.name_utf16.as_ptr(), mem, obj.name_utf16.len());
        }
        stg.pwcsName = mem;
    }
    unsafe { *pstatstg = stg };
    S_OK
}

unsafe extern "system" fn stream_clone(_: *mut c_void, ppstm: *mut *mut c_void) -> i32 {
    if !ppstm.is_null() {
        unsafe { *ppstm = std::ptr::null_mut() };
    }
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// COM Object 2: VirtualFileDataObject (IDataObject + IDataObjectAsyncCapability)
// ---------------------------------------------------------------------------

#[repr(C)]
struct IDataObjectVtbl {
    base: IUnknownVtbl,
    get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> i32,
    get_data_here: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> i32,
    query_get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC) -> i32,
    get_canonical_format_etc:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut FORMATETC) -> i32,
    set_data:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *const STGMEDIUM, BOOL) -> i32,
    enum_format_etc: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
    d_advise:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, u32, *mut c_void, *mut u32) -> i32,
    d_unadvise: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    enum_d_advise: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct IDataObjectAsyncCapabilityVtbl {
    base: IUnknownVtbl,
    set_async_mode: unsafe extern "system" fn(*mut c_void, BOOL) -> i32,
    get_async_mode: unsafe extern "system" fn(*mut c_void, *mut BOOL) -> i32,
    start_operation: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    in_operation: unsafe extern "system" fn(*mut c_void, *mut BOOL) -> i32,
    end_operation: unsafe extern "system" fn(*mut c_void, i32, *mut c_void, u32) -> i32,
}

/// Extra clipboard format stored via `IDataObject::SetData` (used by Windows
/// `IDragSourceHelper` and `IDropTargetHelper` for drag images and tooltips).
struct StoredFormat {
    format: FORMATETC,
    medium: STGMEDIUM,
}

// SAFETY: `StoredFormat` is only mutated/dropped while guarded by `Mutex` and
// holds Win32 `HGLOBAL` handles valid process-wide.
unsafe impl Send for StoredFormat {}

impl Drop for StoredFormat {
    fn drop(&mut self) {
        // SAFETY: we own `self.medium` (either via `fRelease != 0` or cloned HGLOBAL).
        unsafe { ReleaseStgMedium(&mut self.medium) };
    }
}

#[repr(C)]
struct VirtualFileDataObject {
    data_vtbl: *const IDataObjectVtbl,
    async_vtbl: *const IDataObjectAsyncCapabilityVtbl,
    ref_count: AtomicU32,
    formats: ClipboardFormats,
    provider: Arc<dyn VirtualDragProvider>,
    entries: OnceLock<Vec<VirtualDragEntry>>,
    async_mode: AtomicBool,
    in_operation: AtomicBool,
    extra_formats: Mutex<Vec<StoredFormat>>,
}

static IDATA_OBJECT_VTBL: IDataObjectVtbl = IDataObjectVtbl {
    base: IUnknownVtbl {
        query_interface: data_query_interface,
        add_ref: data_add_ref,
        release: data_release,
    },
    get_data: data_get_data,
    get_data_here: data_get_data_here,
    query_get_data: data_query_get_data,
    get_canonical_format_etc: data_get_canonical_format_etc,
    set_data: data_set_data,
    enum_format_etc: data_enum_format_etc,
    d_advise: data_d_advise,
    d_unadvise: data_d_unadvise,
    enum_d_advise: data_enum_d_advise,
};

static ASYNC_CAP_VTBL: IDataObjectAsyncCapabilityVtbl = IDataObjectAsyncCapabilityVtbl {
    base: IUnknownVtbl {
        query_interface: async_query_interface,
        add_ref: async_add_ref,
        release: async_release,
    },
    set_async_mode: async_set_async_mode,
    get_async_mode: async_get_async_mode,
    start_operation: async_start_operation,
    in_operation: async_in_operation,
    end_operation: async_end_operation,
};

impl VirtualFileDataObject {
    fn create_raw(provider: Arc<dyn VirtualDragProvider>) -> *mut c_void {
        let boxed = Box::new(Self {
            data_vtbl: &IDATA_OBJECT_VTBL,
            async_vtbl: &ASYNC_CAP_VTBL,
            ref_count: AtomicU32::new(1),
            formats: clipboard_formats(),
            provider,
            entries: OnceLock::new(),
            async_mode: AtomicBool::new(true),
            in_operation: AtomicBool::new(false),
            extra_formats: Mutex::new(Vec::new()),
        });
        Box::into_raw(boxed).cast()
    }

    fn entries(&self) -> &[VirtualDragEntry] {
        self.entries
            .get_or_init(|| self.provider.resolve_entries())
            .as_slice()
    }
}

unsafe fn data_obj_from_async_ptr(this: *mut c_void) -> *mut VirtualFileDataObject {
    let base = (this as *mut u8).wrapping_sub(offset_of!(VirtualFileDataObject, async_vtbl));
    base as *mut VirtualFileDataObject
}

unsafe extern "system" fn data_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() {
        return E_POINTER;
    }
    unsafe { *ppv = std::ptr::null_mut() };
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = unsafe { &*riid };
    let obj = this as *mut VirtualFileDataObject;
    if guid_eq(iid, &IID_IUNKNOWN) || guid_eq(iid, &IID_IDATA_OBJECT) {
        unsafe {
            *ppv = obj.cast();
            data_add_ref(obj.cast());
        }
        S_OK
    } else if guid_eq(iid, &IID_IDATA_OBJECT_ASYNC_CAPABILITY) {
        let async_ptr = unsafe { &raw mut (*obj).async_vtbl }.cast::<c_void>();
        unsafe {
            *ppv = async_ptr;
            data_add_ref(obj.cast());
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn data_add_ref(this: *mut c_void) -> u32 {
    let obj = unsafe { &*(this as *const VirtualFileDataObject) };
    obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn data_release(this: *mut c_void) -> u32 {
    let obj = unsafe { &*(this as *const VirtualFileDataObject) };
    let prev = obj.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut VirtualFileDataObject)) };
    }
    prev - 1
}

unsafe extern "system" fn async_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> i32 {
    let obj = unsafe { data_obj_from_async_ptr(this) };
    unsafe { data_query_interface(obj.cast(), riid, ppv) }
}

unsafe extern "system" fn async_add_ref(this: *mut c_void) -> u32 {
    let obj = unsafe { data_obj_from_async_ptr(this) };
    unsafe { data_add_ref(obj.cast()) }
}

unsafe extern "system" fn async_release(this: *mut c_void) -> u32 {
    let obj = unsafe { data_obj_from_async_ptr(this) };
    unsafe { data_release(obj.cast()) }
}

unsafe extern "system" fn async_set_async_mode(this: *mut c_void, f_do_op_async: BOOL) -> i32 {
    let obj = unsafe { &*data_obj_from_async_ptr(this) };
    obj.async_mode.store(f_do_op_async != 0, Ordering::Relaxed);
    S_OK
}

unsafe extern "system" fn async_get_async_mode(
    this: *mut c_void,
    pf_is_op_async: *mut BOOL,
) -> i32 {
    if pf_is_op_async.is_null() {
        return E_POINTER;
    }
    let obj = unsafe { &*data_obj_from_async_ptr(this) };
    let enabled = obj.async_mode.load(Ordering::Relaxed);
    unsafe { *pf_is_op_async = if enabled { TRUE } else { FALSE } };
    S_OK
}

unsafe extern "system" fn async_start_operation(this: *mut c_void, _pbc: *mut c_void) -> i32 {
    let obj = unsafe { &*data_obj_from_async_ptr(this) };
    obj.in_operation.store(true, Ordering::Release);
    S_OK
}

unsafe extern "system" fn async_in_operation(this: *mut c_void, pf_in_async_op: *mut BOOL) -> i32 {
    if pf_in_async_op.is_null() {
        return E_POINTER;
    }
    let obj = unsafe { &*data_obj_from_async_ptr(this) };
    let active = obj.in_operation.load(Ordering::Acquire);
    unsafe { *pf_in_async_op = if active { TRUE } else { FALSE } };
    S_OK
}

unsafe extern "system" fn async_end_operation(
    this: *mut c_void,
    _hresult: i32,
    _pbc: *mut c_void,
    _dw_effects: u32,
) -> i32 {
    let obj = unsafe { &*data_obj_from_async_ptr(this) };
    obj.in_operation.store(false, Ordering::Release);
    S_OK
}

fn make_formatetc(cf: u16, lindex: i32, tymed: i32) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT,
        lindex,
        tymed: tymed as u32,
    }
}

fn alloc_hglobal_bytes(bytes: &[u8]) -> Result<HGLOBAL, i32> {
    // SAFETY: allocates `bytes.len()` moveable bytes and copies `bytes` while locked.
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len().max(1));
        if hmem.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            GlobalFree(hmem);
            return Err(E_OUTOFMEMORY);
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        }
        GlobalUnlock(hmem);
        Ok(hmem)
    }
}

fn clone_hglobal(src: HGLOBAL) -> Result<HGLOBAL, i32> {
    if src.is_null() {
        return Err(E_INVALIDARG);
    }
    // SAFETY: locks `src`, copies its full `GlobalSize` into a fresh `HGLOBAL`, and unlocks.
    unsafe {
        let size = GlobalSize(src);
        let src_ptr = GlobalLock(src);
        if src_ptr.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let slice = std::slice::from_raw_parts(src_ptr.cast::<u8>(), size);
        let result = alloc_hglobal_bytes(slice);
        GlobalUnlock(src);
        result
    }
}

fn build_file_group_descriptor_w(entries: &[VirtualDragEntry]) -> Result<HGLOBAL, i32> {
    let header_bytes = size_of::<u32>();
    let item_bytes = size_of::<FILEDESCRIPTORW>();
    // `FILEGROUPDESCRIPTORW` is `#[repr(C, packed(1))]`: 4-byte `cItems` + `n` packed descriptors.
    let total_bytes = header_bytes + entries.len() * item_bytes;
    debug_assert_eq!(size_of::<FILEGROUPDESCRIPTORW>(), header_bytes + item_bytes);

    // SAFETY: allocates zeroed global memory sized for `cItems` + `entries.len()` descriptors.
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes);
        if hmem.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let base = GlobalLock(hmem) as *mut u8;
        if base.is_null() {
            GlobalFree(hmem);
            return Err(E_OUTOFMEMORY);
        }
        (base as *mut u32).write_unaligned(entries.len() as u32);

        for (idx, entry) in entries.iter().enumerate() {
            let mut desc: FILEDESCRIPTORW = std::mem::zeroed();
            let mut flags = (FD_ATTRIBUTES | FD_PROGRESSUI) as u32;
            if entry.is_dir {
                desc.dwFileAttributes = FILE_ATTRIBUTE_DIRECTORY;
            } else {
                flags |= FD_FILESIZE as u32;
                desc.dwFileAttributes = FILE_ATTRIBUTE_NORMAL;
                desc.nFileSizeHigh = (entry.size >> 32) as u32;
                desc.nFileSizeLow = entry.size as u32;
            }
            if let Some(secs) = entry.mtime {
                flags |= FD_WRITESTIME as u32;
                let (lo, hi) = unix_secs_to_windows_filetime(secs);
                desc.ftLastWriteTime = FILETIME {
                    dwLowDateTime: lo,
                    dwHighDateTime: hi,
                };
            }
            desc.dwFlags = flags;

            let mut name_buf = [0u16; 260];
            for (slot, unit) in name_buf
                .iter_mut()
                .take(259)
                .zip(entry.windows_relative_path.encode_utf16())
            {
                *slot = unit;
            }
            desc.cFileName = name_buf;

            let dst = base.add(header_bytes + idx * item_bytes) as *mut FILEDESCRIPTORW;
            dst.write_unaligned(desc);
        }

        GlobalUnlock(hmem);
        Ok(hmem)
    }
}

fn clone_stored_medium(stored: &STGMEDIUM, requested_tymed: u32) -> Result<STGMEDIUM, i32> {
    if (stored.tymed & requested_tymed) == 0 {
        return Err(DV_E_TYMED);
    }
    if stored.tymed == TYMED_HGLOBAL as u32 {
        let hglobal = unsafe { stored.u.hGlobal };
        let cloned = clone_hglobal(hglobal)?;
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL as u32,
            u: STGMEDIUM_0 { hGlobal: cloned },
            pUnkForRelease: std::ptr::null_mut(),
        })
    } else if stored.tymed == TYMED_ISTREAM as u32 {
        let stm = unsafe { stored.u.pstm };
        if stm.is_null() {
            return Err(DV_E_FORMATETC);
        }
        unsafe { com_add_ref(stm) };
        Ok(STGMEDIUM {
            tymed: TYMED_ISTREAM as u32,
            u: STGMEDIUM_0 { pstm: stm },
            pUnkForRelease: std::ptr::null_mut(),
        })
    } else {
        Err(DV_E_TYMED)
    }
}

unsafe extern "system" fn data_get_data(
    this: *mut c_void,
    pformatetc_in: *const FORMATETC,
    pmedium: *mut STGMEDIUM,
) -> i32 {
    if pformatetc_in.is_null() || pmedium.is_null() {
        return E_POINTER;
    }
    let fmt = unsafe { &*pformatetc_in };
    let obj = unsafe { &*(this as *const VirtualFileDataObject) };

    if fmt.dwAspect != DVASPECT_CONTENT {
        return DV_E_FORMATETC;
    }

    if fmt.cfFormat == obj.formats.file_descriptor_w {
        if (fmt.tymed & TYMED_HGLOBAL as u32) == 0 {
            return DV_E_TYMED;
        }
        let entries = obj.entries();
        if entries.is_empty() {
            return DV_E_FORMATETC;
        }
        match build_file_group_descriptor_w(entries) {
            Ok(hglobal) => {
                unsafe {
                    *pmedium = STGMEDIUM {
                        tymed: TYMED_HGLOBAL as u32,
                        u: STGMEDIUM_0 { hGlobal: hglobal },
                        pUnkForRelease: std::ptr::null_mut(),
                    };
                }
                return S_OK;
            }
            Err(hr) => return hr,
        }
    }

    if fmt.cfFormat == obj.formats.file_contents {
        if (fmt.tymed & TYMED_ISTREAM as u32) == 0 {
            return DV_E_TYMED;
        }
        let entries = obj.entries();
        let idx = if fmt.lindex < 0 {
            0
        } else {
            fmt.lindex as usize
        };
        let Some(entry) = entries.get(idx) else {
            return DV_E_LINDEX;
        };
        if entry.is_dir {
            return DV_E_LINDEX;
        }
        let Some(opened) = obj.provider.open_stream(entry) else {
            return E_FAIL;
        };
        match create_mta_marshaled_istream(opened) {
            Ok(pstm) => {
                unsafe {
                    *pmedium = STGMEDIUM {
                        tymed: TYMED_ISTREAM as u32,
                        u: STGMEDIUM_0 { pstm },
                        pUnkForRelease: std::ptr::null_mut(),
                    };
                }
                return S_OK;
            }
            Err(hr) => return hr,
        }
    }

    if fmt.cfFormat == obj.formats.preferred_drop_effect {
        if (fmt.tymed & TYMED_HGLOBAL as u32) == 0 {
            return DV_E_TYMED;
        }
        match alloc_hglobal_bytes(&DROPEFFECT_COPY.to_le_bytes()) {
            Ok(hglobal) => {
                unsafe {
                    *pmedium = STGMEDIUM {
                        tymed: TYMED_HGLOBAL as u32,
                        u: STGMEDIUM_0 { hGlobal: hglobal },
                        pUnkForRelease: std::ptr::null_mut(),
                    };
                }
                return S_OK;
            }
            Err(hr) => return hr,
        }
    }

    // Check dynamic formats attached via `SetData` (e.g. `IDragSourceHelper`).
    if let Ok(extras) = obj.extra_formats.lock()
        && let Some(item) = extras
            .iter()
            .find(|s| s.format.cfFormat == fmt.cfFormat && s.format.lindex == fmt.lindex)
            .or_else(|| {
                extras
                    .iter()
                    .find(|s| s.format.cfFormat == fmt.cfFormat && s.format.lindex == -1)
            })
    {
        return match clone_stored_medium(&item.medium, fmt.tymed) {
            Ok(med) => {
                unsafe { *pmedium = med };
                S_OK
            }
            Err(hr) => hr,
        };
    }

    DV_E_FORMATETC
}

unsafe extern "system" fn data_get_data_here(
    _: *mut c_void,
    _: *const FORMATETC,
    _: *mut STGMEDIUM,
) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn data_query_get_data(
    this: *mut c_void,
    pformatetc: *const FORMATETC,
) -> i32 {
    if pformatetc.is_null() {
        return E_POINTER;
    }
    let fmt = unsafe { &*pformatetc };
    let obj = unsafe { &*(this as *const VirtualFileDataObject) };

    if fmt.dwAspect != DVASPECT_CONTENT {
        return DV_E_FORMATETC;
    }
    if fmt.cfFormat == obj.formats.file_descriptor_w
        || fmt.cfFormat == obj.formats.preferred_drop_effect
    {
        return if (fmt.tymed & TYMED_HGLOBAL as u32) != 0 {
            S_OK
        } else {
            DV_E_TYMED
        };
    }
    if fmt.cfFormat == obj.formats.file_contents {
        return if (fmt.tymed & TYMED_ISTREAM as u32) != 0 {
            S_OK
        } else {
            DV_E_TYMED
        };
    }

    if let Ok(extras) = obj.extra_formats.lock()
        && let Some(item) = extras
            .iter()
            .find(|s| s.format.cfFormat == fmt.cfFormat && s.format.lindex == fmt.lindex)
            .or_else(|| {
                extras
                    .iter()
                    .find(|s| s.format.cfFormat == fmt.cfFormat && s.format.lindex == -1)
            })
    {
        return if (item.medium.tymed & fmt.tymed) != 0 {
            S_OK
        } else {
            DV_E_TYMED
        };
    }

    DV_E_FORMATETC
}

unsafe extern "system" fn data_get_canonical_format_etc(
    _: *mut c_void,
    _: *const FORMATETC,
    pformatetc_out: *mut FORMATETC,
) -> i32 {
    if !pformatetc_out.is_null() {
        unsafe { (*pformatetc_out).ptd = std::ptr::null_mut() };
    }
    DATA_S_SAMEFORMATETC
}

unsafe extern "system" fn data_set_data(
    this: *mut c_void,
    pformatetc: *const FORMATETC,
    pmedium: *const STGMEDIUM,
    f_release: BOOL,
) -> i32 {
    if pformatetc.is_null() || pmedium.is_null() {
        return E_POINTER;
    }
    let fmt = unsafe { *pformatetc };
    let med = unsafe { *pmedium };
    let obj = unsafe { &*(this as *const VirtualFileDataObject) };

    if med.tymed != TYMED_HGLOBAL as u32 && med.tymed != TYMED_ISTREAM as u32 {
        return DV_E_TYMED;
    }

    let owned_medium = if f_release != 0 {
        med
    } else if med.tymed == TYMED_HGLOBAL as u32 {
        match clone_hglobal(unsafe { med.u.hGlobal }) {
            Ok(cloned) => STGMEDIUM {
                tymed: TYMED_HGLOBAL as u32,
                u: STGMEDIUM_0 { hGlobal: cloned },
                pUnkForRelease: std::ptr::null_mut(),
            },
            Err(hr) => return hr,
        }
    } else {
        let stm = unsafe { med.u.pstm };
        if stm.is_null() {
            return E_INVALIDARG;
        }
        unsafe { com_add_ref(stm) };
        STGMEDIUM {
            tymed: TYMED_ISTREAM as u32,
            u: STGMEDIUM_0 { pstm: stm },
            pUnkForRelease: std::ptr::null_mut(),
        }
    };

    let replaced = {
        let Ok(mut extras) = obj.extra_formats.lock() else {
            // Per COM `IDataObject::SetData`, on failure HRESULT the caller
            // retains ownership of `pmedium` even when `fRelease != 0`. Only
            // release our own clone created when `fRelease == 0`.
            if f_release == 0 {
                let mut drop_med = owned_medium;
                unsafe { ReleaseStgMedium(&mut drop_med) };
            }
            return E_FAIL;
        };

        let mut clean_fmt = fmt;
        clean_fmt.ptd = std::ptr::null_mut();

        let new_item = StoredFormat {
            format: clean_fmt,
            medium: owned_medium,
        };
        if let Some(existing) = extras.iter_mut().find(|s| {
            s.format.cfFormat == clean_fmt.cfFormat && s.format.lindex == clean_fmt.lindex
        }) {
            Some(std::mem::replace(existing, new_item))
        } else {
            extras.push(new_item);
            None
        }
    };
    // Release any replaced `STGMEDIUM` outside the `extra_formats` lock so COM
    // re-entrancy during `ReleaseStgMedium` can never deadlock.
    drop(replaced);
    S_OK
}

unsafe extern "system" fn data_enum_format_etc(
    this: *mut c_void,
    dw_direction: u32,
    ppenum: *mut *mut c_void,
) -> i32 {
    if ppenum.is_null() {
        return E_POINTER;
    }
    unsafe { *ppenum = std::ptr::null_mut() };
    // DATADIR_GET = 1
    if dw_direction != 1 {
        return E_NOTIMPL;
    }
    let obj = unsafe { &*(this as *const VirtualFileDataObject) };
    let mut fmts = vec![
        make_formatetc(obj.formats.file_descriptor_w, -1, TYMED_HGLOBAL),
        make_formatetc(obj.formats.file_contents, -1, TYMED_ISTREAM),
        make_formatetc(obj.formats.preferred_drop_effect, -1, TYMED_HGLOBAL),
    ];
    if let Ok(extras) = obj.extra_formats.lock() {
        for extra in extras.iter() {
            if !fmts.iter().any(|f| f.cfFormat == extra.format.cfFormat) {
                fmts.push(extra.format);
            }
        }
    }
    // SAFETY: `fmts` is a valid contiguous slice of `FORMATETC` copied by `SHCreateStdEnumFmtEtc`.
    unsafe { SHCreateStdEnumFmtEtc(fmts.len() as u32, fmts.as_ptr(), ppenum) }
}

unsafe extern "system" fn data_d_advise(
    _: *mut c_void,
    _: *const FORMATETC,
    _: u32,
    _: *mut c_void,
    _: *mut u32,
) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn data_d_unadvise(_: *mut c_void, _: u32) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn data_enum_d_advise(_: *mut c_void, ppenum: *mut *mut c_void) -> i32 {
    if !ppenum.is_null() {
        unsafe { *ppenum = std::ptr::null_mut() };
    }
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// COM Object 3: SftpDropSource (IDropSource / IUnknown)
// ---------------------------------------------------------------------------

#[repr(C)]
struct IDropSourceVtbl {
    base: IUnknownVtbl,
    query_continue_drag: unsafe extern "system" fn(*mut c_void, BOOL, u32) -> i32,
    give_feedback: unsafe extern "system" fn(*mut c_void, u32) -> i32,
}

#[repr(C)]
struct SftpDropSource {
    vtbl: *const IDropSourceVtbl,
    ref_count: AtomicU32,
}

static IDROP_SOURCE_VTBL: IDropSourceVtbl = IDropSourceVtbl {
    base: IUnknownVtbl {
        query_interface: source_query_interface,
        add_ref: source_add_ref,
        release: source_release,
    },
    query_continue_drag: source_query_continue_drag,
    give_feedback: source_give_feedback,
};

impl SftpDropSource {
    fn create_raw() -> *mut c_void {
        let boxed = Box::new(Self {
            vtbl: &IDROP_SOURCE_VTBL,
            ref_count: AtomicU32::new(1),
        });
        Box::into_raw(boxed).cast()
    }
}

unsafe extern "system" fn source_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() {
        return E_POINTER;
    }
    unsafe { *ppv = std::ptr::null_mut() };
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = unsafe { &*riid };
    if guid_eq(iid, &IID_IUNKNOWN) || guid_eq(iid, &IID_IDROP_SOURCE) {
        unsafe {
            *ppv = this;
            source_add_ref(this);
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn source_add_ref(this: *mut c_void) -> u32 {
    let obj = unsafe { &*(this as *const SftpDropSource) };
    obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn source_release(this: *mut c_void) -> u32 {
    let obj = unsafe { &*(this as *const SftpDropSource) };
    let prev = obj.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut SftpDropSource)) };
    }
    prev - 1
}

unsafe extern "system" fn source_query_continue_drag(
    _: *mut c_void,
    f_escape_pressed: BOOL,
    grf_key_state: u32,
) -> i32 {
    if f_escape_pressed != 0 {
        DRAGDROP_S_CANCEL
    } else if (grf_key_state & MK_LBUTTON) == 0 {
        DRAGDROP_S_DROP
    } else {
        S_OK
    }
}

unsafe extern "system" fn source_give_feedback(_: *mut c_void, _: u32) -> i32 {
    DRAGDROP_S_USEDEFAULTCURSORS
}

// ---------------------------------------------------------------------------
// Shell drag preview image (IDragSourceHelper::InitializeFromBitmap)
// ---------------------------------------------------------------------------

#[repr(C)]
struct IDragSourceHelperVtbl {
    base: IUnknownVtbl,
    initialize_from_bitmap:
        unsafe extern "system" fn(*mut c_void, *const SHDRAGIMAGE, *mut c_void) -> i32,
    initialize_from_window:
        unsafe extern "system" fn(*mut c_void, HWND, *const POINT, *mut c_void) -> i32,
}

fn render_drag_chip_pixels(label: &str, scale: f32) -> Option<(u32, u32, Vec<u32>)> {
    struct DragChipApp {
        label: String,
        rect: cpui::Rect,
    }
    impl cpui::App for DragChipApp {
        fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
            let style = cpui::Style::row()
                .px(10.0)
                .py(6.0)
                .max_w(240.0)
                .bg(crate::ui::ChromeColors::TAB_ACTIVE_BG)
                .border(1.0, crate::ui::ChromeColors::TAB_ACCENT)
                .rounded(6.0);
            let ((), resp) = ui.container(style).children_with_response(|ui| {
                ui.text(&self.label)
                    .text_size(12)
                    .text_color(crate::ui::ChromeColors::TEXT_PRIMARY)
                    .truncate();
            });
            self.rect = resp.rect();
        }
    }

    let scale = scale.clamp(1.0, 4.0);
    let mut target = cpui::Offscreen::new(248.0, 48.0, scale)
        .ok()?
        .transparent(true);
    let mut ctx = cpui::Context::new(cpui::Theme::dark());
    let mut chip = DragChipApp {
        label: label.to_owned(),
        rect: cpui::Rect::default(),
    };
    ctx.frame(&mut target, &mut chip);
    ctx.frame(&mut target, &mut chip);
    let snap = target.snapshot();
    let w = ((chip.rect.right() * scale).ceil() as u32).min(snap.width);
    let h = ((chip.rect.bottom() * scale).ceil() as u32).min(snap.height);
    if w == 0 || h == 0 {
        return None;
    }
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let row = (y * snap.width) as usize;
        pixels.extend_from_slice(&snap.pixels[row..row + w as usize]);
    }
    Some((w, h, pixels))
}

fn attach_drag_image(data_obj: *mut c_void, label: &str, scale: f32) {
    let Some((w, h, pixels)) = render_drag_chip_pixels(label, scale) else {
        return;
    };
    let (width, height) = (w as i32, h as i32);
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: creates a top-down 32-bit DIB section; on `InitializeFromBitmap`
    // success, the shell helper takes ownership of `hbmp`, otherwise we delete it.
    unsafe {
        let hbmp = CreateDIBSection(
            std::ptr::null_mut(),
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if hbmp.is_null() || bits.is_null() {
            if !hbmp.is_null() {
                DeleteObject(hbmp as HGDIOBJ);
            }
            return;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u32>(), pixels.len());

        let mut helper: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_DragDropHelper,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IDRAG_SOURCE_HELPER,
            &mut helper,
        );
        if hr < 0 || helper.is_null() {
            DeleteObject(hbmp as HGDIOBJ);
            return;
        }
        let shdi = SHDRAGIMAGE {
            sizeDragImage: SIZE {
                cx: width,
                cy: height,
            },
            ptOffset: POINT {
                x: width / 2,
                y: height / 2,
            },
            hbmpDragImage: hbmp,
            crColorKey: 0xFFFF_FFFF,
        };
        let vtbl = *(helper as *const *const IDragSourceHelperVtbl);
        let init_hr = ((*vtbl).initialize_from_bitmap)(helper, &shdi, data_obj);
        com_release(helper);
        if init_hr < 0 {
            DeleteObject(hbmp as HGDIOBJ);
        }
    }
}

// ---------------------------------------------------------------------------
// Tests (COM DataObject, AsyncCapability, IStream, MTA marshaling, DropSource)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    struct MockProvider {
        entries: Vec<VirtualDragEntry>,
        payloads: Vec<Vec<u8>>,
        stream_opens: Arc<AtomicU32>,
    }

    impl VirtualDragProvider for MockProvider {
        fn resolve_entries(&self) -> Vec<VirtualDragEntry> {
            self.entries.clone()
        }

        fn open_stream(&self, entry: &VirtualDragEntry) -> Option<OpenedVirtualStream> {
            let idx = self
                .entries
                .iter()
                .position(|e| e.remote_path == entry.remote_path)?;
            self.stream_opens.fetch_add(1, Ordering::Relaxed);
            let data = self.payloads.get(idx)?.clone();
            let (tx, rx) = tokio_mpsc::channel(4);
            let cancel = Arc::new(AtomicBool::new(false));
            let cancel_c = Arc::clone(&cancel);
            std::thread::spawn(move || {
                for chunk in data.chunks(5) {
                    if cancel_c.load(Ordering::Relaxed) {
                        return;
                    }
                    if tx.blocking_send(StreamChunk::Data(chunk.to_vec())).is_err() {
                        return;
                    }
                }
                let _ = tx.blocking_send(StreamChunk::Eof);
            });
            Some(OpenedVirtualStream {
                chunk_rx: rx,
                cancel,
                total_size: entry.size,
                display_name: entry.display_name.clone(),
                mtime: entry.mtime,
            })
        }
    }

    #[test]
    fn com_data_object_supports_descriptors_async_mode_set_data_and_mta_stream() {
        assert!(ensure_ole_initialized());
        let opens = Arc::new(AtomicU32::new(0));
        let payload = b"hello world from virtual SFTP stream!".to_vec();
        let provider: Arc<dyn VirtualDragProvider> = Arc::new(MockProvider {
            entries: vec![
                VirtualDragEntry {
                    windows_relative_path: "docs".into(),
                    remote_path: "/docs".into(),
                    display_name: "docs".into(),
                    is_dir: true,
                    size: 0,
                    mtime: None,
                },
                VirtualDragEntry {
                    windows_relative_path: "docs\\hello.txt".into(),
                    remote_path: "/docs/hello.txt".into(),
                    display_name: "hello.txt".into(),
                    is_dir: false,
                    size: payload.len() as u64,
                    mtime: Some(1_700_000_000),
                },
            ],
            payloads: vec![Vec::new(), payload.clone()],
            stream_opens: Arc::clone(&opens),
        });

        let data_obj = VirtualFileDataObject::create_raw(provider);
        let fmts = clipboard_formats();

        unsafe {
            let vtbl = *(data_obj as *const *const IDataObjectVtbl);

            // 1. QueryGetData succeeds WITHOUT opening any streams.
            let desc_fmt = make_formatetc(fmts.file_descriptor_w, -1, TYMED_HGLOBAL);
            assert_eq!(((*vtbl).query_get_data)(data_obj, &desc_fmt), S_OK);
            let content_fmt = make_formatetc(fmts.file_contents, 1, TYMED_ISTREAM);
            assert_eq!(((*vtbl).query_get_data)(data_obj, &content_fmt), S_OK);
            assert_eq!(opens.load(Ordering::Relaxed), 0);

            // 2. GetData(CFSTR_FILEDESCRIPTORW) returns both descriptors without opening streams.
            let mut desc_med: STGMEDIUM = std::mem::zeroed();
            assert_eq!(((*vtbl).get_data)(data_obj, &desc_fmt, &mut desc_med), S_OK);
            assert_eq!(desc_med.tymed, TYMED_HGLOBAL as u32);
            let base = GlobalLock(desc_med.u.hGlobal) as *const u8;
            assert!(!base.is_null());
            let count = (base as *const u32).read_unaligned();
            assert_eq!(count, 2);
            let d0 = (base.add(4) as *const FILEDESCRIPTORW).read_unaligned();
            let d1 = (base.add(4 + size_of::<FILEDESCRIPTORW>()) as *const FILEDESCRIPTORW)
                .read_unaligned();
            let d0_attr = d0.dwFileAttributes;
            let d1_attr = d1.dwFileAttributes;
            let d1_size = d1.nFileSizeLow;
            let d1_name_arr = d1.cFileName;
            let d1_end = d1_name_arr.iter().position(|&c| c == 0).unwrap_or(260);
            let d1_name = String::from_utf16_lossy(&d1_name_arr[..d1_end]);
            assert_eq!(d0_attr, FILE_ATTRIBUTE_DIRECTORY);
            assert_eq!(d1_attr, FILE_ATTRIBUTE_NORMAL);
            assert_eq!(d1_size, payload.len() as u32);
            assert_eq!(d1_name, "docs\\hello.txt");
            GlobalUnlock(desc_med.u.hGlobal);
            ReleaseStgMedium(&mut desc_med);
            assert_eq!(opens.load(Ordering::Relaxed), 0);

            // 3. IDataObjectAsyncCapability QI + lifecycle.
            let mut async_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                ((*vtbl).base.query_interface)(
                    data_obj,
                    &IID_IDATA_OBJECT_ASYNC_CAPABILITY,
                    &mut async_ptr
                ),
                S_OK
            );
            assert!(!async_ptr.is_null());
            let avtbl = *(async_ptr as *const *const IDataObjectAsyncCapabilityVtbl);
            let mut is_async: BOOL = FALSE;
            assert_eq!(((*avtbl).get_async_mode)(async_ptr, &mut is_async), S_OK);
            assert_eq!(is_async, TRUE);
            let mut in_op: BOOL = TRUE;
            assert_eq!(((*avtbl).in_operation)(async_ptr, &mut in_op), S_OK);
            assert_eq!(in_op, FALSE);
            assert_eq!(
                ((*avtbl).start_operation)(async_ptr, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(((*avtbl).in_operation)(async_ptr, &mut in_op), S_OK);
            assert_eq!(in_op, TRUE);
            assert_eq!(
                ((*avtbl).end_operation)(async_ptr, S_OK, std::ptr::null_mut(), DROPEFFECT_COPY),
                S_OK
            );
            assert_eq!(((*avtbl).in_operation)(async_ptr, &mut in_op), S_OK);
            assert_eq!(in_op, FALSE);
            com_release(async_ptr);

            // 4. SetData + GetData dynamic extra format roundtrip (used by IDragSourceHelper).
            let custom_fmt = make_formatetc(0xC123, -1, TYMED_HGLOBAL);
            let h = alloc_hglobal_bytes(b"drag-helper-blob").expect("alloc");
            let in_med = STGMEDIUM {
                tymed: TYMED_HGLOBAL as u32,
                u: STGMEDIUM_0 { hGlobal: h },
                pUnkForRelease: std::ptr::null_mut(),
            };
            assert_eq!(
                ((*vtbl).set_data)(data_obj, &custom_fmt, &in_med, TRUE),
                S_OK
            );
            let mut out_med: STGMEDIUM = std::mem::zeroed();
            assert_eq!(
                ((*vtbl).get_data)(data_obj, &custom_fmt, &mut out_med),
                S_OK
            );
            let out_ptr = GlobalLock(out_med.u.hGlobal) as *const u8;
            let out_slice = std::slice::from_raw_parts(out_ptr, 16);
            assert_eq!(out_slice, b"drag-helper-blob");
            GlobalUnlock(out_med.u.hGlobal);
            ReleaseStgMedium(&mut out_med);

            // 5. GetData(CFSTR_FILECONTENTS, lindex=1) opens MTA-marshaled IStream and streams full bytes.
            let mut stm_med: STGMEDIUM = std::mem::zeroed();
            assert_eq!(
                ((*vtbl).get_data)(data_obj, &content_fmt, &mut stm_med),
                S_OK
            );
            assert_eq!(opens.load(Ordering::Relaxed), 1);
            assert_eq!(stm_med.tymed, TYMED_ISTREAM as u32);
            let pstm = stm_med.u.pstm;
            assert!(!pstm.is_null());

            let svtbl = *(pstm as *const *const IStreamVtbl);
            let mut stat: STATSTG = std::mem::zeroed();
            assert_eq!(
                ((*svtbl).stat)(pstm, &mut stat, STATFLAG_NONAME as u32),
                S_OK
            );
            assert_eq!(stat.cbSize, payload.len() as u64);

            let mut received = Vec::new();
            let mut chunk = [0u8; 7];
            loop {
                let mut n = 0u32;
                let hr =
                    ((*svtbl).read)(pstm, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut n);
                assert!(hr == S_OK || hr == S_FALSE, "unexpected Read HR: {hr:#x}");
                received.extend_from_slice(&chunk[..n as usize]);
                if hr == S_FALSE || n == 0 {
                    break;
                }
            }
            assert_eq!(received, payload);

            // Directory lindex=0 rejects CFSTR_FILECONTENTS cleanly.
            let dir_content_fmt = make_formatetc(fmts.file_contents, 0, TYMED_ISTREAM);
            let mut dir_med: STGMEDIUM = std::mem::zeroed();
            assert_eq!(
                ((*vtbl).get_data)(data_obj, &dir_content_fmt, &mut dir_med),
                DV_E_LINDEX
            );

            // Out-of-bounds lindex rejects cleanly.
            let oob_content_fmt = make_formatetc(fmts.file_contents, 99, TYMED_ISTREAM);
            let mut oob_med: STGMEDIUM = std::mem::zeroed();
            assert_eq!(
                ((*vtbl).get_data)(data_obj, &oob_content_fmt, &mut oob_med),
                DV_E_LINDEX
            );

            // Preferred drop effect reports DROPEFFECT_COPY.
            let eff_fmt = make_formatetc(fmts.preferred_drop_effect, -1, TYMED_HGLOBAL);
            let mut eff_med: STGMEDIUM = std::mem::zeroed();
            assert_eq!(((*vtbl).get_data)(data_obj, &eff_fmt, &mut eff_med), S_OK);
            let eff_ptr = GlobalLock(eff_med.u.hGlobal) as *const u32;
            assert_eq!(eff_ptr.read_unaligned(), DROPEFFECT_COPY);
            GlobalUnlock(eff_med.u.hGlobal);
            ReleaseStgMedium(&mut eff_med);

            // SetData with fRelease = FALSE clones the HGLOBAL without taking ownership.
            let borrowed_fmt = make_formatetc(0xC124, -1, TYMED_HGLOBAL);
            let borrowed_h = alloc_hglobal_bytes(b"borrowed").expect("alloc");
            let mut borrowed_med = STGMEDIUM {
                tymed: TYMED_HGLOBAL as u32,
                u: STGMEDIUM_0 {
                    hGlobal: borrowed_h,
                },
                pUnkForRelease: std::ptr::null_mut(),
            };
            assert_eq!(
                ((*vtbl).set_data)(data_obj, &borrowed_fmt, &borrowed_med, FALSE),
                S_OK
            );
            ReleaseStgMedium(&mut borrowed_med);
            let mut cloned_out: STGMEDIUM = std::mem::zeroed();
            assert_eq!(
                ((*vtbl).get_data)(data_obj, &borrowed_fmt, &mut cloned_out),
                S_OK
            );
            let cloned_ptr = GlobalLock(cloned_out.u.hGlobal) as *const u8;
            assert_eq!(std::slice::from_raw_parts(cloned_ptr, 8), b"borrowed");
            GlobalUnlock(cloned_out.u.hGlobal);
            ReleaseStgMedium(&mut cloned_out);

            // EnumFormatEtc(DATADIR_GET=1) succeeds and yields a valid enumerator.
            let mut enum_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(((*vtbl).enum_format_etc)(data_obj, 1, &mut enum_ptr), S_OK);
            assert!(!enum_ptr.is_null());
            com_release(enum_ptr);

            ReleaseStgMedium(&mut stm_med);
            com_release(data_obj);
        }
    }

    #[test]
    fn com_stream_handles_seek_stat_name_and_early_cancellation() {
        use windows_sys::Win32::System::Com::{CoTaskMemFree, STREAM_SEEK_END};

        let (tx, rx) = tokio_mpsc::channel(4);
        let cancel = Arc::new(AtomicBool::new(false));
        tx.blocking_send(StreamChunk::Data(b"abcdef".to_vec()))
            .unwrap();

        let stm = VirtualFileStream::create_raw(OpenedVirtualStream {
            chunk_rx: rx,
            cancel: Arc::clone(&cancel),
            total_size: 12,
            display_name: "demo.bin".into(),
            mtime: Some(1_700_000_000),
        });

        unsafe {
            let vtbl = *(stm as *const *const IStreamVtbl);

            // Stat without STATFLAG_NONAME returns the UTF-16 filename.
            let mut stat: STATSTG = std::mem::zeroed();
            assert_eq!(((*vtbl).stat)(stm, &mut stat, 0), S_OK);
            assert!(!stat.pwcsName.is_null());
            let mut len = 0usize;
            while *stat.pwcsName.add(len) != 0 {
                len += 1;
            }
            let name = String::from_utf16_lossy(std::slice::from_raw_parts(stat.pwcsName, len));
            assert_eq!(name, "demo.bin");
            CoTaskMemFree(stat.pwcsName.cast());

            // Seek(0, SET) succeeds at position 0; Seek(0, END) is rejected.
            let mut pos = 99u64;
            assert_eq!(((*vtbl).seek)(stm, 0, STREAM_SEEK_SET, &mut pos), S_OK);
            assert_eq!(pos, 0);
            assert_eq!(
                ((*vtbl).seek)(stm, 0, STREAM_SEEK_END, &mut pos),
                STG_E_INVALIDFUNCTION
            );

            // Partial read advances position; Seek(0, CUR) reports bytes_read.
            let mut buf = [0u8; 4];
            let mut n = 0u32;
            assert_eq!(
                ((*vtbl).read)(stm, buf.as_mut_ptr().cast(), 4, &mut n),
                S_OK
            );
            assert_eq!(&buf[..n as usize], b"abcd");
            assert_eq!(((*vtbl).seek)(stm, 0, STREAM_SEEK_CUR, &mut pos), S_OK);
            assert_eq!(pos, 4);

            // Setting cancel causes next Read to return E_ABORT.
            cancel.store(true, Ordering::Relaxed);
            let hr = ((*vtbl).read)(stm, buf.as_mut_ptr().cast(), 4, &mut n);
            assert_eq!(hr, E_ABORT);

            com_release(stm);
        }

        // Dropping an unfinished stream automatically marks cancel = true.
        let (_tx2, rx2) = tokio_mpsc::channel(2);
        let cancel2 = Arc::new(AtomicBool::new(false));
        let stm2 = VirtualFileStream::create_raw(OpenedVirtualStream {
            chunk_rx: rx2,
            cancel: Arc::clone(&cancel2),
            total_size: 100,
            display_name: "abandoned.bin".into(),
            mtime: None,
        });
        assert!(!cancel2.load(Ordering::Relaxed));
        unsafe { com_release(stm2) };
        assert!(cancel2.load(Ordering::Relaxed));
    }

    #[test]
    fn com_stream_drop_does_not_cancel_after_exact_size_or_zero_byte_read() {
        // 1. Exact `total_size` read WITHOUT an extra Read for EOF (Explorer's common path).
        let (tx, rx) = tokio_mpsc::channel(4);
        let cancel = Arc::new(AtomicBool::new(false));
        tx.blocking_send(StreamChunk::Data(b"exact10byt".to_vec()))
            .unwrap();

        let stm = VirtualFileStream::create_raw(OpenedVirtualStream {
            chunk_rx: rx,
            cancel: Arc::clone(&cancel),
            total_size: 10,
            display_name: "exact.bin".into(),
            mtime: None,
        });
        unsafe {
            let vtbl = *(stm as *const *const IStreamVtbl);
            let mut buf = [0u8; 10];
            let mut n = 0u32;
            assert_eq!(
                ((*vtbl).read)(stm, buf.as_mut_ptr().cast(), 10, &mut n),
                S_OK
            );
            assert_eq!(n, 10);
            assert_eq!(&buf, b"exact10byt");
            // Release immediately without calling Read again to observe StreamChunk::Eof.
            com_release(stm);
        }
        assert!(
            !cancel.load(Ordering::Relaxed),
            "exact-size read must not spuriously mark download as cancelled on Drop"
        );

        // 2. 0-byte file released without calling Read at all.
        let (_tx_empty, rx_empty) = tokio_mpsc::channel(2);
        let cancel_empty = Arc::new(AtomicBool::new(false));
        let stm_empty = VirtualFileStream::create_raw(OpenedVirtualStream {
            chunk_rx: rx_empty,
            cancel: Arc::clone(&cancel_empty),
            total_size: 0,
            display_name: "empty.txt".into(),
            mtime: None,
        });
        unsafe { com_release(stm_empty) };
        assert!(
            !cancel_empty.load(Ordering::Relaxed),
            "0-byte file released without Read must not set cancel"
        );
    }

    #[test]
    fn com_stream_returns_e_fail_on_unexpected_channel_close_without_eof() {
        // Producer drops sender mid-stream WITHOUT sending `StreamChunk::Eof`.
        let (tx, rx) = tokio_mpsc::channel(4);
        let cancel = Arc::new(AtomicBool::new(false));
        tx.blocking_send(StreamChunk::Data(b"part".to_vec()))
            .unwrap();
        drop(tx);

        let stm = VirtualFileStream::create_raw(OpenedVirtualStream {
            chunk_rx: rx,
            cancel: Arc::clone(&cancel),
            total_size: 100,
            display_name: "truncated.bin".into(),
            mtime: None,
        });
        unsafe {
            let vtbl = *(stm as *const *const IStreamVtbl);
            let mut buf = [0u8; 16];
            let mut n = 0u32;
            let hr = ((*vtbl).read)(stm, buf.as_mut_ptr().cast(), 16, &mut n);
            assert_eq!(
                hr, E_FAIL,
                "unexpected channel close without explicit Eof must fail with E_FAIL, never S_FALSE"
            );
            assert_eq!(n, 4);
            assert_eq!(&buf[..4], b"part");
            com_release(stm);
        }

        // Empty channel closed immediately without Eof must also return E_FAIL (never 0-byte S_FALSE).
        let (tx0, rx0) = tokio_mpsc::channel(2);
        drop(tx0);
        let stm0 = VirtualFileStream::create_raw(OpenedVirtualStream {
            chunk_rx: rx0,
            cancel: Arc::new(AtomicBool::new(false)),
            total_size: 50,
            display_name: "closed.bin".into(),
            mtime: None,
        });
        unsafe {
            let vtbl = *(stm0 as *const *const IStreamVtbl);
            let mut buf = [0u8; 8];
            let mut n = 99u32;
            assert_eq!(
                ((*vtbl).read)(stm0, buf.as_mut_ptr().cast(), 8, &mut n),
                E_FAIL
            );
            assert_eq!(n, 0);
            com_release(stm0);
        }
    }

    #[test]
    fn com_data_object_set_data_rejects_unsupported_tymed_and_replaces_cleanly() {
        use windows_sys::Win32::System::Com::TYMED_GDI;

        let provider: Arc<dyn VirtualDragProvider> = Arc::new(MockProvider {
            entries: Vec::new(),
            payloads: Vec::new(),
            stream_opens: Arc::new(AtomicU32::new(0)),
        });
        let data_obj = VirtualFileDataObject::create_raw(provider);
        unsafe {
            let vtbl = *(data_obj as *const *const IDataObjectVtbl);

            // Unsupported TYMED rejected cleanly even with fRelease = TRUE.
            let bad_fmt = make_formatetc(0xC199, -1, TYMED_GDI);
            let bad_med = STGMEDIUM {
                tymed: TYMED_GDI as u32,
                u: STGMEDIUM_0 {
                    hGlobal: std::ptr::null_mut(),
                },
                pUnkForRelease: std::ptr::null_mut(),
            };
            assert_eq!(
                ((*vtbl).set_data)(data_obj, &bad_fmt, &bad_med, TRUE),
                DV_E_TYMED
            );

            // Replacing an existing format updates value cleanly.
            let fmt = make_formatetc(0xC19A, -1, TYMED_HGLOBAL);
            let m1 = STGMEDIUM {
                tymed: TYMED_HGLOBAL as u32,
                u: STGMEDIUM_0 {
                    hGlobal: alloc_hglobal_bytes(b"first").expect("alloc"),
                },
                pUnkForRelease: std::ptr::null_mut(),
            };
            let m2 = STGMEDIUM {
                tymed: TYMED_HGLOBAL as u32,
                u: STGMEDIUM_0 {
                    hGlobal: alloc_hglobal_bytes(b"second").expect("alloc"),
                },
                pUnkForRelease: std::ptr::null_mut(),
            };
            assert_eq!(((*vtbl).set_data)(data_obj, &fmt, &m1, TRUE), S_OK);
            assert_eq!(((*vtbl).set_data)(data_obj, &fmt, &m2, TRUE), S_OK);
            let mut out: STGMEDIUM = std::mem::zeroed();
            assert_eq!(((*vtbl).get_data)(data_obj, &fmt, &mut out), S_OK);
            let ptr = GlobalLock(out.u.hGlobal) as *const u8;
            assert_eq!(std::slice::from_raw_parts(ptr, 6), b"second");
            GlobalUnlock(out.u.hGlobal);
            ReleaseStgMedium(&mut out);

            com_release(data_obj);
        }
    }

    #[test]
    fn com_drop_source_respects_escape_and_left_button_release() {
        let src = SftpDropSource::create_raw();
        unsafe {
            let vtbl = *(src as *const *const IDropSourceVtbl);
            assert_eq!(((*vtbl).query_continue_drag)(src, FALSE, MK_LBUTTON), S_OK);
            assert_eq!(
                ((*vtbl).query_continue_drag)(src, FALSE, 0),
                DRAGDROP_S_DROP
            );
            assert_eq!(
                ((*vtbl).query_continue_drag)(src, TRUE, MK_LBUTTON),
                DRAGDROP_S_CANCEL
            );
            assert_eq!(
                ((*vtbl).give_feedback)(src, DROPEFFECT_COPY),
                DRAGDROP_S_USEDEFAULTCURSORS
            );
            com_release(src);
        }
    }
}
