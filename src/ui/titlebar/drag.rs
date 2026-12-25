//! Pure drag-threshold, horizontal reorder slot, cross-window merge hit-testing,
//! and detached/moved window placement logic for Chrome-like bidirectional tab
//! tear-off and re-docking.

use cpui::{Rect, Window};

use crate::tabs::{TabColor, TabId};

use super::{BRAND_WIDTH, TITLEBAR_HEIGHT};

/// Vertical distance below the bottom of the titlebar (`TITLEBAR_HEIGHT`)
/// required to switch from in-bar tab reordering to detaching into a new window.
///
/// Gives ~1 titlebar height of vertical forgiveness so fast horizontal tab
/// reordering never accidentally detaches a tab.
pub const DETACH_DOWN_THRESHOLD: f32 = 40.0;

/// Upward distance past the top edge of the window (`y < 0`) required to detach.
/// Prevents accidental detach when dragging horizontally near the top edge.
pub const DETACH_UP_THRESHOLD: f32 = 24.0;

/// Horizontal distance past the left or right edge of the window required to detach.
pub const DETACH_SIDE_THRESHOLD: f32 = 24.0;

/// Vertical hit-test height from the top of another Termc window's client area
/// that accepts cross-window tab drops (titlebar height + forgiving bottom band).
pub const TARGET_TITLEBAR_DROP_HEIGHT: f32 = TITLEBAR_HEIGHT + 16.0;

/// Default cascade offset when detaching via the "Move to New Window" menu item.
const CASCADE_OFFSET: f32 = 32.0;

/// Approximate horizontal offset from a new window's left edge to the center of
/// its first tab pill, used to anchor a drag-detached window under the cursor.
const DETACH_CURSOR_ANCHOR_X: f32 = BRAND_WIDTH + 64.0;

/// Payload carried by CPUI's drag system while a tab is being dragged.
#[derive(Debug, Clone, PartialEq)]
pub struct TabDragPayload {
    pub tab_id: TabId,
    pub title: String,
    pub color: Option<TabColor>,
    /// Pointer offset relative to the source window's top-left corner when the
    /// drag started, used to smoothly anchor a moved single-tab window.
    pub grab_offset: (f32, f32),
}

/// Which edge of a tab pill should display a vertical reorder/merge insertion bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertEdge {
    Left,
    Right,
}

/// Snapshot of an open Termc window used for pure-Rust cross-window drop hit-testing.
#[derive(Debug, Clone)]
pub struct WindowDropCandidate {
    pub window: Window,
    /// Window client bounds in the query coordinate space (logical screen pixels
    /// offscreen/non-Windows, or physical screen pixels when queried via Win32).
    pub bounds: Rect,
    /// Scale factor converting from `tab_rects` logical coordinates to `bounds`
    /// coordinates (`1.0` for logical screen space; DPI scale for Win32 physical space).
    pub scale: f32,
    /// Laid-out tab pill rectangles in this window's local logical coordinates.
    pub tab_rects: Vec<(TabId, Rect)>,
    /// Higher value means closer to the front in Z-order (used when no OS Z-order
    /// list is available, e.g. offscreen tests and non-Windows hosts).
    pub z_order: u64,
}

/// Live cross-window drop target when dragging a tab over another window's titlebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossWindowDropTarget {
    pub target_window: Window,
    /// Insertion index (`0..=target_tab_count`) where the dragged tab will land.
    pub insert_slot: usize,
}

/// Resolved action when a dragged tab is released.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TabDropOutcome {
    /// Reorder the dragged tab from `from` to `to` within the current window.
    Reorder {
        tab_id: TabId,
        from: usize,
        to: usize,
    },
    /// Merge the live tab into another existing Termc window at `insert_slot`.
    MergeIntoWindow {
        tab_id: TabId,
        target_window: Window,
        insert_slot: usize,
    },
    /// Tear the dragged tab off into a new independent window.
    Detach {
        tab_id: TabId,
        drop_pointer: Option<(f32, f32)>,
    },
    /// Move the single-tab source window to a new screen position instead of
    /// duplicating it when dropped outside any other Termc window's tab strip.
    MoveWindow {
        drop_pointer: Option<(f32, f32)>,
        grab_offset: (f32, f32),
    },
    /// Drag ended back at the tab's original slot or cannot act.
    NoOp,
}

