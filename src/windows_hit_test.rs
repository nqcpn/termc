//! Win32 Z-order, full-window hover detection, non-activating window raise, and
//! screen-space cursor hit-testing for cross-window tab drags and drops.
//!
//! Uses `GetCursorPos`, `GetTopWindow` / `GetWindow(GW_HWNDNEXT)`, `DwmGetWindowAttribute`
//! (`DWMWA_CLOAKED` / `DWMWA_EXTENDED_FRAME_BOUNDS`), `ClientToScreen`, `GetClientRect`,
//! `GetWindowRect`, `GetDpiForWindow`, and `SetWindowPos(..., HWND_TOP, ..., SWP_NOACTIVATE)`
//! so dragging a tab across monitors (including mixed-DPI and maximized frameless setups)
//! smoothly raises whichever open Termc window the cursor hovers over (full window rect, not
//! just the narrow titlebar strip) without stealing keyboard focus or breaking mouse pointer
//! capture, while never reaching through an occluding foreign application window or getting
//! blocked by invisible DWM-cloaked UWP/virtual-desktop windows.

#![cfg(windows)]

use cpui::{Rect, Window};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GW_HWNDNEXT, GWL_EXSTYLE, GetClientRect, GetCursorPos, GetTopWindow, GetWindow, GetWindowLongW,
    GetWindowRect, HWND_TOP, IsIconic, IsWindow, IsWindowVisible, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetWindowPos, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

use crate::tabs::{TabGroupId, TabId};
use crate::ui::titlebar::drag::{
    CrossWindowDropTarget, TabStripDropZone, WindowDropCandidate, hit_test_window_tab_strip_drop,
    rect_contains_half_open,
};

/// A tracked Termc window with its native Win32 HWND, local tab & group rects,
/// tab group memberships, and active drop zone.
pub(crate) struct NativeWindowEntry<'a> {
    pub window: Window,
    pub hwnd: usize,
    pub fallback_scale: f32,
    pub tab_rects: &'a [(TabId, Rect)],
    pub group_rects: &'a [(TabGroupId, Rect)],
    pub tab_groups: Vec<(TabId, TabGroupId)>,
    pub drop_zone: TabStripDropZone,
}

/// Combined native Win32 drag hit-test result for the live screen cursor position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NativeDragHitTest {
    /// Live OS cursor position in physical screen coordinates.
    pub cursor_screen: (f32, f32),
    /// Topmost unoccluded open Termc window whose full visible window rect contains
    /// `cursor_screen` (including `source_window` itself). Returns `None` when the
    /// cursor is over empty desktop or an occluding foreign application window.
    pub hovered_window: Option<Window>,
    /// Cross-window tab-strip drop target if `hovered_window` is another Termc window
    /// and `cursor_screen` lies inside its active tab-strip drop zone.
    pub drop_target: Option<CrossWindowDropTarget>,
}

/// Screen-space rectangle for one visible top-level window in front-to-back Z-order
/// (used by the pure-Rust Z-order resolution core and unit tests).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ZOrderWindowRect {
    pub hwnd: usize,
    pub rect: Rect,
}

