//! Win32 Z-order, full-window hover detection, non-activating window raise, and
//! screen-space cursor hit-testing for cross-window tab drags and drops.
//!
//! Uses `GetCursorPos`, `GetTopWindow` / `GetWindow(GW_HWNDNEXT)`, `GetWindowRect`,
//! `GetClientRect`, `GetDpiForWindow`, and `SetWindowPos(..., HWND_TOP, ..., SWP_NOACTIVATE)`
//! so dragging a tab across monitors (including mixed-DPI setups) smoothly raises
//! whichever open Termc window the cursor hovers over (full window rect, not just
//! the narrow titlebar strip) without stealing keyboard focus or breaking mouse
//! pointer capture, while never reaching through an occluding foreign application window.

#![cfg(windows)]

use cpui::{Rect, Window};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GW_HWNDNEXT, GWL_EXSTYLE, GetClientRect, GetCursorPos, GetTopWindow, GetWindow, GetWindowLongW,
    GetWindowRect, HWND_TOP, IsIconic, IsWindow, IsWindowVisible, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetWindowPos, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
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

/// Half-open screen-pixel containment check matching Win32 `RECT` semantics
/// (`left <= x < right && top <= y < bottom`) so adjacent snapped windows never
/// double-match on their shared seam pixel.
pub(crate) fn rect_contains_half_open(rect: Rect, x: f32, y: f32) -> bool {
    rect.w > 0.0
        && rect.h > 0.0
        && x >= rect.x
        && x < rect.x + rect.w
        && y >= rect.y
        && y < rect.y + rect.h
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
        let bounds = physical_client_bounds(topmost_hwnd).unwrap_or(topmost_rect);
        let scale = window_scale(topmost_hwnd, entry.fallback_scale);
        let candidate = WindowDropCandidate {
            window: entry.window,
            bounds,
            scale,
            tab_rects: entry.tab_rects.to_vec(),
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
            let skip = ex_style & (WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW) != 0;
            if !skip {
                // For tracked frameless Termc windows (`decorations(false)`), test the
                // visible client bounds rather than `GetWindowRect` so the invisible ~7px
                // DWM resize border never occludes an adjacent snapped Termc window.
                let is_termc = entries
                    .iter()
                    .any(|e| e.hwnd != 0 && e.hwnd == hwnd as usize);
                let rect = if is_termc {
                    physical_client_bounds(hwnd).or_else(|| physical_window_rect(hwnd))
                } else {
                    physical_window_rect(hwnd)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(window: Window, hwnd: usize) -> NativeWindowEntry<'static> {
        NativeWindowEntry {
            window,
            hwnd,
            fallback_scale: 1.0,
            tab_rects: &[],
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
}