/// Returns whether releasing a dragged tab at `pointer` should detach it into a
/// new window rather than reordering it within the titlebar.
///
/// Always returns `false` when `tab_count <= 1` so the last tab of a window can
/// never be torn out into a duplicate window.
pub fn should_detach_tab(
    pointer: Option<(f32, f32)>,
    window_size: (f32, f32),
    outside_window: bool,
    tab_count: usize,
) -> bool {
    if tab_count <= 1 {
        return false;
    }
    let Some((px, py)) = pointer else {
        return outside_window;
    };
    let (win_w, _win_h) = window_size;
    !(-DETACH_UP_THRESHOLD..=TITLEBAR_HEIGHT + DETACH_DOWN_THRESHOLD).contains(&py)
        || !(-DETACH_SIDE_THRESHOLD..=win_w + DETACH_SIDE_THRESHOLD).contains(&px)
}

/// Compute the insertion gap index (`0..=tab_rects.len()`) for a horizontal
/// drag at `pointer_x`, comparing against each tab pill's horizontal midpoint.
pub fn compute_insert_slot(pointer_x: f32, tab_rects: &[(TabId, Rect)]) -> usize {
    tab_rects
        .iter()
        .filter(|(_, rect)| pointer_x >= rect.x + rect.w * 0.5)
        .count()
}

/// Convert a visual `insert_slot` (`0..=tab_count`) for a tab originally at
/// `from` into the destination index for `TabManager::move_tab(from, to)`.
///
/// Returns `None` when dropping at `insert_slot` would leave the tab in place
/// (`insert_slot == from` or `insert_slot == from + 1`).
pub fn slot_to_move_index(from: usize, insert_slot: usize, tab_count: usize) -> Option<usize> {
    if from >= tab_count || tab_count <= 1 {
        return None;
    }
    let slot = insert_slot.min(tab_count);
    if slot == from || slot == from + 1 {
        return None;
    }
    let to = if slot > from { slot - 1 } else { slot };
    Some(to.min(tab_count - 1))
}

/// Determine whether a tab pill at `index` should render a left or right
/// insertion bar for an in-window reorder drag of `from` targeting `insert_slot`.
pub fn pill_insert_edge(
    index: usize,
    from: usize,
    insert_slot: usize,
    tab_count: usize,
) -> Option<InsertEdge> {
    slot_to_move_index(from, insert_slot, tab_count)?;
    incoming_pill_insert_edge(index, insert_slot, tab_count)
}

/// Determine whether a tab pill at `index` in a target window should render a
/// left or right insertion bar for an incoming cross-window tab drop at `insert_slot`.
pub fn incoming_pill_insert_edge(
    index: usize,
    insert_slot: usize,
    tab_count: usize,
) -> Option<InsertEdge> {
    if tab_count == 0 {
        return None;
    }
    let slot = insert_slot.min(tab_count);
    if slot == index {
        Some(InsertEdge::Left)
    } else if slot == tab_count && index + 1 == tab_count {
        Some(InsertEdge::Right)
    } else {
        None
    }
}

/// Test whether `cursor` (in `candidate.bounds` coordinate space) falls inside
/// `candidate`'s titlebar tab-strip drop zone, returning the computed insertion
/// slot in `0..=candidate.tab_rects.len()`.
pub fn hit_test_window_titlebar_drop(
    cursor: (f32, f32),
    candidate: &WindowDropCandidate,
) -> Option<CrossWindowDropTarget> {
    let (cx, cy) = cursor;
    let b = candidate.bounds;
    if b.w <= 0.0 || b.h <= 0.0 || !b.contains(cx, cy) {
        return None;
    }
    let scale = if candidate.scale > 0.0 {
        candidate.scale
    } else {
        1.0
    };
    let local_x = (cx - b.x) / scale;
    let local_y = (cy - b.y) / scale;
    if !(0.0..=TARGET_TITLEBAR_DROP_HEIGHT).contains(&local_y) {
        return None;
    }
    let insert_slot = compute_insert_slot(local_x, &candidate.tab_rects);
    Some(CrossWindowDropTarget {
        target_window: candidate.window,
        insert_slot,
    })
}

