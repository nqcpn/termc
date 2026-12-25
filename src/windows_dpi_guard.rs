//! Guards against a Windows `winit 0.30` + `cpui 0.4` bug where receiving
//! `WM_DPICHANGED` while the window is minimized (e.g. disconnecting a remote
//! desktop virtual display and logging in locally on a different-DPI monitor)
//! collapses the window's restored size to `(2 * border, border)` (0x0 client
//! area).
//!
//! Root cause:
//! 1. `winit` handles `WM_DPICHANGED` by querying `GetClientRect`, which
//!    returns `0x0` when `IsIconic(hwnd)` is true, and then calls
//!    `SetWindowPos` with `cx = 0, cy = 0`.
//! 2. `cpui`'s `rescale` subclass intercepts that `WM_WINDOWPOSCHANGING` and
//!    adds the frameless sizing border `(2 * border, border)` (e.g. `26x13` at
//!    200% DPI), overwriting `WINDOWPLACEMENT.rcNormalPosition` with a 0x0
//!    client area.
//! 3. When the user later restores the window, it restores to `26x13` outer /
//!    `0x0` client; `cpui` treats `inner_size == 0` as minimized and never
//!    paints a frame, leaving only a tiny DWM shadow/rounded-corner dot.
//!
//! Fix:
//! Attach a Win32 window subclass ahead of `cpui`/`winit` on the main window.
//! When `WM_DPICHANGED` arrives while minimized (or with a 0x0 client rect),
//! let `winit` still process `WM_DPICHANGED` (so its cached `scale_factor`
//! updates), but neutralize the bogus `SetWindowPos` resize/move during
//! `WM_WINDOWPOSCHANGING` and keep/update `rcNormalPosition` cleanly.

#![cfg(windows)]

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowPlacement, IsIconic, SW_SHOWMINIMIZED, SWP_NOMOVE, SWP_NOSIZE,
    SetWindowPlacement, WINDOWPLACEMENT, WINDOWPOS, WM_DPICHANGED, WM_NCDESTROY,
    WM_WINDOWPOSCHANGING,
};

/// Unique subclass ID for the Termc DPI guard (`"tdpi"`).
const SUBCLASS_ID: usize = 0x7464_7069;

/// Minimum logical window size configured in `main.rs` (`Options::min_size`).
const MIN_LOGICAL_WIDTH: i32 = 520;
const MIN_LOGICAL_HEIGHT: i32 = 320;