/// Resolve the topmost visible window in `windows_front_to_back` containing `cursor`,
/// returning the matching Termc entry index and its rect only when that topmost window
/// belongs to `entries` (returning `None` if occluded by a foreign window or desktop).
#[cfg(test)]
pub(crate) fn resolve_topmost_termc_entry(
    cursor: (f32, f32),
    windows_front_to_back: impl IntoIterator<Item = ZOrderWindowRect>,
    entries: &[NativeWindowEntry<'_>],
) -> Option<(usize, Rect)> {
    let topmost = windows_front_to_back
        .into_iter()
        .find(|w| rect_contains_half_open(w.rect, cursor.0, cursor.1))?;
    if topmost.hwnd == 0 {
        return None;
    }
    let idx = entries
        .iter()
        .position(|e| e.hwnd != 0 && e.hwnd == topmost.hwnd)?;
    Some((idx, topmost.rect))
}

/// Query the live OS cursor position and walk top-level Win32 windows in Z-order
/// to resolve both:
/// 1. Which open Termc window (full window rect, including `source_window`) is
///    currently topmost under the cursor (for hover-to-raise), and
/// 2. Whether the cursor is also inside another Termc window's active tab-strip
///    drop zone (for cross-window merge highlighting & drop).
///
/// Returns `None` only if `GetCursorPos` fails.
pub(crate) fn hit_test_native_drag(
    source_window: Window,
    entries: &[NativeWindowEntry<'_>],
) -> Option<NativeDragHitTest> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: valid out parameter for Win32 cursor position.
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        return None;
    }
    let cursor_screen = (pt.x as f32, pt.y as f32);

    let Some((topmost_hwnd, topmost_rect)) = topmost_visible_window_at(pt.x, pt.y, entries) else {
        return Some(NativeDragHitTest {
            cursor_screen,
            hovered_window: None,
            drop_target: None,
        });
    };

    let Some(entry) = entries
        .iter()
        .find(|e| e.hwnd != 0 && e.hwnd == topmost_hwnd as usize)
    else {
        return Some(NativeDragHitTest {
            cursor_screen,
            hovered_window: None,
            drop_target: None,
        });
    };

    let hovered_window = Some(entry.window);
    let drop_target = if entry.window == source_window {
        None
    } else {
        // `topmost_rect` was already resolved via `physical_client_bounds` (with
        // `physical_window_rect` fallback) for tracked Termc windows in
        // `topmost_visible_window_at`, so reuse it directly without a second syscall.
        let scale = window_scale(topmost_hwnd, entry.fallback_scale);
        let candidate = WindowDropCandidate {
            window: entry.window,
            bounds: topmost_rect,
            scale,
            tab_rects: entry.tab_rects.to_vec(),
            group_rects: entry.group_rects.to_vec(),
            tab_groups: entry.tab_groups.clone(),
            drop_zone: entry.drop_zone,
            z_order: 0,
        };
        hit_test_window_tab_strip_drop(cursor_screen, &candidate)
    };

    Some(NativeDragHitTest {
        cursor_screen,
        hovered_window,
        drop_target,
    })
}

/// Raise `hwnd` to the top of the non-topmost Win32 Z-order WITHOUT activating it,
/// stealing keyboard focus, or breaking Win32 mouse pointer capture on the drag
/// source window.
///
/// Uses `SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)`
/// (never `SetForegroundWindow`). Returns `true` if the window was raised.
pub(crate) fn raise_window_no_activate(hwnd: usize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let hwnd = hwnd as HWND;
    // SAFETY: verifies `hwnd` still refers to a live, visible, non-minimized window.
    if unsafe { IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 } {
        return false;
    }
    // SAFETY: `SetWindowPos` with `HWND_TOP` and `SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE`
    // raises `hwnd` in Z-order without activating it or disturbing active pointer capture.
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        ) != 0
    }
}

/// Return `true` when a top-level Win32 window should be ignored during Z-order
/// hit-testing (invisible, minimized, DWM-cloaked UWP/other-desktop window, or
/// click-through/tool window).
fn should_skip_top_level_window(visible: bool, iconic: bool, ex_style: u32, cloaked: bool) -> bool {
    !visible || iconic || cloaked || (ex_style & (WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW) != 0)
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    // SAFETY: queries `DWMWA_CLOAKED` into a valid `u32` out buffer.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr >= 0 && cloaked != 0
}

fn rect_from_win32_rect(rect: RECT) -> Option<Rect> {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(Rect::new(
        rect.left as f32,
        rect.top as f32,
        w as f32,
        h as f32,
    ))
}

fn client_rect_from_origin(origin: POINT, client_rect: RECT) -> Option<Rect> {
    let client_w = client_rect.right - client_rect.left;
    let client_h = client_rect.bottom - client_rect.top;
    if client_w <= 0 || client_h <= 0 {
        return None;
    }
    Some(Rect::new(
        (origin.x + client_rect.left) as f32,
        (origin.y + client_rect.top) as f32,
        client_w as f32,
        client_h as f32,
    ))
}