/// Pure-Rust Z-order hit-test across open Termc windows in logical screen space.
///
/// The topmost candidate (highest `z_order`) whose client `bounds` contains
/// `cursor_screen` wins:
/// - If that topmost window is `source_window`, returns `None` (the cursor is
///   still on the source window, not an unoccluded target window).
/// - If that topmost window is another Termc window and the cursor lies within
///   its titlebar drop zone, returns `Some(CrossWindowDropTarget)`.
/// - Otherwise returns `None`.
pub fn hit_test_cross_window_target(
    source_window: Window,
    cursor_screen: (f32, f32),
    candidates: &[WindowDropCandidate],
) -> Option<CrossWindowDropTarget> {
    let topmost = candidates
        .iter()
        .filter(|c| {
            c.bounds.w > 0.0
                && c.bounds.h > 0.0
                && c.bounds.contains(cursor_screen.0, cursor_screen.1)
        })
        .max_by_key(|c| c.z_order)?;
    if topmost.window == source_window {
        return None;
    }
    hit_test_window_titlebar_drop(cursor_screen, topmost)
}

/// Resolve a completed tab drag release into `MergeIntoWindow`, `MoveWindow`,
/// `Detach`, `Reorder`, or `NoOp`.
pub fn evaluate_tab_drop(
    payload: &TabDragPayload,
    pointer: Option<(f32, f32)>,
    window_size: (f32, f32),
    outside_window: bool,
    tab_rects: &[(TabId, Rect)],
    cross_window_target: Option<CrossWindowDropTarget>,
) -> TabDropOutcome {
    let tab_id = payload.tab_id;
    let tab_count = tab_rects.len();
    let Some(from) = tab_rects.iter().position(|(id, _)| *id == tab_id) else {
        return TabDropOutcome::NoOp;
    };

    if let Some(target) = cross_window_target {
        return TabDropOutcome::MergeIntoWindow {
            tab_id,
            target_window: target.target_window,
            insert_slot: target.insert_slot,
        };
    }

    if tab_count <= 1 {
        return match pointer {
            Some(pt) => TabDropOutcome::MoveWindow {
                drop_pointer: Some(pt),
                grab_offset: payload.grab_offset,
            },
            None => TabDropOutcome::NoOp,
        };
    }

    if should_detach_tab(pointer, window_size, outside_window, tab_count) {
        return TabDropOutcome::Detach {
            tab_id,
            drop_pointer: pointer,
        };
    }
    let Some((px, _)) = pointer else {
        return TabDropOutcome::NoOp;
    };
    let slot = compute_insert_slot(px, tab_rects);
    match slot_to_move_index(from, slot, tab_count) {
        Some(to) => TabDropOutcome::Reorder { tab_id, from, to },
        None => TabDropOutcome::NoOp,
    }
}

/// Compute the initial logical screen position `(x, y)` for a newly detached
/// window, clamping against available monitor work areas so the titlebar always
/// remains reachable on screen.
///
/// - When `drop_pointer` is `Some((px, py))` (drag tear-off), places the new
///   window so its first tab lands directly beneath the release cursor.
/// - When `drop_pointer` is `None` (context-menu "Move to New Window"), offsets
///   cleanly by `(32, 32)` from the source window.
/// - Returns `None` when `source_pos` is unavailable (caller falls back to
///   centered placement).
pub fn compute_detached_window_position(
    source_pos: Option<(f32, f32)>,
    window_size: (f32, f32),
    drop_pointer: Option<(f32, f32)>,
    monitor_work_areas: &[Rect],
) -> Option<(f32, f32)> {
    let (wx, wy) = source_pos?;
    let (raw_x, raw_y, anchor_x, anchor_y) = match drop_pointer {
        Some((px, py)) => {
            let sx = wx + px;
            let sy = wy + py;
            (
                sx - DETACH_CURSOR_ANCHOR_X,
                sy - TITLEBAR_HEIGHT * 0.5,
                sx,
                sy,
            )
        }
        None => (
            wx + CASCADE_OFFSET,
            wy + CASCADE_OFFSET,
            wx + CASCADE_OFFSET,
            wy + CASCADE_OFFSET,
        ),
    };

    Some(clamp_window_position(
        (raw_x, raw_y),
        (anchor_x, anchor_y),
        window_size,
        drop_pointer.is_some(),
        monitor_work_areas,
    ))
}

