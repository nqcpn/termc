//! `VirtualFileDataObject` implementing `IDataObject`,
//! `IDataObjectAsyncCapability`, and `IEnumFORMATETC` (via
//! `SHCreateStdEnumFmtEtc`).

use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows_sys::Win32::Foundation::{
    BOOL, DATA_S_SAMEFORMATETC, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED, E_FAIL, E_INVALIDARG,
    E_NOINTERFACE, E_NOTIMPL, E_POINTER, FALSE, S_OK, TRUE,
};
use windows_sys::Win32::System::Com::{
    DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows_sys::Win32::System::Ole::{DROPEFFECT_COPY, ReleaseStgMedium};
use windows_sys::Win32::UI::Shell::SHCreateStdEnumFmtEtc;
use windows_sys::core::GUID;

use crate::sftp::VirtualDragEntry;

use super::VirtualDragProvider;
use super::com_types::{
    ClipboardFormats, IDataObjectAsyncCapabilityVtbl, IDataObjectVtbl, IID_IDATA_OBJECT,
    IID_IDATA_OBJECT_ASYNC_CAPABILITY, IID_IUNKNOWN, IUnknownVtbl, alloc_hglobal_bytes,
    build_file_group_descriptor_w, clipboard_formats, clone_hglobal, clone_stored_medium,
    com_add_ref, guid_eq, make_formatetc,
};
use super::stream::create_mta_marshaled_istream;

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
pub(super) struct VirtualFileDataObject {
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
    pub(super) fn create_raw(provider: Arc<dyn VirtualDragProvider>) -> *mut c_void {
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
