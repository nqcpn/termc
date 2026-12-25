//! Win32 Z-order and screen-space cursor hit-testing for cross-window tab drops.
//!
//! Uses `GetCursorPos`, `GetTopWindow` / `GetWindow(GW_HWNDNEXT)`, `GetWindowRect`,
//! `GetClientRect`, and `GetDpiForWindow` so dragging a tab across monitors (including
//! mixed-DPI setups) accurately finds the topmost unoccluded Termc window's titlebar
//! without ever merging through an occluding foreign application window.

#![cfg(windows)]

use cpui::{Rect, Window};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GW_HWNDNEXT, GWL_EXSTYLE, GetClientRect, GetCursorPos, GetTopWindow, GetWindow, GetWindowLongW,
    GetWindowRect, IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

use crate::tabs::TabId;
use crate::ui::titlebar::drag::{
    CrossWindowDropTarget, TabStripDropZone, WindowDropCandidate, hit_test_window_tab_strip_drop,
};

/// A tracked Termc window with its native Win32 HWND, local tab rects, and active drop zone.
pub(crate) struct NativeWindowEntry<'a> {
    pub window: Window,
    pub hwnd: usize,
    pub fallback_scale: f32,
    pub tab_rects: &'a [(TabId, Rect)],
    pub drop_zone: TabStripDropZone,
}

/// Query the live OS cursor position and walk top-level Win32 windows in Z-order
/// to find whether the cursor is currently over another unoccluded Termc window's
/// titlebar drop zone.
///
/// Returns `None` if Win32 cursor query fails, if the topmost visible window under
/// the cursor is `source_window` or a non-Termc application, or if the cursor is
/// below the target window's titlebar drop band.
pub(crate) fn hit_test_native_cross_window_target(
    source_window: Window,
    entries: &[NativeWindowEntry<'_>],
) -> Option<CrossWindowDropTarget> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: valid out parameter for Win32 cursor position.
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        return None;
    }

    let topmost = topmost_visible_window_at(pt.x, pt.y)?;
    let entry = entries
        .iter()
        .find(|e| e.hwnd != 0 && e.hwnd == topmost as usize)?;
    if entry.window == source_window {
        return None;
    }

    let bounds = physical_client_bounds(topmost)?;
    let scale = window_scale(topmost, entry.fallback_scale);
    let candidate = WindowDropCandidate {
        window: entry.window,
        bounds,
        scale,
        tab_rects: entry.tab_rects.to_vec(),
        drop_zone: entry.drop_zone,
        z_order: 0,
    };
    hit_test_window_tab_strip_drop((pt.x as f32, pt.y as f32), &candidate)
}

fn topmost_visible_window_at(x: i32, y: i32) -> Option<HWND> {
    // SAFETY: `GetTopWindow(null)` returns the highest Z-order top-level window.
    let mut hwnd = unsafe { GetTopWindow(std::ptr::null_mut()) };
    while !hwnd.is_null() {
        // SAFETY: querying styles and visibility of a live top-level HWND.
        let visible = unsafe { IsWindowVisible(hwnd) != 0 };
        let iconic = unsafe { IsIconic(hwnd) != 0 };
        if visible && !iconic {
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            let skip = ex_style & (WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW) != 0;
            if !skip {
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                if unsafe { GetWindowRect(hwnd, &mut rect) != 0 }
                    && rect.right > rect.left
                    && rect.bottom > rect.top
                    && x >= rect.left
                    && x < rect.right
                    && y >= rect.top
                    && y < rect.bottom
                {
                    return Some(hwnd);
                }
            }
        }
        // SAFETY: advances to the next window in Z-order.
        hwnd = unsafe { GetWindow(hwnd, GW_HWNDNEXT) };
    }
    None
}

/// Compute the physical screen-pixel bounds of `hwnd`'s client area.
///
/// For frameless Termc windows (`decorations(false)`), the top edge of the
/// client area aligns with `window_rect.top`, while horizontal sizing borders
/// are symmetric on the left and right edges.
fn physical_client_bounds(hwnd: HWND) -> Option<Rect> {
    let mut win_rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut client_rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: valid out parameters for a live HWND.
    if unsafe { GetWindowRect(hwnd, &mut win_rect) } == 0
        || unsafe { GetClientRect(hwnd, &mut client_rect) } == 0
    {
        return None;
    }
    let win_w = win_rect.right - win_rect.left;
    let client_w = client_rect.right - client_rect.left;
    let client_h = client_rect.bottom - client_rect.top;
    if client_w <= 0 || client_h <= 0 {
        return None;
    }
    let border_x = ((win_w - client_w) / 2).max(0);
    Some(Rect::new(
        (win_rect.left + border_x) as f32,
        win_rect.top as f32,
        client_w as f32,
        client_h as f32,
    ))
}

fn window_scale(hwnd: HWND, fallback: f32) -> f32 {
    // SAFETY: queries DPI for a live HWND.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi > 0 {
        dpi as f32 / 96.0
    } else if fallback > 0.0 {
        fallback
    } else {
        1.0
    }
}
