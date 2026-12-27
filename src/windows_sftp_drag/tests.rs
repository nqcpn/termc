//! Unit tests for COM `IDataObject`, `IDataObjectAsyncCapability`, `IStream`,
//! MTA marshaling, and `IDropSource`.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use tokio::sync::mpsc as tokio_mpsc;
use windows_sys::Win32::Foundation::{
    BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_LINDEX,
    DV_E_TYMED, E_ABORT, E_FAIL, FALSE, S_FALSE, S_OK, STG_E_INVALIDFUNCTION, TRUE,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::Com::{
    CoTaskMemFree, STATFLAG_NONAME, STATSTG, STGMEDIUM, STGMEDIUM_0, STREAM_SEEK_CUR,
    STREAM_SEEK_END, STREAM_SEEK_SET, TYMED_GDI, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::{DROPEFFECT_COPY, ReleaseStgMedium};
use windows_sys::Win32::System::SystemServices::MK_LBUTTON;
use windows_sys::Win32::UI::Shell::FILEDESCRIPTORW;

use crate::sftp::{StreamChunk, VirtualDragEntry};

use super::com_types::{
    IDataObjectAsyncCapabilityVtbl, IDataObjectVtbl, IDropSourceVtbl,
    IID_IDATA_OBJECT_ASYNC_CAPABILITY, IStreamVtbl, alloc_hglobal_bytes, clipboard_formats,
    com_release, make_formatetc,
};
use super::data_object::VirtualFileDataObject;
use super::drop_source::SftpDropSource;
use super::stream::VirtualFileStream;
use super::{OpenedVirtualStream, VirtualDragProvider, ensure_ole_initialized};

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
        let d1 =
            (base.add(4 + size_of::<FILEDESCRIPTORW>()) as *const FILEDESCRIPTORW).read_unaligned();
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
            let hr = ((*svtbl).read)(pstm, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut n);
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
