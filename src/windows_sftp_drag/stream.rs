//! `VirtualFileStream` (`IStream` / `ISequentialStream` / `IUnknown`) and the
//! dedicated background COM MTA factory thread.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc as std_mpsc};

use tokio::sync::mpsc as tokio_mpsc;
use windows_sys::Win32::Foundation::{
    E_ABORT, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FILETIME,
    S_FALSE, S_OK, STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION,
};
use windows_sys::Win32::System::Com::Marshal::CoMarshalInterThreadInterfaceInStream;
use windows_sys::Win32::System::Com::StructuredStorage::CoGetInterfaceAndReleaseStream;
use windows_sys::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemAlloc, CoUninitialize, STATFLAG_NONAME, STATSTG,
    STGTY_STREAM, STREAM_SEEK_CUR, STREAM_SEEK_SET,
};
use windows_sys::core::GUID;

use crate::sftp::{StreamChunk, unix_secs_to_windows_filetime};

use super::OpenedVirtualStream;
use super::com_types::{
    IID_ISEQUENTIAL_STREAM, IID_ISTREAM, IID_IUNKNOWN, IStreamVtbl, IUnknownVtbl, com_release,
    guid_eq,
};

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
pub(super) fn create_mta_marshaled_istream(
    opened: OpenedVirtualStream,
) -> Result<*mut c_void, i32> {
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
// VirtualFileStream (IStream / ISequentialStream / IUnknown)
// ---------------------------------------------------------------------------

struct StreamInner {
    rx: tokio_mpsc::Receiver<StreamChunk>,
    buf: Vec<u8>,
    buf_pos: usize,
    bytes_read: u64,
    eof: bool,
    failed: bool,
}

#[repr(C)]
pub(super) struct VirtualFileStream {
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
    pub(super) fn create_raw(opened: OpenedVirtualStream) -> *mut c_void {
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