thread_local! {
    /// Set of native HWNDs on the current UI thread that have the DPI guard attached.
    static ATTACHED_HWNDS: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
    /// Non-`None` while inside a `WM_DPICHANGED` on a minimized / zero-client
    /// window, so our `WM_WINDOWPOSCHANGING` handler suppresses `winit`'s
    /// bogus 0x0 `SetWindowPos`.
    static GUARDING_HWND: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Ensures the DPI guard subclass is attached to the Win32 window backing `ui`.
/// Safe and O(1) to call on every `App::ui` frame across any number of windows.
pub(crate) fn ensure_installed_for_ui(ui: &cpui::Ui<'_>) {
    if let Ok(handle) = ui.window_handle()
        && let RawWindowHandle::Win32(win32) = handle.as_raw()
    {
        let hwnd = win32.hwnd.get() as HWND;
        ensure_attached(hwnd);
    }
}

/// Attaches the DPI guard subclass to `hwnd` if it is not already attached.
pub(crate) fn ensure_attached(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let key = hwnd as usize;
    if ATTACHED_HWNDS.with(|set| set.borrow().contains(&key)) {
        return true;
    }
    if attach(hwnd) {
        ATTACHED_HWNDS.with(|set| {
            set.borrow_mut().insert(key);
        });
        true
    } else {
        false
    }
}

/// Attaches the DPI guard subclass to `hwnd`.
pub(crate) fn attach(hwnd: HWND) -> bool {
    // SAFETY: `hwnd` is a live window owned by the current thread.
    unsafe { SetWindowSubclass(hwnd, Some(subclass), SUBCLASS_ID, 0) != 0 }
}

fn min_physical_size(dpi: u32) -> (i32, i32) {
    let dpi = if dpi == 0 { 96 } else { dpi } as i64;
    let w = ((i64::from(MIN_LOGICAL_WIDTH) * dpi) / 96) as i32;
    let h = ((i64::from(MIN_LOGICAL_HEIGHT) * dpi) / 96) as i32;
    (w.max(MIN_LOGICAL_WIDTH), h.max(MIN_LOGICAL_HEIGHT))
}

fn rect_size(r: RECT) -> (i32, i32) {
    (r.right - r.left, r.bottom - r.top)
}

fn has_zero_client_area(hwnd: HWND) -> bool {
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: valid out parameter for a live window.
    let ok = unsafe { GetClientRect(hwnd, &mut client) != 0 };
    !ok || client.right <= client.left || client.bottom <= client.top
}

fn get_placement(hwnd: HWND) -> Option<WINDOWPLACEMENT> {
    // SAFETY: `WINDOWPLACEMENT` is plain integers/RECTs; `length` is set below.
    let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    // SAFETY: valid out parameter for a live window.
    let ok = unsafe { GetWindowPlacement(hwnd, &mut wp) != 0 };
    ok.then_some(wp)
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    // SAFETY: forwards the message to the next subclass (`cpui` -> `winit`).
    let next = || unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };

    match message {
        WM_DPICHANGED => {
            // SAFETY: query of a live window.
            let iconic = unsafe { IsIconic(hwnd) != 0 };
            if !iconic && !has_zero_client_area(hwnd) {
                return next();
            }

            let new_dpi = (wparam & 0xffff) as u32;
            let (min_w, min_h) = min_physical_size(new_dpi);
            let old_placement = get_placement(hwnd);
            // SAFETY: for `WM_DPICHANGED`, `lparam` points to the suggested `RECT`.
            let suggested = if lparam != 0 {
                Some(unsafe { *(lparam as *const RECT) })
            } else {
                None
            };

            let prev_guard = GUARDING_HWND.replace(Some(hwnd as usize));
            let result = next();
            GUARDING_HWND.set(prev_guard);

            // Preserve or update `rcNormalPosition` without waking/restoring
            // the minimized window.
            if let Some(mut wp) = old_placement {
                let target_rect = suggested
                    .filter(|&r| {
                        let (w, h) = rect_size(r);
                        w >= min_w && h >= min_h
                    })
                    .unwrap_or_else(|| {
                        let mut r = wp.rcNormalPosition;
                        let (w, h) = rect_size(r);
                        if w < min_w {
                            r.right = r.left + min_w;
                        }
                        if h < min_h {
                            r.bottom = r.top + min_h;
                        }
                        r
                    });
                wp.rcNormalPosition = target_rect;
                if iconic {
                    wp.showCmd = SW_SHOWMINIMIZED as u32;
                }
                // SAFETY: `wp.length` was initialized in `get_placement` and
                // `hwnd` is a live window owned by this thread.
                unsafe { SetWindowPlacement(hwnd, &wp) };
            }

            result
        }
        WM_WINDOWPOSCHANGING => {
            // SAFETY: `lparam` points to `WINDOWPOS` for `WM_WINDOWPOSCHANGING`.
            let pos = unsafe { &mut *(lparam as *mut WINDOWPOS) };
            if GUARDING_HWND.get() == Some(hwnd as usize) {
                pos.flags |= SWP_NOSIZE | SWP_NOMOVE;
                return next();
            }
            // Belt-and-suspenders: if a non-minimized window is ever resized
            // programmatically to a degenerate size smaller than `min_size`,
            // clamp it so it can never collapse to a 0x0 client area.
            // SAFETY: queries of a live window.
            let iconic = unsafe { IsIconic(hwnd) != 0 };
            if !iconic && pos.flags & SWP_NOSIZE == 0 {
                // SAFETY: query of a live window.
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                let (min_w, min_h) = min_physical_size(dpi);
                if pos.cx < min_w {
                    pos.cx = min_w;
                }
                if pos.cy < min_h {
                    pos.cy = min_h;
                }
            }
            next()
        }
        WM_NCDESTROY => {
            ATTACHED_HWNDS.with(|set| {
                set.borrow_mut().remove(&(hwnd as usize));
            });
            // SAFETY: removes this subclass from `hwnd` as it is destroyed.
            unsafe { RemoveWindowSubclass(hwnd, Some(subclass), SUBCLASS_ID) };
            next()
        }
        _ => next(),
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SW_RESTORE, SW_SHOWMINNOACTIVE, SWP_NOACTIVATE,
        SWP_NOZORDER, SendMessageW, SetWindowPos, ShowWindow, WS_POPUP, WS_THICKFRAME,
    };
    use windows_sys::w;

    use super::*;

    thread_local! {
        static WINIT_SAW_DPI: Cell<u32> = const { Cell::new(0) };
    }

    /// Reproduces the exact `winit 0.30.13` + `cpui 0.4.3` `WM_DPICHANGED` bug:
    /// reads `GetClientRect` (which is 0x0 when minimized), calls `SetWindowPos`
    /// with `cx = client_w + 26, cy = client_h + 13` (mimicking `cpui::rescale`
    /// adding `2 * border, border` at 200% DPI).
    unsafe extern "system" fn buggy_winit_cpui_stand_in(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        if message == WM_DPICHANGED {
            WINIT_SAW_DPI.set((wparam & 0xffff) as u32);
            let suggested = unsafe { *(lparam as *const RECT) };
            let mut client = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            unsafe { GetClientRect(hwnd, &mut client) };
            let cx = (client.right - client.left) + 26;
            let cy = (client.bottom - client.top) + 13;
            unsafe {
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    suggested.left,
                    suggested.top,
                    cx,
                    cy,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return 0;
        }
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    fn create_test_window() -> HWND {
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                std::ptr::null(),
                WS_POPUP | WS_THICKFRAME,
                100,
                100,
                1100,
                700,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        unsafe { SetWindowSubclass(hwnd, Some(buggy_winit_cpui_stand_in), 1, 0) };
        hwnd
    }

    #[test]
    fn zero_client_dpi_change_collapses_without_guard_and_stays_intact_with_guard() {
        // Keep suggested rect within standard 1024x768 CI virtual displays so
        // Windows does not clamp `rcNormalPosition` to `SM_CXMAXTRACK/CYMAXTRACK`,
        // while staying above `min_physical_size(144)` (780x480).
        let suggested = RECT {
            left: 40,
            top: 40,
            right: 40 + 840,
            bottom: 40 + 560,
        };
        let dpi_144: WPARAM = (144 << 16) | 144;

        // 1. Without the guard, `WM_DPICHANGED` arriving while `GetClientRect`
        //    is 0x0 (e.g. during un-minimize across a DPI switch) reproduces the
        //    exact 26x13 collapse observed in production.
        let unguarded = create_test_window();
        // Force a 0x0 client area (as occurs mid-restore from minimized).
        unsafe {
            SetWindowPos(
                unguarded,
                std::ptr::null_mut(),
                100,
                100,
                0,
                0,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        assert!(has_zero_client_area(unguarded));
        unsafe {
            SendMessageW(
                unguarded,
                WM_DPICHANGED,
                dpi_144,
                (&raw const suggested) as LPARAM,
            );
        }
        let collapsed = get_placement(unguarded).expect("placement");
        let (cw, ch) = rect_size(collapsed.rcNormalPosition);
        assert!(
            cw <= 26 && ch <= 14 && has_zero_client_area(unguarded),
            "repro must collapse to degenerate frame (<=26x14, 0x0 client) without the guard, got {cw}x{ch}"
        );
        unsafe { DestroyWindow(unguarded) };

        // 2. With the guard attached, the same mid-restore `WM_DPICHANGED`
        //    still delivers the new DPI to winit and restores to the full
        //    suggested size instead of collapsing to 26x13.
        WINIT_SAW_DPI.set(0);
        let guarded = create_test_window();
        unsafe {
            SetWindowPos(
                guarded,
                std::ptr::null_mut(),
                100,
                100,
                0,
                0,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        assert!(has_zero_client_area(guarded));
        assert!(attach(guarded));
        unsafe {
            SendMessageW(
                guarded,
                WM_DPICHANGED,
                dpi_144,
                (&raw const suggested) as LPARAM,
            );
        }
        assert_eq!(
            WINIT_SAW_DPI.get(),
            144,
            "winit must still receive WM_DPICHANGED"
        );
        let preserved = get_placement(guarded).expect("placement");
        assert_eq!(
            rect_size(preserved.rcNormalPosition),
            (840, 560),
            "rcNormalPosition should adopt valid suggested rect instead of 26x13"
        );
        assert!(!has_zero_client_area(guarded));
        unsafe { DestroyWindow(guarded) };

        // 3. While minimized (`IsIconic`), the guard keeps the window minimized,
        //    forwards `WM_DPICHANGED` to winit, and updates `rcNormalPosition`.
        WINIT_SAW_DPI.set(0);
        let minimized = create_test_window();
        assert!(attach(minimized));
        unsafe { ShowWindow(minimized, SW_SHOWMINNOACTIVE) };
        assert_ne!(unsafe { IsIconic(minimized) }, 0);
        unsafe {
            SendMessageW(
                minimized,
                WM_DPICHANGED,
                dpi_144,
                (&raw const suggested) as LPARAM,
            );
        }
        assert_eq!(WINIT_SAW_DPI.get(), 144);
        assert_ne!(unsafe { IsIconic(minimized) }, 0);
        let preserved_min = get_placement(minimized).expect("placement");
        assert_eq!(rect_size(preserved_min.rcNormalPosition), (840, 560));
        unsafe { ShowWindow(minimized, SW_RESTORE) };
        assert!(!has_zero_client_area(minimized));
        unsafe { DestroyWindow(minimized) };
    }

    #[test]
    fn minimized_dpi_change_with_degenerate_suggested_rect_keeps_previous_size() {
        let tiny_suggested = RECT {
            left: 533,
            top: 230,
            right: 559,
            bottom: 243,
        };
        let dpi_192: WPARAM = (192 << 16) | 192;

        let guarded = create_test_window();
        assert!(attach(guarded));
        unsafe { ShowWindow(guarded, SW_SHOWMINNOACTIVE) };
        unsafe {
            SendMessageW(
                guarded,
                WM_DPICHANGED,
                dpi_192,
                (&raw const tiny_suggested) as LPARAM,
            );
        }
        let preserved = get_placement(guarded).expect("placement");
        let (w, h) = rect_size(preserved.rcNormalPosition);
        let (min_w, min_h) = min_physical_size(192);
        assert!(w >= min_w && h >= min_h, "got degenerate size {w}x{h}");
        unsafe { DestroyWindow(guarded) };
    }

    #[test]
    fn ensure_attached_tracks_multiple_windows_and_cleans_up_on_destroy() {
        let win_a = create_test_window();
        let win_b = create_test_window();
        let key_a = win_a as usize;
        let key_b = win_b as usize;

        assert!(ensure_attached(win_a));
        assert!(ensure_attached(win_b));
        // Idempotent second call for already-tracked windows.
        assert!(ensure_attached(win_a));
        assert!(ensure_attached(win_b));
        ATTACHED_HWNDS.with(|set| {
            let borrowed = set.borrow();
            assert!(borrowed.contains(&key_a));
            assert!(borrowed.contains(&key_b));
        });

        // Destroying win_a removes only win_a; win_b remains guarded.
        unsafe { DestroyWindow(win_a) };
        ATTACHED_HWNDS.with(|set| {
            let borrowed = set.borrow();
            assert!(!borrowed.contains(&key_a));
            assert!(borrowed.contains(&key_b));
        });

        // Destroying win_b removes win_b as well.
        unsafe { DestroyWindow(win_b) };
        ATTACHED_HWNDS.with(|set| {
            assert!(!set.borrow().contains(&key_b));
        });
    }
}