/// Compute the new logical screen position `(x, y)` for moving a single-tab
/// window after dragging its sole tab outside any other Termc window's tab strip.
pub fn compute_moved_window_position(
    source_pos: Option<(f32, f32)>,
    window_size: (f32, f32),
    drop_pointer: Option<(f32, f32)>,
    grab_offset: (f32, f32),
    monitor_work_areas: &[Rect],
) -> Option<(f32, f32)> {
    let (wx, wy) = source_pos?;
    let (px, py) = drop_pointer?;
    let sx = wx + px;
    let sy = wy + py;
    let raw_x = sx - grab_offset.0;
    let raw_y = sy - grab_offset.1;
    Some(clamp_window_position(
        (raw_x, raw_y),
        (sx, sy),
        window_size,
        true,
        monitor_work_areas,
    ))
}

fn clamp_window_position(
    (raw_x, raw_y): (f32, f32),
    (anchor_x, anchor_y): (f32, f32),
    (win_w, win_h): (f32, f32),
    drag_placed: bool,
    monitor_work_areas: &[Rect],
) -> (f32, f32) {
    if monitor_work_areas.is_empty() {
        return (raw_x, raw_y);
    }

    // Prefer the monitor whose work area contains the cursor/anchor; otherwise
    // pick the closest monitor work area by clamped distance.
    let area = monitor_work_areas
        .iter()
        .copied()
        .find(|r| r.contains(anchor_x, anchor_y))
        .unwrap_or_else(|| {
            monitor_work_areas
                .iter()
                .copied()
                .min_by(|a, b| {
                    dist_sq_to_rect(*a, anchor_x, anchor_y)
                        .total_cmp(&dist_sq_to_rect(*b, anchor_x, anchor_y))
                })
                .expect("monitor_work_areas is non-empty")
        });

    let max_x = (area.right() - win_w.min(area.w)).max(area.x);
    let max_y = (area.bottom() - win_h.min(area.h).max(TITLEBAR_HEIGHT)).max(area.y);
    let clamped_x = if drag_placed {
        // For drag placement, keep at least 160px of the titlebar visible on
        // screen while honoring the user's horizontal drop position closely.
        let min_visible_x = area.x - (win_w - 160.0).max(0.0);
        let max_visible_x = (area.right() - 160.0).max(area.x);
        raw_x.clamp(min_visible_x, max_visible_x)
    } else {
        raw_x.clamp(area.x, max_x)
    };
    let clamped_y = if drag_placed {
        raw_y.clamp(area.y, (area.bottom() - TITLEBAR_HEIGHT).max(area.y))
    } else {
        raw_y.clamp(area.y, max_y)
    };

    (clamped_x, clamped_y)
}