fn topmost_visible_window_at(
    x: i32,
    y: i32,
    entries: &[NativeWindowEntry<'_>],
) -> Option<(HWND, Rect)> {
    let xf = x as f32;
    let yf = y as f32;
    // SAFETY: `GetTopWindow(null)` returns the highest Z-order top-level window.
    let mut hwnd = unsafe { GetTopWindow(std::ptr::null_mut()) };
    while !hwnd.is_null() {
        // SAFETY: querying styles and visibility of a live top-level HWND.
        let visible = unsafe { IsWindowVisible(hwnd) != 0 };
        let iconic = unsafe { IsIconic(hwnd) != 0 };
        if visible && !iconic {
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            let cloaked =
                (ex_style & (WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW) == 0) && is_window_cloaked(hwnd);
            if !should_skip_top_level_window(visible, iconic, ex_style, cloaked) {
                // For tracked frameless Termc windows (`decorations(false)`), test the
                // exact visible client bounds (`ClientToScreen` + `GetClientRect`) rather
                // than `GetWindowRect` so invisible DWM resize borders never shift maximized
                // coordinates or occlude adjacent snapped Termc windows. For foreign windows,
                // prefer `DWMWA_EXTENDED_FRAME_BOUNDS` to exclude invisible ~7px shadow borders.
                let is_termc = entries
                    .iter()
                    .any(|e| e.hwnd != 0 && e.hwnd == hwnd as usize);
                let rect = if is_termc {
                    physical_client_bounds(hwnd).or_else(|| physical_window_rect(hwnd))
                } else {
                    physical_foreign_window_rect(hwnd)
                };
                if let Some(rect) = rect
                    && rect_contains_half_open(rect, xf, yf)
                {
                    return Some((hwnd, rect));
                }
            }
        }
        // SAFETY: advances to the next window in Z-order.
        hwnd = unsafe { GetWindow(hwnd, GW_HWNDNEXT) };
    }
    None
}

fn physical_foreign_window_rect(hwnd: HWND) -> Option<Rect> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: queries `DWMWA_EXTENDED_FRAME_BOUNDS` into a valid `RECT` out buffer.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut rect as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if hr >= 0
        && let Some(bounds) = rect_from_win32_rect(rect)
    {
        return Some(bounds);
    }
    physical_window_rect(hwnd)
}

fn physical_window_rect(hwnd: HWND) -> Option<Rect> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: valid out parameter for a live HWND.
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return None;
    }
    rect_from_win32_rect(rect)
}

