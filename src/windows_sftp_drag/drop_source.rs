//! `SftpDropSource` (`IDropSource` / `IUnknown`) and Shell drag preview bitmap
//! attachment via `IDragSourceHelper::InitializeFromBitmap`.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{
    BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, E_INVALIDARG,
    E_NOINTERFACE, E_POINTER, POINT, S_OK, SIZE,
};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HGDIOBJ,
};
use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows_sys::Win32::System::SystemServices::MK_LBUTTON;
use windows_sys::Win32::UI::Shell::{CLSID_DragDropHelper, SHDRAGIMAGE};
use windows_sys::core::GUID;

use super::com_types::{
    IDragSourceHelperVtbl, IDropSourceVtbl, IID_IDRAG_SOURCE_HELPER, IID_IDROP_SOURCE,
    IID_IUNKNOWN, IUnknownVtbl, com_release, guid_eq,
};

// ---------------------------------------------------------------------------
// SftpDropSource (IDropSource / IUnknown)
// ---------------------------------------------------------------------------

#[repr(C)]
pub(super) struct SftpDropSource {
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
    pub(super) fn create_raw() -> *mut c_void {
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

pub(super) fn attach_drag_image(data_obj: *mut c_void, label: &str, scale: f32) {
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