fn dist_sq_to_rect(r: Rect, x: f32, y: f32) -> f32 {
    let cx = x.clamp(r.x, r.right());
    let cy = y.clamp(r.y, r.bottom());
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tabs() -> Vec<(TabId, Rect)> {
        vec![
            (TabId(0), Rect::new(36.0, 4.0, 190.0, 30.0)), // mid = 131
            (TabId(1), Rect::new(230.0, 4.0, 190.0, 30.0)), // mid = 325
            (TabId(2), Rect::new(424.0, 4.0, 190.0, 30.0)), // mid = 519
        ]
    }

    fn payload(tab_id: TabId) -> TabDragPayload {
        TabDragPayload {
            tab_id,
            title: "Tab".to_string(),
            color: None,
            grab_offset: (100.0, 18.0),
        }
    }

    #[test]
    fn single_tab_never_detaches_regardless_of_pointer_position() {
        let win = (1100.0, 700.0);
        assert!(!should_detach_tab(Some((200.0, 300.0)), win, false, 1));
        assert!(!should_detach_tab(Some((200.0, -100.0)), win, true, 1));
        assert!(!should_detach_tab(None, win, true, 1));
        assert!(!should_detach_tab(Some((500.0, 500.0)), win, false, 0));
    }

    #[test]
    fn drag_within_titlebar_and_vertical_forgiveness_band_does_not_detach() {
        let win = (1100.0, 700.0);
        // Inside titlebar.
        assert!(!should_detach_tab(Some((300.0, 18.0)), win, false, 2));
        // Just below titlebar, within forgiveness threshold (TITLEBAR_HEIGHT + 40 = 78).
        assert!(!should_detach_tab(Some((300.0, 60.0)), win, false, 2));
        assert!(!should_detach_tab(
            Some((300.0, TITLEBAR_HEIGHT + DETACH_DOWN_THRESHOLD)),
            win,
            false,
            2
        ));
        // Slightly past top/left/right edges within forgiveness margin.
        assert!(!should_detach_tab(Some((300.0, -10.0)), win, true, 2));
        assert!(!should_detach_tab(Some((-12.0, 20.0)), win, true, 2));
        assert!(!should_detach_tab(Some((1112.0, 20.0)), win, true, 2));
    }

    #[test]
    fn drag_beyond_vertical_or_outside_thresholds_triggers_detach() {
        let win = (1100.0, 700.0);
        // Pulled downward past threshold.
        assert!(should_detach_tab(
            Some((300.0, TITLEBAR_HEIGHT + DETACH_DOWN_THRESHOLD + 1.0)),
            win,
            false,
            2
        ));
        // Pulled upward past threshold.
        assert!(should_detach_tab(
            Some((300.0, -DETACH_UP_THRESHOLD - 1.0)),
            win,
            true,
            2
        ));
        // Pulled horizontally past left or right window edge.
        assert!(should_detach_tab(
            Some((-DETACH_SIDE_THRESHOLD - 1.0, 18.0)),
            win,
            true,
            2
        ));
        assert!(should_detach_tab(
            Some((win.0 + DETACH_SIDE_THRESHOLD + 1.0, 18.0)),
            win,
            true,
            2
        ));
        // Pointer completely lost outside window.
        assert!(should_detach_tab(None, win, true, 2));
        assert!(!should_detach_tab(None, win, false, 2));
    }

    #[test]
    fn insert_slot_and_move_index_cover_all_reorder_directions() {
        let tabs = sample_tabs();
        assert_eq!(compute_insert_slot(50.0, &tabs), 0);
        assert_eq!(compute_insert_slot(200.0, &tabs), 1);
        assert_eq!(compute_insert_slot(350.0, &tabs), 2);
        assert_eq!(compute_insert_slot(600.0, &tabs), 3);

        // Dragging tab 0: slots 0 and 1 are no-ops; slot 2 -> index 1; slot 3 -> index 2.
        assert_eq!(slot_to_move_index(0, 0, 3), None);
        assert_eq!(slot_to_move_index(0, 1, 3), None);
        assert_eq!(slot_to_move_index(0, 2, 3), Some(1));
        assert_eq!(slot_to_move_index(0, 3, 3), Some(2));

        // Dragging tab 2: slots 2 and 3 are no-ops; slot 1 -> index 1; slot 0 -> index 0.
        assert_eq!(slot_to_move_index(2, 3, 3), None);
        assert_eq!(slot_to_move_index(2, 2, 3), None);
        assert_eq!(slot_to_move_index(2, 1, 3), Some(1));
        assert_eq!(slot_to_move_index(2, 0, 3), Some(0));

        // Insertion edge indicators match the target gap without shifting layout.
        assert_eq!(pill_insert_edge(0, 2, 0, 3), Some(InsertEdge::Left));
        assert_eq!(pill_insert_edge(2, 0, 3, 3), Some(InsertEdge::Right));
        assert_eq!(pill_insert_edge(2, 0, 2, 3), Some(InsertEdge::Left));
        assert_eq!(pill_insert_edge(1, 0, 1, 3), None);

        // Incoming cross-window insertion edges cover every slot 0..=tab_count.
        assert_eq!(incoming_pill_insert_edge(0, 0, 2), Some(InsertEdge::Left));
        assert_eq!(incoming_pill_insert_edge(1, 1, 2), Some(InsertEdge::Left));
        assert_eq!(incoming_pill_insert_edge(1, 2, 2), Some(InsertEdge::Right));
        assert_eq!(incoming_pill_insert_edge(0, 2, 2), None);
    }

    #[test]
    fn evaluate_tab_drop_dispatches_merge_move_reorder_detach_and_noop() {
        let tabs = sample_tabs();
        let win = (1100.0, 700.0);
        let other = Window::named(("termc-window", 2u64));

        // Cross-window target takes precedence over detach/reorder.
        let target = CrossWindowDropTarget {
            target_window: other,
            insert_slot: 1,
        };
        assert_eq!(
            evaluate_tab_drop(
                &payload(TabId(0)),
                Some((300.0, 200.0)),
                win,
                false,
                &tabs,
                Some(target)
            ),
            TabDropOutcome::MergeIntoWindow {
                tab_id: TabId(0),
                target_window: other,
                insert_slot: 1,
            }
        );

        // Single-tab window dropped outside any other window moves the window instead of detaching.
        let single = vec![(TabId(0), Rect::new(36.0, 4.0, 190.0, 30.0))];
        assert_eq!(
            evaluate_tab_drop(
                &payload(TabId(0)),
                Some((420.0, 210.0)),
                win,
                false,
                &single,
                None
            ),
            TabDropOutcome::MoveWindow {
                drop_pointer: Some((420.0, 210.0)),
                grab_offset: (100.0, 18.0),
            }
        );

        // Reorder tab 0 past tab 2 inside titlebar.
        assert_eq!(
            evaluate_tab_drop(
                &payload(TabId(0)),
                Some((560.0, 20.0)),
                win,
                false,
                &tabs,
                None
            ),
            TabDropOutcome::Reorder {
                tab_id: TabId(0),
                from: 0,
                to: 2,
            }
        );

        // Release tab 0 over its own slot -> NoOp.
        assert_eq!(
            evaluate_tab_drop(
                &payload(TabId(0)),
                Some((150.0, 20.0)),
                win,
                false,
                &tabs,
                None
            ),
            TabDropOutcome::NoOp
        );

        // Release tab 1 pulled down into terminal area -> Detach.
        assert_eq!(
            evaluate_tab_drop(
                &payload(TabId(1)),
                Some((300.0, 140.0)),
                win,
                false,
                &tabs,
                None
            ),
            TabDropOutcome::Detach {
                tab_id: TabId(1),
                drop_pointer: Some((300.0, 140.0)),
            }
        );

        // Release tab 2 outside window -> Detach.
        assert_eq!(
            evaluate_tab_drop(
                &payload(TabId(2)),
                Some((1200.0, 20.0)),
                win,
                true,
                &tabs,
                None
            ),
            TabDropOutcome::Detach {
                tab_id: TabId(2),
                drop_pointer: Some((1200.0, 20.0)),
            }
        );

        // Unknown tab id -> NoOp.
        assert_eq!(
            evaluate_tab_drop(
                &payload(TabId(99)),
                Some((300.0, 200.0)),
                win,
                false,
                &tabs,
                None
            ),
            TabDropOutcome::NoOp
        );
    }

    #[test]
    fn cross_window_hit_test_respects_z_order_titlebar_band_and_dpi_scale() {
        let win_a = Window::MAIN;
        let win_b = Window::named(("termc-window", 1u64));
        let win_c = Window::named(("termc-window", 2u64));

        let candidates = vec![
            WindowDropCandidate {
                window: win_a,
                bounds: Rect::new(0.0, 0.0, 900.0, 600.0),
                scale: 1.0,
                tab_rects: sample_tabs(),
                z_order: 2,
            },
            WindowDropCandidate {
                window: win_b,
                bounds: Rect::new(500.0, 0.0, 900.0, 600.0),
                scale: 1.0,
                tab_rects: sample_tabs(),
                z_order: 1,
            },
            WindowDropCandidate {
                window: win_c,
                bounds: Rect::new(1000.0, 100.0, 900.0, 600.0),
                scale: 1.0,
                tab_rects: sample_tabs(),
                z_order: 3,
            },
        ];

        // Overlap region (x=600, y=20): win_a (source, z=2) is in front of win_b (z=1) -> None.
        assert_eq!(
            hit_test_cross_window_target(win_a, (600.0, 20.0), &candidates),
            None
        );

        // Unoccluded win_b titlebar (x=950, y=20 -> local_x=450, between tab 1 mid=325 and tab 2 mid=519 -> slot 2).
        assert_eq!(
            hit_test_cross_window_target(win_a, (950.0, 20.0), &candidates),
            Some(CrossWindowDropTarget {
                target_window: win_b,
                insert_slot: 2,
            })
        );

        // Below win_b's titlebar drop zone (y=120 -> local_y=120 > TARGET_TITLEBAR_DROP_HEIGHT) -> None.
        assert_eq!(
            hit_test_cross_window_target(win_a, (950.0, 120.0), &candidates),
            None
        );

        // Overlap of win_c (z=3) over win_b (z=1) at (1100, 120): win_c wins (local_x=100 < tab 0 mid=131 -> slot 0).
        assert_eq!(
            hit_test_cross_window_target(win_a, (1100.0, 120.0), &candidates),
            Some(CrossWindowDropTarget {
                target_window: win_c,
                insert_slot: 0,
            })
        );

        // Scaled (150% DPI) physical-pixel hit-test divides by scale accurately.
        let hidpi_candidate = WindowDropCandidate {
            window: win_b,
            bounds: Rect::new(1500.0, 300.0, 1350.0, 900.0), // 900x600 logical at 1.5x
            scale: 1.5,
            tab_rects: sample_tabs(),
            z_order: 5,
        };
        // Physical (1500 + 350*1.5, 300 + 20*1.5) = (2025, 330) -> logical (350, 20) -> slot 2.
        assert_eq!(
            hit_test_window_titlebar_drop((2025.0, 330.0), &hidpi_candidate),
            Some(CrossWindowDropTarget {
                target_window: win_b,
                insert_slot: 2,
            })
        );
    }

    #[test]
    fn detached_and_moved_window_positions_anchor_and_clamp_within_monitors() {
        let primary = Rect::new(0.0, 0.0, 1920.0, 1040.0);
        let secondary = Rect::new(1920.0, 0.0, 1920.0, 1040.0);
        let monitors = [primary, secondary];

        // Context menu cascade offsets by (32, 32).
        let pos =
            compute_detached_window_position(Some((100.0, 80.0)), (1100.0, 700.0), None, &monitors);
        assert_eq!(pos, Some((132.0, 112.0)));

        // Drag onto second monitor keeps position on the second monitor.
        let drag_pos = compute_detached_window_position(
            Some((1500.0, 100.0)),
            (1100.0, 700.0),
            Some((700.0, 120.0)), // screen (2200, 220) on secondary monitor
            &monitors,
        )
        .expect("position");
        assert!((drag_pos.0 - (2200.0 - DETACH_CURSOR_ANCHOR_X)).abs() < 0.01);
        assert!((drag_pos.1 - (220.0 - TITLEBAR_HEIGHT * 0.5)).abs() < 0.01);

        // Single-tab move preserves exact grab offset: source (200, 100), pointer (450, 260),
        // grab (100, 18) -> screen (650, 360) -> new pos (550, 342).
        let moved = compute_moved_window_position(
            Some((200.0, 100.0)),
            (1100.0, 700.0),
            Some((450.0, 260.0)),
            (100.0, 18.0),
            &monitors,
        );
        assert_eq!(moved, Some((550.0, 342.0)));

        // Drag above top of monitor clamps y to monitor work_area top so titlebar is reachable.
        let top_clamped = compute_detached_window_position(
            Some((200.0, 20.0)),
            (1100.0, 700.0),
            Some((200.0, -80.0)),
            &monitors,
        )
        .expect("clamped");
        assert_eq!(top_clamped.1, primary.y);

        // Missing source position falls back to None (centered).
        assert_eq!(
            compute_detached_window_position(None, (1100.0, 700.0), None, &monitors),
            None
        );
    }
}