/// Compute the physical screen-pixel bounds of `hwnd`'s client area using
/// Win32 `GetClientRect` + `ClientToScreen(hwnd, (0, 0))` so maximized
/// frameless windows (whose `WM_NCCALCSIZE` insets the top border below
/// `GetWindowRect().top`) report exact client coordinates without intruding
/// onto an upper monitor.
fn physical_client_bounds(hwnd: HWND) -> Option<Rect> {
    let mut client_rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut origin = POINT { x: 0, y: 0 };
    // SAFETY: valid out parameters for a live HWND.
    if unsafe { GetClientRect(hwnd, &mut client_rect) } == 0
        || unsafe { ClientToScreen(hwnd, &mut origin) } == 0
    {
        return None;
    }
    client_rect_from_origin(origin, client_rect)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(window: Window, hwnd: usize) -> NativeWindowEntry<'static> {
        NativeWindowEntry {
            window,
            hwnd,
            fallback_scale: 1.0,
            tab_rects: &[],
            group_rects: &[],
            tab_groups: Vec::new(),
            drop_zone: TabStripDropZone::HorizontalTitlebar,
        }
    }

    #[test]
    fn z_order_full_window_hit_test_respects_front_to_back_and_foreign_occlusion() {
        let win_a = Window::MAIN;
        let win_b = Window::named(("termc-window", 2u64));
        let entries = [make_entry(win_a, 0x1001), make_entry(win_b, 0x2002)];

        // Z-order from front to back: foreign app (0x9999), win_a (0x1001), win_b (0x2002).
        let stack = [
            ZOrderWindowRect {
                hwnd: 0x9999,
                rect: Rect::new(200.0, 200.0, 300.0, 300.0),
            },
            ZOrderWindowRect {
                hwnd: 0x1001,
                rect: Rect::new(0.0, 0.0, 800.0, 600.0),
            },
            ZOrderWindowRect {
                hwnd: 0x2002,
                rect: Rect::new(500.0, 0.0, 800.0, 600.0),
            },
        ];

        // Over foreign window occluding win_a -> None (must not reach through foreign app).
        assert_eq!(
            resolve_topmost_termc_entry((250.0, 250.0), stack, &entries),
            None
        );

        // Over win_a's body (below titlebar, outside foreign window) -> hits win_a!
        let (idx, rect) =
            resolve_topmost_termc_entry((100.0, 450.0), stack, &entries).expect("win_a");
        assert_eq!(entries[idx].window, win_a);
        assert_eq!(rect, Rect::new(0.0, 0.0, 800.0, 600.0));

        // Over overlap of win_a and win_b -> frontmost win_a wins.
        let (idx, _) =
            resolve_topmost_termc_entry((650.0, 400.0), stack, &entries).expect("win_a front");
        assert_eq!(entries[idx].window, win_a);

        // Over exposed body of win_b (far below titlebar, y=500) -> hits win_b!
        let (idx, _) =
            resolve_topmost_termc_entry((950.0, 500.0), stack, &entries).expect("win_b body");
        assert_eq!(entries[idx].window, win_b);

        // Shared seam boundary x=800 uses half-open [0, 800) vs [800, 1600): exact handoff.
        let snapped = [
            ZOrderWindowRect {
                hwnd: 0x1001,
                rect: Rect::new(0.0, 0.0, 800.0, 600.0),
            },
            ZOrderWindowRect {
                hwnd: 0x2002,
                rect: Rect::new(800.0, 0.0, 800.0, 600.0),
            },
        ];
        assert_eq!(
            resolve_topmost_termc_entry((799.0, 300.0), snapped, &entries).map(|(i, _)| i),
            Some(0)
        );
        assert_eq!(
            resolve_topmost_termc_entry((800.0, 300.0), snapped, &entries).map(|(i, _)| i),
            Some(1)
        );

        // Empty desktop -> None.
        assert_eq!(
            resolve_topmost_termc_entry((2000.0, 100.0), stack, &entries),
            None
        );
    }

    #[test]
    fn z_order_full_window_hit_test_switches_across_three_windows_and_skips_degenerate_rects() {
        let win_a = Window::MAIN;
        let win_b = Window::named(("termc-window", 2u64));
        let win_c = Window::named(("termc-window", 3u64));
        let entries = [
            make_entry(win_a, 0x1001),
            make_entry(win_b, 0x2002),
            make_entry(win_c, 0x3003),
        ];

        let valid_stack = [
            // Degenerate zero-width and zero-height rects must be skipped.
            ZOrderWindowRect {
                hwnd: 0x9999,
                rect: Rect::new(0.0, 0.0, 0.0, 500.0),
            },
            ZOrderWindowRect {
                hwnd: 0x9998,
                rect: Rect::new(0.0, 0.0, 500.0, 0.0),
            },
            ZOrderWindowRect {
                hwnd: 0x3003,
                rect: Rect::new(900.0, 100.0, 700.0, 500.0),
            },
            ZOrderWindowRect {
                hwnd: 0x2002,
                rect: Rect::new(400.0, 50.0, 700.0, 500.0),
            },
            ZOrderWindowRect {
                hwnd: 0x1001,
                rect: Rect::new(0.0, 0.0, 700.0, 500.0),
            },
        ];

        // Topmost win_c wins in overlap with win_b (x=950, y=300).
        assert_eq!(
            resolve_topmost_termc_entry((950.0, 300.0), valid_stack, &entries)
                .map(|(i, _)| entries[i].window),
            Some(win_c)
        );
        // win_b wins in overlap with win_a (x=500, y=300).
        assert_eq!(
            resolve_topmost_termc_entry((500.0, 300.0), valid_stack, &entries)
                .map(|(i, _)| entries[i].window),
            Some(win_b)
        );
        // Exposed part of win_a (x=100, y=450) hits win_a.
        assert_eq!(
            resolve_topmost_termc_entry((100.0, 450.0), valid_stack, &entries)
                .map(|(i, _)| entries[i].window),
            Some(win_a)
        );
    }

    #[test]
    fn raise_window_no_activate_rejects_null_hwnd_safely() {
        assert!(!raise_window_no_activate(0));
    }

    #[test]
    fn client_rect_from_origin_handles_maximized_frameless_window_without_upper_monitor_intrusion()
    {
        // Maximized frameless window on a lower monitor (y = 1080..2120):
        // Win32 `GetWindowRect` would report top = 1072 (-8px border intruding onto the
        // upper monitor), whereas `ClientToScreen(hwnd, (0, 0))` reports (0, 1080) and
        // `GetClientRect` reports (0, 0, 1920, 1040).
        let origin = POINT { x: 0, y: 1080 };
        let client_rect = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let bounds = client_rect_from_origin(origin, client_rect).expect("valid bounds");
        assert_eq!(bounds, Rect::new(0.0, 1080.0, 1920.0, 1040.0));
        // Point on the upper monitor (inside the invisible 8px top resize border) must NOT hit.
        assert!(!rect_contains_half_open(bounds, 500.0, 1075.0));
        // Exact top edge and bottom pixel of the client area DO hit.
        assert!(rect_contains_half_open(bounds, 500.0, 1080.0));
        assert!(rect_contains_half_open(bounds, 500.0, 2119.0));
        assert!(!rect_contains_half_open(bounds, 500.0, 2120.0));

        // Degenerate zero-size client rects are rejected.
        assert_eq!(
            client_rect_from_origin(
                origin,
                RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 1040,
                }
            ),
            None
        );
        assert_eq!(physical_client_bounds(std::ptr::null_mut()), None);
    }

    #[test]
    fn should_skip_top_level_window_filters_dwm_cloaked_and_extended_styles() {
        // Normal visible, unminimized, uncloaked top-level window is considered.
        assert!(!should_skip_top_level_window(true, false, 0, false));
        // DWM-cloaked UWP / other-virtual-desktop window MUST be skipped even when
        // `IsWindowVisible == TRUE`, `IsIconic == FALSE`, and ex_style == 0.
        assert!(should_skip_top_level_window(true, false, 0, true));
        // Invisible, minimized, transparent, and tool windows are skipped.
        assert!(should_skip_top_level_window(false, false, 0, false));
        assert!(should_skip_top_level_window(true, true, 0, false));
        assert!(should_skip_top_level_window(
            true,
            false,
            WS_EX_TRANSPARENT,
            false
        ));
        assert!(should_skip_top_level_window(
            true,
            false,
            WS_EX_TOOLWINDOW,
            false
        ));
        // Null HWND query never reports cloaked.
        assert!(!is_window_cloaked(std::ptr::null_mut()));
        // Valid vs degenerate Win32 RECT conversion (used for DWMWA_EXTENDED_FRAME_BOUNDS).
        assert_eq!(
            rect_from_win32_rect(RECT {
                left: 800,
                top: 0,
                right: 1600,
                bottom: 900,
            }),
            Some(Rect::new(800.0, 0.0, 800.0, 900.0))
        );
        assert_eq!(
            rect_from_win32_rect(RECT {
                left: 100,
                top: 100,
                right: 100,
                bottom: 500,
            }),
            None
        );
    }
}
