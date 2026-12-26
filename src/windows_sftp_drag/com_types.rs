//! COM IIDs, vtable definitions, clipboard format IDs, `HGLOBAL`/`STGMEDIUM`
//! helpers, and `FILEGROUPDESCRIPTORW`/`FILEDESCRIPTORW` packing.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{
    BOOL, DV_E_FORMATETC, DV_E_TYMED, E_INVALIDARG, E_OUTOFMEMORY, FILETIME, GlobalFree, HGLOBAL,
    HWND, POINT,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::Com::{
    DVASPECT_CONTENT, FORMATETC, STATSTG, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::UI::Shell::{
    CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, CFSTR_PREFERREDDROPEFFECT, FD_ATTRIBUTES,
    FD_FILESIZE, FD_PROGRESSUI, FD_WRITESTIME, FILEDESCRIPTORW, FILEGROUPDESCRIPTORW, SHDRAGIMAGE,
};
use windows_sys::core::GUID;

use crate::sftp::{VirtualDragEntry, unix_secs_to_windows_filetime};

// ---------------------------------------------------------------------------
// Standard COM IIDs
// ---------------------------------------------------------------------------

pub(super) const IID_IUNKNOWN: GUID = GUID::from_u128(0x0000_0000_0000_0000_c000_0000_0000_0046);
pub(super) const IID_ISEQUENTIAL_STREAM: GUID =
    GUID::from_u128(0x0c73_3a30_2a1c_11ce_ade5_00aa_0044_773d);
pub(super) const IID_ISTREAM: GUID = GUID::from_u128(0x0000_000c_0000_0000_c000_0000_0000_0046);
pub(super) const IID_IDATA_OBJECT: GUID =
    GUID::from_u128(0x0000_010e_0000_0000_c000_0000_0000_0046);
pub(super) const IID_IDROP_SOURCE: GUID =
    GUID::from_u128(0x0000_0121_0000_0000_c000_0000_0000_0046);
pub(super) const IID_IDATA_OBJECT_ASYNC_CAPABILITY: GUID =
    GUID::from_u128(0x3d8b_0590_f691_11d2_8ea9_0060_97df_5bd4);
pub(super) const IID_IDRAG_SOURCE_HELPER: GUID =
    GUID::from_u128(0xde5b_f786_477a_11d2_839d_00c0_4fd9_18d0);

pub(super) fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

// ---------------------------------------------------------------------------
// COM vtable definitions and reference-counting helpers
// ---------------------------------------------------------------------------

#[repr(C)]
pub(super) struct IUnknownVtbl {
    pub(super) query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    pub(super) add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub(super) release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
pub(super) struct IStreamVtbl {
    pub(super) base: IUnknownVtbl,
    pub(super) read: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> i32,
    pub(super) write: unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut u32) -> i32,
    pub(super) seek: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> i32,
    pub(super) set_size: unsafe extern "system" fn(*mut c_void, u64) -> i32,
    pub(super) copy_to:
        unsafe extern "system" fn(*mut c_void, *mut c_void, u64, *mut u64, *mut u64) -> i32,
    pub(super) commit: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    pub(super) revert: unsafe extern "system" fn(*mut c_void) -> i32,
    pub(super) lock_region: unsafe extern "system" fn(*mut c_void, u64, u64, u32) -> i32,
    pub(super) unlock_region: unsafe extern "system" fn(*mut c_void, u64, u64, u32) -> i32,
    pub(super) stat: unsafe extern "system" fn(*mut c_void, *mut STATSTG, u32) -> i32,
    pub(super) clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

#[repr(C)]
pub(super) struct IDataObjectVtbl {
    pub(super) base: IUnknownVtbl,
    pub(super) get_data:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> i32,
    pub(super) get_data_here:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> i32,
    pub(super) query_get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC) -> i32,
    pub(super) get_canonical_format_etc:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut FORMATETC) -> i32,
    pub(super) set_data:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *const STGMEDIUM, BOOL) -> i32,
    pub(super) enum_format_etc:
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
    pub(super) d_advise:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, u32, *mut c_void, *mut u32) -> i32,
    pub(super) d_unadvise: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    pub(super) enum_d_advise: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

#[repr(C)]
pub(super) struct IDataObjectAsyncCapabilityVtbl {
    pub(super) base: IUnknownVtbl,
    pub(super) set_async_mode: unsafe extern "system" fn(*mut c_void, BOOL) -> i32,
    pub(super) get_async_mode: unsafe extern "system" fn(*mut c_void, *mut BOOL) -> i32,
    pub(super) start_operation: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    pub(super) in_operation: unsafe extern "system" fn(*mut c_void, *mut BOOL) -> i32,
    pub(super) end_operation: unsafe extern "system" fn(*mut c_void, i32, *mut c_void, u32) -> i32,
}

#[repr(C)]
pub(super) struct IDropSourceVtbl {
    pub(super) base: IUnknownVtbl,
    pub(super) query_continue_drag: unsafe extern "system" fn(*mut c_void, BOOL, u32) -> i32,
    pub(super) give_feedback: unsafe extern "system" fn(*mut c_void, u32) -> i32,
}

#[repr(C)]
pub(super) struct IDragSourceHelperVtbl {
    pub(super) base: IUnknownVtbl,
    pub(super) initialize_from_bitmap:
        unsafe extern "system" fn(*mut c_void, *const SHDRAGIMAGE, *mut c_void) -> i32,
    pub(super) initialize_from_window:
        unsafe extern "system" fn(*mut c_void, HWND, *const POINT, *mut c_void) -> i32,
}

pub(super) unsafe fn com_release(ptr: *mut c_void) {
    if !ptr.is_null() {
        // SAFETY: every COM interface pointer starts with a pointer to its `IUnknownVtbl`.
        let vtbl = unsafe { *(ptr as *const *const IUnknownVtbl) };
        unsafe { ((*vtbl).release)(ptr) };
    }
}

pub(super) unsafe fn com_add_ref(ptr: *mut c_void) {
    if !ptr.is_null() {
        // SAFETY: every COM interface pointer starts with a pointer to its `IUnknownVtbl`.
        let vtbl = unsafe { *(ptr as *const *const IUnknownVtbl) };
        unsafe { ((*vtbl).add_ref)(ptr) };
    }
}

// ---------------------------------------------------------------------------
// Clipboard format IDs
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(super) struct ClipboardFormats {
    pub(super) file_descriptor_w: u16,
    pub(super) file_contents: u16,
    pub(super) preferred_drop_effect: u16,
}

pub(super) fn clipboard_formats() -> ClipboardFormats {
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
// FORMATETC / HGLOBAL / STGMEDIUM / FILEGROUPDESCRIPTORW packing helpers
// ---------------------------------------------------------------------------

pub(super) fn make_formatetc(cf: u16, lindex: i32, tymed: i32) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT,
        lindex,
        tymed: tymed as u32,
    }
}

pub(super) fn alloc_hglobal_bytes(bytes: &[u8]) -> Result<HGLOBAL, i32> {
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

pub(super) fn clone_hglobal(src: HGLOBAL) -> Result<HGLOBAL, i32> {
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

pub(super) fn build_file_group_descriptor_w(entries: &[VirtualDragEntry]) -> Result<HGLOBAL, i32> {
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

pub(super) fn clone_stored_medium(
    stored: &STGMEDIUM,
    requested_tymed: u32,
) -> Result<STGMEDIUM, i32> {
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
