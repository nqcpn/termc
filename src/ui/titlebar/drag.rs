//! Pure drag-threshold, horizontal/vertical reorder slot, cross-window merge
//! hit-testing, and detached/moved window placement logic for Chrome/Edge-like
//! bidirectional tab tear-off and re-docking in both horizontal and vertical modes.

use cpui::{Rect, Window};

use crate::tabs::{TabColor, TabGroupId, TabId};

use super::{BRAND_WIDTH, TITLEBAR_HEIGHT};

/// Vertical distance below the bottom of the horizontal titlebar (`TITLEBAR_HEIGHT`)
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

/// Horizontal distance past the right edge of the vertical tab rail required to
/// switch from vertical in-rail reordering to detaching into a new window.
pub const DETACH_RAIL_RIGHT_THRESHOLD: f32 = 40.0;

/// Vertical hit-test height from the top of another Termc window's client area
/// that accepts cross-window tab drops in horizontal mode (titlebar + forgiving band).
pub const TARGET_TITLEBAR_DROP_HEIGHT: f32 = TITLEBAR_HEIGHT + 16.0;

/// Horizontal forgiveness beyond a vertical rail's right edge when accepting
/// cross-window tab drops onto another window's vertical rail.
pub const TARGET_RAIL_DROP_FORGIVENESS: f32 = 24.0;

/// Default cascade offset when detaching via the "Move to New Window" menu item.
const CASCADE_OFFSET: f32 = 32.0;

/// Approximate horizontal offset from a new window's left edge to the center of
/// its first tab pill, used to anchor a drag-detached window under the cursor.
const DETACH_CURSOR_ANCHOR_X: f32 = BRAND_WIDTH + 64.0;

/// Orientation of a window's active tab strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabStripOrientation {
    Horizontal,
    Vertical,
}

/// Active drop-target zone for a Termc window during cross-window drag-to-merge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TabStripDropZone {
    /// Horizontal top titlebar tab strip (`y in 0..=TARGET_TITLEBAR_DROP_HEIGHT`).
    HorizontalTitlebar,
    /// Left vertical tab rail (`x in 0..=rail_width + TARGET_RAIL_DROP_FORGIVENESS`,
    /// `y in top..=bottom`).
    VerticalRail {
        rail_width: f32,
        top: f32,
        bottom: f32,
    },
}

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

/// Which edge of a tab pill or vertical row should display a reorder/merge insertion bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertEdge {
    Left,
    Right,
    Top,
    Bottom,
}

/// Snapshot of an open Termc window used for pure-Rust cross-window drop hit-testing.
#[derive(Debug, Clone)]
pub struct WindowDropCandidate {
    pub window: Window,
    /// Window client bounds in the query coordinate space (logical screen pixels
    /// offscreen/non-Windows, or physical screen pixels when queried via Win32).
    pub bounds: Rect,
    /// Scale factor converting from `tab_rects` / `group_rects` logical coordinates to `bounds`
    /// coordinates (`1.0` for logical screen space; DPI scale for Win32 physical space).
    pub scale: f32,
    /// Laid-out visible tab pill/row rectangles in this window's local logical coordinates.
    pub tab_rects: Vec<(TabId, Rect)>,
    /// Laid-out group pill/header rectangles in this window's local logical coordinates.
    pub group_rects: Vec<(TabGroupId, Rect)>,
    /// Group membership for grouped tabs in this window (`(TabId, TabGroupId)`).
    pub tab_groups: Vec<(TabId, TabGroupId)>,
    /// Active drop zone (horizontal titlebar or left vertical rail).
    pub drop_zone: TabStripDropZone,
    /// Higher value means closer to the front in Z-order (used when no OS Z-order
    /// list is available, e.g. offscreen tests and non-Windows hosts).
    pub z_order: u64,
}

/// Live cross-window drop target when dragging a tab over another window's tab strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossWindowDropTarget {
    pub target_window: Window,
    /// Visual insertion index (`0..=target_visible_tab_count`) where the dragged tab will land.
    pub insert_slot: usize,
    /// Resolved target group in `target_window` if hovering over a group pill/header
    /// or inside an expanded group's visual span (`None` for ungrouped territory).
    pub target_group: Option<TabGroupId>,
}

/// Resolved action when a dragged tab is released.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TabDropOutcome {
    /// Reorder the dragged tab within the current window (from/to are visible indices,
    /// `visual_slot` is the gap index in `0..=visible_count`, and `target_group` is
    /// the resolved group membership on release: `Some(gid)` to join/stay in a group,
    /// or `None` for ungrouped space).
    Reorder {
        tab_id: TabId,
        from: usize,
        to: usize,
        visual_slot: usize,
        target_group: Option<TabGroupId>,
    },
    /// Drop the dragged tab directly onto a collapsed group header/pill to join that group.
    DropOnGroup { tab_id: TabId, group_id: TabGroupId },
    /// Merge the live tab into another existing Termc window at `insert_slot`
    /// (and directly into `target_group` when `Some`).
    MergeIntoWindow {
        tab_id: TabId,
        target_window: Window,
        insert_slot: usize,
        target_group: Option<TabGroupId>,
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

/// Resolved in-strip drag placement shared by live visual preview and drop commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DragInsertTarget {
    /// Visual insertion gap in `0..=tab_rects.len()`.
    pub visual_slot: usize,
    /// Group membership if released here (`Some(gid)` = join/stay in `gid`, `None` = ungrouped).
    pub target_group: Option<TabGroupId>,
    /// Group pill/header to softly highlight during drag preview.
    pub highlighted_group: Option<TabGroupId>,
    /// True when hovering directly on a collapsed group's pill/header (no visible members).
    pub on_collapsed_group: bool,
}

/// Exact UI element where the 2px live insertion indicator bar should anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InsertionBarAnchor {
    /// Leading or trailing edge of visible tab at `vis_idx`.
    Tab { vis_idx: usize, edge: InsertEdge },
    /// Leading edge of an expanded group's header/pill (ungrouped slot right before the group).
    BeforeGroupHeader { group_id: TabGroupId },
}

/// Returns whether releasing a dragged tab at `pointer` in horizontal mode should
/// detach it into a new window rather than reordering it within the titlebar.
///
/// Always returns `false` when `tab_count <= 1` so the last tab of a window can
/// never be torn out into a duplicate window.
pub fn should_detach_tab(
    pointer: Option<(f32, f32)>,
    window_size: (f32, f32),
    outside_window: bool,
    tab_count: usize,
) -> bool {
    should_detach_tab_for_mode(
        pointer,
        window_size,
        outside_window,
        tab_count,
        TabStripOrientation::Horizontal,
        0.0,
    )
}

/// Mode-aware detach threshold check for both Horizontal Titlebar and Vertical Rail.
pub fn should_detach_tab_for_mode(
    pointer: Option<(f32, f32)>,
    window_size: (f32, f32),
    outside_window: bool,
    tab_count: usize,
    orientation: TabStripOrientation,
    rail_width: f32,
) -> bool {
    if tab_count <= 1 {
        return false;
    }
    let Some((px, py)) = pointer else {
        return outside_window;
    };
    let (win_w, win_h) = window_size;
    match orientation {
        TabStripOrientation::Horizontal => {
            !(-DETACH_UP_THRESHOLD..=TITLEBAR_HEIGHT + DETACH_DOWN_THRESHOLD).contains(&py)
                || !(-DETACH_SIDE_THRESHOLD..=win_w + DETACH_SIDE_THRESHOLD).contains(&px)
        }
        TabStripOrientation::Vertical => {
            !(-DETACH_SIDE_THRESHOLD..=rail_width + DETACH_RAIL_RIGHT_THRESHOLD).contains(&px)
                || !(-DETACH_UP_THRESHOLD..=win_h + DETACH_DOWN_THRESHOLD).contains(&py)
        }
    }
}

/// Compute the insertion gap index (`0..=tab_rects.len()`) for a horizontal
/// drag at `pointer_x`, comparing against each tab pill's horizontal midpoint.
pub fn compute_insert_slot(pointer_x: f32, tab_rects: &[(TabId, Rect)]) -> usize {
    tab_rects
        .iter()
        .filter(|(_, rect)| pointer_x >= rect.x + rect.w * 0.5)
        .count()
}

/// Compute the insertion gap index (`0..=tab_rects.len()`) for a vertical
/// drag at `pointer_y`, comparing against each tab row's vertical midpoint.
pub fn compute_vertical_insert_slot(pointer_y: f32, tab_rects: &[(TabId, Rect)]) -> usize {
    tab_rects
        .iter()
        .filter(|(_, rect)| pointer_y >= rect.y + rect.h * 0.5)
        .count()
}

/// Compute the insertion gap index (`0..=tab_rects.len()`) along the active axis.
pub fn compute_insert_slot_for_mode(
    pointer: (f32, f32),
    tab_rects: &[(TabId, Rect)],
    orientation: TabStripOrientation,
) -> usize {
    match orientation {
        TabStripOrientation::Horizontal => compute_insert_slot(pointer.0, tab_rects),
        TabStripOrientation::Vertical => compute_vertical_insert_slot(pointer.1, tab_rects),
    }
}

/// Return the group id whose pill or header rect contains `pointer`, if any.
pub fn hit_test_group_header(
    pointer: (f32, f32),
    group_rects: &[(TabGroupId, Rect)],
) -> Option<TabGroupId> {
    group_rects
        .iter()
        .find(|(_, rect)| rect.w > 0.0 && rect.h > 0.0 && rect.contains(pointer.0, pointer.1))
        .map(|(gid, _)| *gid)
}

/// Convert a visual `insert_slot` (`0..=tab_count`) for a tab originally at
/// `from` into the destination index for reordering.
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

/// Determine whether a horizontal tab pill at `index` should render a left or right
/// insertion bar for an in-window reorder drag of `from` targeting `insert_slot`.
#[cfg(test)]
pub fn pill_insert_edge(
    index: usize,
    from: usize,
    insert_slot: usize,
    tab_count: usize,
) -> Option<InsertEdge> {
    slot_to_move_index(from, insert_slot, tab_count)?;
    incoming_pill_insert_edge(index, insert_slot, tab_count)
}

/// Determine whether a horizontal tab pill at `index` in a target window should render
/// a left or right insertion bar for an incoming cross-window tab drop at `insert_slot`.
#[cfg(test)]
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

/// Determine whether a vertical tab row at `index` should render a top or bottom
/// horizontal insertion bar for an in-window reorder drag of `from` targeting `insert_slot`.
#[cfg(test)]
pub fn row_insert_edge(
    index: usize,
    from: usize,
    insert_slot: usize,
    tab_count: usize,
) -> Option<InsertEdge> {
    slot_to_move_index(from, insert_slot, tab_count)?;
    incoming_row_insert_edge(index, insert_slot, tab_count)
}

/// Determine whether a vertical tab row at `index` in a target window should render
/// a top or bottom horizontal insertion bar for an incoming cross-window drop at `insert_slot`.
#[cfg(test)]
pub fn incoming_row_insert_edge(
    index: usize,
    insert_slot: usize,
    tab_count: usize,
) -> Option<InsertEdge> {
    if tab_count == 0 {
        return None;
    }
    let slot = insert_slot.min(tab_count);
    if slot == index {
        Some(InsertEdge::Top)
    } else if slot == tab_count && index + 1 == tab_count {
        Some(InsertEdge::Bottom)
    } else {
        None
    }
}

/// If `insert_slot` (`0..=visible_tabs.len()`) lies strictly between two visible
/// members of the same group, return that group's id so incoming cross-window
/// drops treat it as joining the group.
#[cfg(test)]
pub(crate) fn interior_group_for_slot(
    visible_tabs: &[&super::TabItemView],
    insert_slot: usize,
) -> Option<TabGroupId> {
    let prev_gid = insert_slot
        .checked_sub(1)
        .and_then(|i| visible_tabs.get(i))?
        .group_id?;
    let next_gid = visible_tabs.get(insert_slot)?.group_id?;
    (prev_gid == next_gid).then_some(prev_gid)
}

#[inline]
fn axis_pos(pt: (f32, f32), orientation: TabStripOrientation) -> f32 {
    match orientation {
        TabStripOrientation::Horizontal => pt.0,
        TabStripOrientation::Vertical => pt.1,
    }
}

#[inline]
fn axis_bounds(r: Rect, orientation: TabStripOrientation) -> (f32, f32) {
    match orientation {
        TabStripOrientation::Horizontal => (r.x, r.x + r.w),
        TabStripOrientation::Vertical => (r.y, r.y + r.h),
    }
}

fn visible_group_span(
    tab_rects: &[(TabId, Rect)],
    gid: TabGroupId,
    tab_group_of: &impl Fn(TabId) -> Option<TabGroupId>,
) -> Option<(usize, usize)> {
    let first = tab_rects
        .iter()
        .position(|(id, _)| tab_group_of(*id) == Some(gid))?;
    let last = tab_rects
        .iter()
        .rposition(|(id, _)| tab_group_of(*id) == Some(gid))?;
    Some((first, last))
}

/// Single source of truth for Edge-style strip drop targeting (shared by BOTH
/// in-window drag and cross-window drag in both horizontal and vertical modes):
///
/// - Hovering a collapsed group's header/pill targets that group (`on_collapsed_group = true`).
/// - Positioning the cursor anywhere inside an expanded group's visual span
///   `[header_start, last_member_end]` — including on the group pill/header, between
///   members, or on a 1-tab group's sole member within its accent span — targets that
///   group at the exact clamped insertion slot `first_vis..=last_vis + 1`.
/// - Positioning the cursor strictly before a group's header (`pos < header_start`)
///   or past its last member's trailing edge (`pos > last_member_end`) targets
///   ungrouped space (`target_group = None`).
pub(crate) fn resolve_strip_drop_target(
    pointer: (f32, f32),
    tab_rects: &[(TabId, Rect)],
    group_rects: &[(TabGroupId, Rect)],
    tab_group_of: impl Fn(TabId) -> Option<TabGroupId>,
    orientation: TabStripOrientation,
) -> DragInsertTarget {
    let pos = axis_pos(pointer, orientation);

    // 1. Collapsed group header (no visible members): match direct hit OR primary-axis
    //    header bounds so drags within the strip's forgiveness band behave consistently
    //    with expanded groups.
    let collapsed_group_hit = hit_test_group_header(pointer, group_rects)
        .filter(|&gid| visible_group_span(tab_rects, gid, &tab_group_of).is_none())
        .or_else(|| {
            group_rects.iter().find_map(|&(gid, header_rect)| {
                if header_rect.w <= 0.0
                    || header_rect.h <= 0.0
                    || visible_group_span(tab_rects, gid, &tab_group_of).is_some()
                {
                    return None;
                }
                let (h_start, h_end) = axis_bounds(header_rect, orientation);
                (pos >= h_start && pos <= h_end).then_some(gid)
            })
        });
    if let Some(gid) = collapsed_group_hit {
        return DragInsertTarget {
            visual_slot: 0,
            target_group: Some(gid),
            highlighted_group: Some(gid),
            on_collapsed_group: true,
        };
    }

    let raw_slot = compute_insert_slot_for_mode(pointer, tab_rects, orientation);

    // 2. Check expanded groups' exact visual spans `[header_start, last_member_end]`.
    for &(gid, header_rect) in group_rects {
        if header_rect.w <= 0.0 || header_rect.h <= 0.0 {
            continue;
        }
        let Some((first_vis, last_vis)) = visible_group_span(tab_rects, gid, &tab_group_of) else {
            continue;
        };
        let (h_start, _) = axis_bounds(header_rect, orientation);
        let (_, last_end) = axis_bounds(tab_rects[last_vis].1, orientation);
        if pos >= h_start && pos <= last_end {
            let visual_slot = raw_slot.clamp(first_vis, last_vis + 1);
            return DragInsertTarget {
                visual_slot,
                target_group: Some(gid),
                highlighted_group: Some(gid),
                on_collapsed_group: false,
            };
        }
    }

    // 3. Fallback if a group had no recorded header rect (e.g. unit tests with empty group_rects):
    //    infer interior group strictly between two visible members of the same group.
    let fallback_interior = {
        let prev_gid = raw_slot
            .checked_sub(1)
            .and_then(|i| tab_rects.get(i))
            .and_then(|(id, _)| tab_group_of(*id));
        let next_gid = tab_rects
            .get(raw_slot)
            .and_then(|(id, _)| tab_group_of(*id));
        prev_gid
            .filter(|&pg| next_gid == Some(pg) && !group_rects.iter().any(|(gid, _)| *gid == pg))
    };

    DragInsertTarget {
        visual_slot: raw_slot,
        target_group: fallback_interior,
        highlighted_group: fallback_interior,
        on_collapsed_group: false,
    }
}

/// Edge-style in-strip drag targeting (shared by live visual preview and drop commit
/// in both horizontal and vertical modes).
///
/// Delegates placement resolution to [`resolve_strip_drop_target`] and returns `None`
/// only when releasing would be a genuine no-op (same group membership AND unchanged
/// slot `from` or `from + 1`).
pub(crate) fn resolve_in_strip_drag_target(
    dragged_id: TabId,
    pointer: (f32, f32),
    tab_rects: &[(TabId, Rect)],
    group_rects: &[(TabGroupId, Rect)],
    tab_group_of: impl Fn(TabId) -> Option<TabGroupId>,
    orientation: TabStripOrientation,
) -> Option<DragInsertTarget> {
    let from = tab_rects.iter().position(|(id, _)| *id == dragged_id)?;
    let src_group = tab_group_of(dragged_id);
    let target =
        resolve_strip_drop_target(pointer, tab_rects, group_rects, tab_group_of, orientation);
    if !target.on_collapsed_group {
        let unchanged_pos = target.visual_slot == from || target.visual_slot == from + 1;
        if src_group == target.target_group && unchanged_pos {
            return None;
        }
    }
    Some(target)
}

/// Compute where the 2px live insertion indicator bar should attach for a given
/// `(visual_slot, target_group)` in horizontal or vertical mode.
pub(crate) fn compute_insertion_bar_anchor(
    visible_tabs: &[&super::TabItemView],
    visual_slot: usize,
    target_group: Option<TabGroupId>,
    orientation: TabStripOrientation,
) -> Option<InsertionBarAnchor> {
    if visible_tabs.is_empty() {
        return None;
    }
    let (leading, trailing) = match orientation {
        TabStripOrientation::Horizontal => (InsertEdge::Left, InsertEdge::Right),
        TabStripOrientation::Vertical => (InsertEdge::Top, InsertEdge::Bottom),
    };

    if let Some(gid) = target_group {
        if visible_tabs
            .get(visual_slot)
            .is_some_and(|t| t.group_id == Some(gid))
        {
            return Some(InsertionBarAnchor::Tab {
                vis_idx: visual_slot,
                edge: leading,
            });
        }
        if let Some(prev_idx) = visual_slot.checked_sub(1)
            && visible_tabs
                .get(prev_idx)
                .is_some_and(|t| t.group_id == Some(gid))
        {
            return Some(InsertionBarAnchor::Tab {
                vis_idx: prev_idx,
                edge: trailing,
            });
        }
        return None;
    }

    // Ungrouped drop slot: if `next` is the first visible member of a group, anchor
    // on that group's header leading edge so the neutral bar visually sits BEFORE
    // the group header rather than inside the group.
    if let Some(next) = visible_tabs.get(visual_slot) {
        if let Some(ng) = next.group_id {
            let is_first_visible_in_group =
                visual_slot == 0 || visible_tabs[visual_slot - 1].group_id != Some(ng);
            if is_first_visible_in_group {
                return Some(InsertionBarAnchor::BeforeGroupHeader { group_id: ng });
            }
        }
        Some(InsertionBarAnchor::Tab {
            vis_idx: visual_slot,
            edge: leading,
        })
    } else {
        Some(InsertionBarAnchor::Tab {
            vis_idx: visible_tabs.len() - 1,
            edge: trailing,
        })
    }
}

/// Live visual drag feedback computed for rendering the horizontal titlebar or vertical rail:
/// `(highlighted_group, insertion_anchor, insert_bar_color)`.
///
/// `insert_bar_color` is `Some(group_color)` whenever releasing would put/keep the
/// tab inside a group, and `None` (neutral `ChromeColors::TAB_ACCENT`) whenever
/// releasing would place the tab in ungrouped space.
pub(crate) fn compute_live_drag_feedback(
    visible_tabs: &[&super::TabItemView],
    groups: &[super::TabGroupView],
    incoming_drop: Option<(usize, Option<TabGroupId>)>,
    in_strip_target: Option<DragInsertTarget>,
    orientation: TabStripOrientation,
) -> (
    Option<TabGroupId>,
    Option<InsertionBarAnchor>,
    Option<cpui::Color>,
) {
    if let Some((slot, target_group)) = incoming_drop {
        let color = target_group.and_then(|id| {
            groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| cpui::Color::hex(g.color.hex()))
        });
        let anchor = compute_insertion_bar_anchor(visible_tabs, slot, target_group, orientation);
        return (target_group, anchor, color);
    }

    let Some(target) = in_strip_target else {
        return (None, None, None);
    };
    let color = target.target_group.and_then(|id| {
        groups
            .iter()
            .find(|g| g.id == id)
            .map(|g| cpui::Color::hex(g.color.hex()))
    });
    let anchor = if target.on_collapsed_group {
        None
    } else {
        compute_insertion_bar_anchor(
            visible_tabs,
            target.visual_slot,
            target.target_group,
            orientation,
        )
    };
    (target.highlighted_group, anchor, color)
}

/// Compute the active group-join highlight target (`join_group`) and group-colored
/// insertion bar tint (`insert_color`) for the current drag preview slot.
#[cfg(test)]
pub(crate) fn preview_group_feedback(
    visible_tabs: &[&super::TabItemView],
    groups: &[super::TabGroupView],
    incoming_drop_slot: Option<usize>,
    reorder_preview: Option<(usize, usize)>,
) -> (Option<TabGroupId>, Option<cpui::Color>) {
    let (slot, dragged_group) = if let Some(slot) = incoming_drop_slot {
        (slot, None)
    } else if let Some((from, slot)) = reorder_preview {
        if slot_to_move_index(from, slot, visible_tabs.len()).is_none() {
            return (None, None);
        }
        (slot, visible_tabs.get(from).and_then(|t| t.group_id))
    } else {
        return (None, None);
    };

    let Some(gid) = interior_group_for_slot(visible_tabs, slot) else {
        return (None, None);
    };
    let color = groups
        .iter()
        .find(|g| g.id == gid)
        .map(|g| cpui::Color::hex(g.color.hex()));
    let join_group = (dragged_group != Some(gid)).then_some(gid);
    (join_group, color)
}

/// Half-open rectangle containment (`x in [rect.x, rect.x + rect.w)` and
/// `y in [rect.y, rect.y + rect.h)`), matching Win32 `RECT` semantics so
/// adjacent snapped windows hand off cleanly at their shared seam boundary.
pub(crate) fn rect_contains_half_open(rect: Rect, x: f32, y: f32) -> bool {
    rect.w > 0.0
        && rect.h > 0.0
        && x >= rect.x
        && x < rect.x + rect.w
        && y >= rect.y
        && y < rect.y + rect.h
}

/// Test whether `cursor` (in `candidate.bounds` coordinate space) falls inside
/// `candidate`'s active tab-strip drop zone (horizontal titlebar OR left vertical
/// rail), returning the resolved visual insertion slot and target group using
/// the exact same Edge group-targeting semantics as in-window drags.
pub fn hit_test_window_tab_strip_drop(
    cursor: (f32, f32),
    candidate: &WindowDropCandidate,
) -> Option<CrossWindowDropTarget> {
    let (cx, cy) = cursor;
    let b = candidate.bounds;
    if !rect_contains_half_open(b, cx, cy) {
        return None;
    }
    let scale = if candidate.scale > 0.0 {
        candidate.scale
    } else {
        1.0
    };
    let local_x = (cx - b.x) / scale;
    let local_y = (cy - b.y) / scale;
    let orientation = match candidate.drop_zone {
        TabStripDropZone::HorizontalTitlebar => {
            if !(0.0..=TARGET_TITLEBAR_DROP_HEIGHT).contains(&local_y) {
                return None;
            }
            TabStripOrientation::Horizontal
        }
        TabStripDropZone::VerticalRail {
            rail_width,
            top,
            bottom,
        } => {
            let max_x = rail_width + TARGET_RAIL_DROP_FORGIVENESS;
            if !(0.0..=max_x).contains(&local_x) || !(top..=bottom).contains(&local_y) {
                return None;
            }
            TabStripOrientation::Vertical
        }
    };
    let target = resolve_strip_drop_target(
        (local_x, local_y),
        &candidate.tab_rects,
        &candidate.group_rects,
        |id| {
            candidate
                .tab_groups
                .iter()
                .find(|(tid, _)| *tid == id)
                .map(|(_, gid)| *gid)
        },
        orientation,
    );
    Some(CrossWindowDropTarget {
        target_window: candidate.window,
        insert_slot: target.visual_slot,
        target_group: target.target_group,
    })
}

/// Pure-Rust Z-order hit-test across open Termc windows in logical screen space.
///
/// The topmost candidate (highest `z_order`) whose client `bounds` contains
/// `cursor_screen` wins:
/// - If that topmost window is `source_window`, returns `None` (the cursor is
///   still on the source window, not an unoccluded target window).
/// - If that topmost window is another Termc window and the cursor lies within
///   its active tab strip drop zone (horizontal titlebar or vertical rail),
///   returns `Some(CrossWindowDropTarget)`.
/// - Otherwise returns `None`.
pub fn hit_test_cross_window_target(
    source_window: Window,
    cursor_screen: (f32, f32),
    candidates: &[WindowDropCandidate],
) -> Option<CrossWindowDropTarget> {
    let topmost = candidates
        .iter()
        .filter(|c| rect_contains_half_open(c.bounds, cursor_screen.0, cursor_screen.1))
        .max_by_key(|c| c.z_order)?;
    if topmost.window == source_window {
        return None;
    }
    hit_test_window_tab_strip_drop(cursor_screen, topmost)
}

/// Resolve a completed tab drag release in horizontal mode (convenience wrapper
/// over [`evaluate_tab_drop_for_mode`]).
#[cfg(test)]
pub fn evaluate_tab_drop(
    payload: &TabDragPayload,
    pointer: Option<(f32, f32)>,
    window_size: (f32, f32),
    outside_window: bool,
    tab_rects: &[(TabId, Rect)],
    cross_window_target: Option<CrossWindowDropTarget>,
) -> TabDropOutcome {
    evaluate_tab_drop_for_mode(
        payload,
        pointer,
        window_size,
        outside_window,
        tab_rects,
        &[],
        |_| None,
        tab_rects.len(),
        TabStripOrientation::Horizontal,
        0.0,
        cross_window_target,
    )
}

/// Resolve a completed tab drag release into `MergeIntoWindow`, `MoveWindow`,
/// `Detach`, `DropOnGroup`, `Reorder`, or `NoOp` for either horizontal or
/// vertical tab layouts.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_tab_drop_for_mode(
    payload: &TabDragPayload,
    pointer: Option<(f32, f32)>,
    window_size: (f32, f32),
    outside_window: bool,
    tab_rects: &[(TabId, Rect)],
    group_rects: &[(TabGroupId, Rect)],
    tab_group_of: impl Fn(TabId) -> Option<TabGroupId>,
    total_tab_count: usize,
    orientation: TabStripOrientation,
    rail_width: f32,
    cross_window_target: Option<CrossWindowDropTarget>,
) -> TabDropOutcome {
    let tab_id = payload.tab_id;
    let visible_count = tab_rects.len();
    let Some(from) = tab_rects.iter().position(|(id, _)| *id == tab_id) else {
        return TabDropOutcome::NoOp;
    };

    if let Some(target) = cross_window_target {
        return TabDropOutcome::MergeIntoWindow {
            tab_id,
            target_window: target.target_window,
            insert_slot: target.insert_slot,
            target_group: target.target_group,
        };
    }

    if total_tab_count <= 1 {
        return match pointer {
            Some(pt) => TabDropOutcome::MoveWindow {
                drop_pointer: Some(pt),
                grab_offset: payload.grab_offset,
            },
            None => TabDropOutcome::NoOp,
        };
    }

    if should_detach_tab_for_mode(
        pointer,
        window_size,
        outside_window,
        total_tab_count,
        orientation,
        rail_width,
    ) {
        return TabDropOutcome::Detach {
            tab_id,
            drop_pointer: pointer,
        };
    }

    let Some(pt) = pointer else {
        return TabDropOutcome::NoOp;
    };

    let Some(target) = resolve_in_strip_drag_target(
        tab_id,
        pt,
        tab_rects,
        group_rects,
        tab_group_of,
        orientation,
    ) else {
        return TabDropOutcome::NoOp;
    };

    if target.on_collapsed_group
        && let Some(group_id) = target.target_group
    {
        return TabDropOutcome::DropOnGroup { tab_id, group_id };
    }

    let to = slot_to_move_index(from, target.visual_slot, visible_count).unwrap_or(from);
    TabDropOutcome::Reorder {
        tab_id,
        from,
        to,
        visual_slot: target.visual_slot,
        target_group: target.target_group,
    }
}

/// Compute the initial logical screen position `(x, y)` for a newly detached
/// window, clamping against available monitor work areas so the titlebar always
/// remains reachable on screen.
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

    fn sample_vertical_tabs() -> Vec<(TabId, Rect)> {
        vec![
            (TabId(0), Rect::new(6.0, 76.0, 208.0, 32.0)), // mid_y = 92
            (TabId(1), Rect::new(6.0, 111.0, 208.0, 32.0)), // mid_y = 127
            (TabId(2), Rect::new(6.0, 146.0, 208.0, 32.0)), // mid_y = 162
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
        assert!(!should_detach_tab_for_mode(
            Some((500.0, 200.0)),
            win,
            false,
            1,
            TabStripOrientation::Vertical,
            220.0
        ));
    }

    #[test]
    fn drag_within_titlebar_and_vertical_forgiveness_band_does_not_detach() {
        let win = (1100.0, 700.0);
        assert!(!should_detach_tab(Some((300.0, 18.0)), win, false, 2));
        assert!(!should_detach_tab(Some((300.0, 60.0)), win, false, 2));
        assert!(!should_detach_tab(
            Some((300.0, TITLEBAR_HEIGHT + DETACH_DOWN_THRESHOLD)),
            win,
            false,
            2
        ));
        assert!(!should_detach_tab(Some((300.0, -10.0)), win, true, 2));
        assert!(!should_detach_tab(Some((-12.0, 20.0)), win, true, 2));
        assert!(!should_detach_tab(Some((1112.0, 20.0)), win, true, 2));
    }

    #[test]
    fn drag_beyond_vertical_or_outside_thresholds_triggers_detach() {
        let win = (1100.0, 700.0);
        assert!(should_detach_tab(
            Some((300.0, TITLEBAR_HEIGHT + DETACH_DOWN_THRESHOLD + 1.0)),
            win,
            false,
            2
        ));
        assert!(should_detach_tab(
            Some((300.0, -DETACH_UP_THRESHOLD - 1.0)),
            win,
            true,
            2
        ));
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
        assert!(should_detach_tab(None, win, true, 2));
        assert!(!should_detach_tab(None, win, false, 2));

        // Vertical rail mode: inside rail + forgiveness stays in-rail; dragging rightward detaches.
        assert!(!should_detach_tab_for_mode(
            Some((120.0, 180.0)),
            win,
            false,
            2,
            TabStripOrientation::Vertical,
            220.0
        ));
        assert!(!should_detach_tab_for_mode(
            Some((250.0, 180.0)),
            win,
            false,
            2,
            TabStripOrientation::Vertical,
            220.0
        ));
        assert!(should_detach_tab_for_mode(
            Some((220.0 + DETACH_RAIL_RIGHT_THRESHOLD + 1.0, 180.0)),
            win,
            false,
            2,
            TabStripOrientation::Vertical,
            220.0
        ));
    }

    #[test]
    fn insert_slot_and_move_index_cover_horizontal_and_vertical_reorder_directions() {
        let tabs = sample_tabs();
        assert_eq!(compute_insert_slot(50.0, &tabs), 0);
        assert_eq!(compute_insert_slot(200.0, &tabs), 1);
        assert_eq!(compute_insert_slot(350.0, &tabs), 2);
        assert_eq!(compute_insert_slot(600.0, &tabs), 3);

        let vtabs = sample_vertical_tabs();
        assert_eq!(compute_vertical_insert_slot(80.0, &vtabs), 0);
        assert_eq!(compute_vertical_insert_slot(105.0, &vtabs), 1);
        assert_eq!(compute_vertical_insert_slot(140.0, &vtabs), 2);
        assert_eq!(compute_vertical_insert_slot(200.0, &vtabs), 3);

        assert_eq!(slot_to_move_index(0, 0, 3), None);
        assert_eq!(slot_to_move_index(0, 1, 3), None);
        assert_eq!(slot_to_move_index(0, 2, 3), Some(1));
        assert_eq!(slot_to_move_index(0, 3, 3), Some(2));

        assert_eq!(slot_to_move_index(2, 3, 3), None);
        assert_eq!(slot_to_move_index(2, 2, 3), None);
        assert_eq!(slot_to_move_index(2, 1, 3), Some(1));
        assert_eq!(slot_to_move_index(2, 0, 3), Some(0));

        assert_eq!(pill_insert_edge(0, 2, 0, 3), Some(InsertEdge::Left));
        assert_eq!(pill_insert_edge(2, 0, 3, 3), Some(InsertEdge::Right));
        assert_eq!(pill_insert_edge(2, 0, 2, 3), Some(InsertEdge::Left));
        assert_eq!(pill_insert_edge(1, 0, 1, 3), None);

        assert_eq!(row_insert_edge(0, 2, 0, 3), Some(InsertEdge::Top));
        assert_eq!(row_insert_edge(2, 0, 3, 3), Some(InsertEdge::Bottom));
        assert_eq!(row_insert_edge(2, 0, 2, 3), Some(InsertEdge::Top));
        assert_eq!(row_insert_edge(1, 0, 1, 3), None);

        assert_eq!(incoming_pill_insert_edge(0, 0, 2), Some(InsertEdge::Left));
        assert_eq!(incoming_pill_insert_edge(1, 1, 2), Some(InsertEdge::Left));
        assert_eq!(incoming_pill_insert_edge(1, 2, 2), Some(InsertEdge::Right));
        assert_eq!(incoming_pill_insert_edge(0, 2, 2), None);

        assert_eq!(incoming_row_insert_edge(0, 0, 2), Some(InsertEdge::Top));
        assert_eq!(incoming_row_insert_edge(1, 1, 2), Some(InsertEdge::Top));
        assert_eq!(incoming_row_insert_edge(1, 2, 2), Some(InsertEdge::Bottom));
        assert_eq!(incoming_row_insert_edge(0, 2, 2), None);
    }

    #[test]
    fn evaluate_tab_drop_dispatches_merge_move_reorder_group_detach_and_noop() {
        let tabs = sample_tabs();
        let win = (1100.0, 700.0);
        let other = Window::named(("termc-window", 2u64));

        let target = CrossWindowDropTarget {
            target_window: other,
            insert_slot: 1,
            target_group: None,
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
                target_group: None,
            }
        );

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
                visual_slot: 3,
                target_group: None,
            }
        );

        // Dropping onto a collapsed group header pill emits DropOnGroup.
        let group_rects = vec![(TabGroupId(7), Rect::new(10.0, 48.0, 200.0, 28.0))];
        let vtabs = sample_vertical_tabs();
        assert_eq!(
            evaluate_tab_drop_for_mode(
                &payload(TabId(2)),
                Some((100.0, 60.0)),
                win,
                false,
                &vtabs,
                &group_rects,
                |_| None,
                vtabs.len(),
                TabStripOrientation::Vertical,
                220.0,
                None,
            ),
            TabDropOutcome::DropOnGroup {
                tab_id: TabId(2),
                group_id: TabGroupId(7),
            }
        );

        // Vertical reorder of tab 0 below tab 2.
        assert_eq!(
            evaluate_tab_drop_for_mode(
                &payload(TabId(0)),
                Some((100.0, 180.0)),
                win,
                false,
                &vtabs,
                &[],
                |_| None,
                vtabs.len(),
                TabStripOrientation::Vertical,
                220.0,
                None,
            ),
            TabDropOutcome::Reorder {
                tab_id: TabId(0),
                from: 0,
                to: 2,
                visual_slot: 3,
                target_group: None,
            }
        );

        // Vertical drag far right into terminal viewport triggers Detach.
        assert_eq!(
            evaluate_tab_drop_for_mode(
                &payload(TabId(0)),
                Some((400.0, 120.0)),
                win,
                false,
                &vtabs,
                &[],
                |_| None,
                vtabs.len(),
                TabStripOrientation::Vertical,
                220.0,
                None,
            ),
            TabDropOutcome::Detach {
                tab_id: TabId(0),
                drop_pointer: Some((400.0, 120.0)),
            }
        );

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
    fn cross_window_hit_test_respects_z_order_horizontal_vertical_zones_and_dpi_scale() {
        let win_a = Window::MAIN;
        let win_b = Window::named(("termc-window", 1u64));
        let win_c = Window::named(("termc-window", 2u64));
        let win_v = Window::named(("termc-window", 3u64));

        let candidates = vec![
            WindowDropCandidate {
                window: win_a,
                bounds: Rect::new(0.0, 0.0, 900.0, 600.0),
                scale: 1.0,
                tab_rects: sample_tabs(),
                group_rects: Vec::new(),
                tab_groups: Vec::new(),
                drop_zone: TabStripDropZone::HorizontalTitlebar,
                z_order: 2,
            },
            WindowDropCandidate {
                window: win_b,
                bounds: Rect::new(500.0, 0.0, 900.0, 600.0),
                scale: 1.0,
                tab_rects: sample_tabs(),
                group_rects: Vec::new(),
                tab_groups: Vec::new(),
                drop_zone: TabStripDropZone::HorizontalTitlebar,
                z_order: 1,
            },
            WindowDropCandidate {
                window: win_c,
                bounds: Rect::new(1000.0, 100.0, 900.0, 600.0),
                scale: 1.0,
                tab_rects: sample_tabs(),
                group_rects: Vec::new(),
                tab_groups: Vec::new(),
                drop_zone: TabStripDropZone::HorizontalTitlebar,
                z_order: 3,
            },
            WindowDropCandidate {
                window: win_v,
                bounds: Rect::new(2000.0, 0.0, 900.0, 600.0),
                scale: 1.0,
                tab_rects: sample_vertical_tabs(),
                group_rects: Vec::new(),
                tab_groups: Vec::new(),
                drop_zone: TabStripDropZone::VerticalRail {
                    rail_width: 220.0,
                    top: 0.0,
                    bottom: 600.0,
                },
                z_order: 4,
            },
        ];

        assert_eq!(
            hit_test_cross_window_target(win_a, (600.0, 20.0), &candidates),
            None
        );

        assert_eq!(
            hit_test_cross_window_target(win_a, (950.0, 20.0), &candidates),
            Some(CrossWindowDropTarget {
                target_window: win_b,
                insert_slot: 2,
                target_group: None,
            })
        );

        assert_eq!(
            hit_test_cross_window_target(win_a, (950.0, 120.0), &candidates),
            None
        );

        assert_eq!(
            hit_test_cross_window_target(win_a, (1100.0, 120.0), &candidates),
            Some(CrossWindowDropTarget {
                target_window: win_c,
                insert_slot: 0,
                target_group: None,
            })
        );

        // Vertical-tabs target window accepts drops along its left rail (x in 0..=244),
        // computing vertical insertion slot from y!
        assert_eq!(
            hit_test_cross_window_target(win_a, (2100.0, 135.0), &candidates),
            Some(CrossWindowDropTarget {
                target_window: win_v,
                insert_slot: 2,
                target_group: None,
            })
        );
        // Far to the right in the vertical-tabs window's terminal area -> None.
        assert_eq!(
            hit_test_cross_window_target(win_a, (2500.0, 135.0), &candidates),
            None
        );

        // Scaled (150% DPI) physical-pixel hit-test divides by scale accurately.
        let hidpi_candidate = WindowDropCandidate {
            window: win_b,
            bounds: Rect::new(1500.0, 300.0, 1350.0, 900.0),
            scale: 1.5,
            tab_rects: sample_tabs(),
            group_rects: Vec::new(),
            tab_groups: Vec::new(),
            drop_zone: TabStripDropZone::HorizontalTitlebar,
            z_order: 5,
        };
        assert_eq!(
            hit_test_window_tab_strip_drop((2025.0, 330.0), &hidpi_candidate),
            Some(CrossWindowDropTarget {
                target_window: win_b,
                insert_slot: 2,
                target_group: None,
            })
        );

        // Half-open [x, x+w) x [y, y+h) bounds ensure adjacent snapped windows hand off
        // cleanly at their shared seam pixel without double-matching the left window.
        let snapped = vec![
            WindowDropCandidate {
                window: win_a,
                bounds: Rect::new(0.0, 0.0, 800.0, 600.0),
                scale: 1.0,
                tab_rects: sample_tabs(),
                group_rects: Vec::new(),
                tab_groups: Vec::new(),
                drop_zone: TabStripDropZone::HorizontalTitlebar,
                z_order: 2,
            },
            WindowDropCandidate {
                window: win_b,
                bounds: Rect::new(800.0, 0.0, 800.0, 600.0),
                scale: 1.0,
                tab_rects: sample_tabs(),
                group_rects: Vec::new(),
                tab_groups: Vec::new(),
                drop_zone: TabStripDropZone::HorizontalTitlebar,
                z_order: 1,
            },
        ];
        assert_eq!(
            hit_test_window_tab_strip_drop((800.0, 20.0), &snapped[0]),
            None
        );
        assert_eq!(
            hit_test_cross_window_target(win_a, (800.0, 20.0), &snapped),
            Some(CrossWindowDropTarget {
                target_window: win_b,
                insert_slot: 0,
                target_group: None,
            })
        );
    }

    #[test]
    fn detached_and_moved_window_positions_anchor_and_clamp_within_monitors() {
        let primary = Rect::new(0.0, 0.0, 1920.0, 1040.0);
        let secondary = Rect::new(1920.0, 0.0, 1920.0, 1040.0);
        let monitors = [primary, secondary];

        let pos =
            compute_detached_window_position(Some((100.0, 80.0)), (1100.0, 700.0), None, &monitors);
        assert_eq!(pos, Some((132.0, 112.0)));

        let drag_pos = compute_detached_window_position(
            Some((1500.0, 100.0)),
            (1100.0, 700.0),
            Some((700.0, 120.0)),
            &monitors,
        )
        .expect("position");
        assert!((drag_pos.0 - (2200.0 - DETACH_CURSOR_ANCHOR_X)).abs() < 0.01);
        assert!((drag_pos.1 - (220.0 - TITLEBAR_HEIGHT * 0.5)).abs() < 0.01);

        let moved = compute_moved_window_position(
            Some((200.0, 100.0)),
            (1100.0, 700.0),
            Some((450.0, 260.0)),
            (100.0, 18.0),
            &monitors,
        );
        assert_eq!(moved, Some((550.0, 342.0)));

        let top_clamped = compute_detached_window_position(
            Some((200.0, 20.0)),
            (1100.0, 700.0),
            Some((200.0, -80.0)),
            &monitors,
        )
        .expect("clamped");
        assert_eq!(top_clamped.1, primary.y);

        assert_eq!(
            compute_detached_window_position(None, (1100.0, 700.0), None, &monitors),
            None
        );
    }

    #[test]
    fn interior_group_slot_and_preview_feedback_cover_join_boundary_and_modes() {
        use super::super::{TabGroupView, TabItemView};

        let gid = TabGroupId(10);
        let group = TabGroupView {
            id: gid,
            name: "Prod".to_string(),
            color: TabColor::Green,
            collapsed: false,
            tab_count: 3,
            contains_active_tab: false,
        };
        let make_view = |id: u64, group_id: Option<TabGroupId>| TabItemView {
            id: TabId(id),
            title: format!("T{id}"),
            detail: String::new(),
            color: None,
            group_id,
            is_ssh: false,
            active: id == 0,
            alive: true,
            connecting: false,
            hidden: false,
        };
        // [u0(0), g0(1, G), g1(2, G), g2(3, G), u1(4)]
        let owned = [
            make_view(0, None),
            make_view(1, Some(gid)),
            make_view(2, Some(gid)),
            make_view(3, Some(gid)),
            make_view(4, None),
        ];
        let refs: Vec<&TabItemView> = owned.iter().collect();
        let groups = [group];
        let expected_color = cpui::Color::hex(TabColor::Green.hex());

        // Strictly interior slots (between g0/g1 and g1/g2) infer G; boundary slots return None.
        assert_eq!(interior_group_for_slot(&refs, 0), None);
        assert_eq!(interior_group_for_slot(&refs, 1), None);
        assert_eq!(interior_group_for_slot(&refs, 2), Some(gid));
        assert_eq!(interior_group_for_slot(&refs, 3), Some(gid));
        assert_eq!(interior_group_for_slot(&refs, 4), None);
        assert_eq!(interior_group_for_slot(&refs, 5), None);

        // Dragging ungrouped u0 (index 0) into interior slot 2 highlights G and colors the bar.
        assert_eq!(
            preview_group_feedback(&refs, &groups, None, Some((0, 2))),
            (Some(gid), Some(expected_color))
        );
        // Dragging u0 to boundary slot 4 (after g2) leaves join_group & insert_color None.
        assert_eq!(
            preview_group_feedback(&refs, &groups, None, Some((0, 4))),
            (None, None)
        );
        // Reordering member g0 (index 1) within G to slot 3 tints the bar without join_group highlight.
        assert_eq!(
            preview_group_feedback(&refs, &groups, None, Some((1, 3))),
            (None, Some(expected_color))
        );
        // Incoming cross-window drop into interior slot 3 highlights G and colors the bar.
        assert_eq!(
            preview_group_feedback(&refs, &groups, Some(3), None),
            (Some(gid), Some(expected_color))
        );
        // Incoming cross-window drop at boundary slot 1 stays ungrouped.
        assert_eq!(
            preview_group_feedback(&refs, &groups, Some(1), None),
            (None, None)
        );

        // Vertical mode drop between two members resolves Reorder with that exact visual_slot.
        let v_rects = vec![
            (TabId(0), Rect::new(6.0, 40.0, 208.0, 32.0)),
            (TabId(1), Rect::new(6.0, 106.0, 208.0, 32.0)),
            (TabId(2), Rect::new(6.0, 140.0, 208.0, 32.0)),
            (TabId(3), Rect::new(6.0, 174.0, 208.0, 32.0)),
            (TabId(4), Rect::new(6.0, 210.0, 208.0, 32.0)),
        ];
        assert_eq!(
            evaluate_tab_drop_for_mode(
                &payload(TabId(0)),
                Some((80.0, 150.0)), // between g0(mid=122) and g1(mid=156) -> slot 2
                (1100.0, 700.0),
                false,
                &v_rects,
                &[(gid, Rect::new(6.0, 76.0, 208.0, 28.0))],
                |id| matches!(id, TabId(1) | TabId(2) | TabId(3)).then_some(gid),
                5,
                TabStripOrientation::Vertical,
                220.0,
                None,
            ),
            TabDropOutcome::Reorder {
                tab_id: TabId(0),
                from: 0,
                to: 1,
                visual_slot: 2,
                target_group: Some(gid),
            }
        );
    }

    #[test]
    fn edge_drag_resolve_and_live_feedback_for_single_tab_multi_tab_ungroup_and_two_groups() {
        use super::super::{TabGroupView, TabItemView};

        let ga = TabGroupId(10);
        let gb = TabGroupId(20);
        let color_a = cpui::Color::hex(TabColor::Green.hex());
        let color_b = cpui::Color::hex(TabColor::Purple.hex());
        let groups = [
            TabGroupView {
                id: ga,
                name: "Alpha".to_string(),
                color: TabColor::Green,
                collapsed: false,
                tab_count: 1,
                contains_active_tab: false,
            },
            TabGroupView {
                id: gb,
                name: "Beta".to_string(),
                color: TabColor::Purple,
                collapsed: false,
                tab_count: 2,
                contains_active_tab: false,
            },
        ];
        let make_view = |id: u64, group_id: Option<TabGroupId>| TabItemView {
            id: TabId(id),
            title: format!("T{id}"),
            detail: String::new(),
            color: None,
            group_id,
            is_ssh: false,
            active: id == 0,
            alive: true,
            connecting: false,
            hidden: false,
        };

        for orientation in [
            TabStripOrientation::Horizontal,
            TabStripOrientation::Vertical,
        ] {
            let make_rect = |start: f32, len: f32| match orientation {
                TabStripOrientation::Horizontal => Rect::new(start, 4.0, len, 28.0),
                TabStripOrientation::Vertical => Rect::new(4.0, start, 190.0, len),
            };
            let pt = |pos: f32| match orientation {
                TabStripOrientation::Horizontal => (pos, 18.0),
                TabStripOrientation::Vertical => (60.0, pos),
            };
            let (leading, trailing) = match orientation {
                TabStripOrientation::Horizontal => (InsertEdge::Left, InsertEdge::Right),
                TabStripOrientation::Vertical => (InsertEdge::Top, InsertEdge::Bottom),
            };

            // Layout: [U0(0..100), GA_hdr(104..144), A0(148..248), U1(252..352),
            //          GB_hdr(356..396), B0(400..500), B1(504..604)]
            let views = [
                make_view(0, None),
                make_view(1, Some(ga)),
                make_view(2, None),
                make_view(3, Some(gb)),
                make_view(4, Some(gb)),
            ];
            let refs: Vec<&TabItemView> = views.iter().collect();
            let tab_rects = vec![
                (TabId(0), make_rect(0.0, 100.0)),   // mid 50
                (TabId(1), make_rect(148.0, 100.0)), // mid 198, end 248
                (TabId(2), make_rect(252.0, 100.0)), // mid 302, end 352
                (TabId(3), make_rect(400.0, 100.0)), // mid 450, end 500
                (TabId(4), make_rect(504.0, 100.0)), // mid 554, end 604
            ];
            let group_rects = vec![(ga, make_rect(104.0, 40.0)), (gb, make_rect(356.0, 40.0))];
            let group_of = |id: TabId| views.iter().find(|t| t.id == id).and_then(|t| t.group_id);

            // 1. Drag ungrouped U0 into 1-tab group GA:
            //    - On GA header (pos=120) -> joins GA at slot 1, colored bar on A0's leading edge.
            let t = resolve_in_strip_drag_target(
                TabId(0),
                pt(120.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("header join");
            assert_eq!(t.visual_slot, 1);
            assert_eq!(t.target_group, Some(ga));
            let (hi, anchor, color) =
                compute_live_drag_feedback(&refs, &groups, None, Some(t), orientation);
            assert_eq!(hi, Some(ga));
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 1,
                    edge: leading
                })
            );
            assert_eq!(color, Some(color_a));

            //    - Trailing half of 1-tab group's member A0 (pos=220, inside [104, 248]) -> joins GA at slot 2!
            let t = resolve_in_strip_drag_target(
                TabId(0),
                pt(220.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("1-tab trailing half join");
            assert_eq!(t.visual_slot, 2);
            assert_eq!(t.target_group, Some(ga));
            let (hi, anchor, color) =
                compute_live_drag_feedback(&refs, &groups, None, Some(t), orientation);
            assert_eq!(hi, Some(ga));
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 1,
                    edge: trailing
                })
            );
            assert_eq!(color, Some(color_a));

            //    - Past A0's trailing edge into U1 (pos=260, > 248) -> ungrouped, neutral accent bar!
            let t = resolve_in_strip_drag_target(
                TabId(0),
                pt(260.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("outside GA trailing");
            assert_eq!(t.visual_slot, 2);
            assert_eq!(t.target_group, None);
            let (hi, anchor, color) =
                compute_live_drag_feedback(&refs, &groups, None, Some(t), orientation);
            assert_eq!(hi, None);
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 2,
                    edge: leading
                })
            );
            assert_eq!(color, None);

            // 2. Drag ungrouped U1 before GA header (pos=98, < 104) -> stays ungrouped with neutral bar before GA header!
            let t = resolve_in_strip_drag_target(
                TabId(2),
                pt(98.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("before GA header");
            assert_eq!(t.visual_slot, 1);
            assert_eq!(t.target_group, None);
            let (hi, anchor, color) =
                compute_live_drag_feedback(&refs, &groups, None, Some(t), orientation);
            assert_eq!(hi, None);
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::BeforeGroupHeader { group_id: ga })
            );
            assert_eq!(color, None);

            // 3. Drag grouped B0 out past GB's leading edge (pos=350, < 356) -> ungroups with neutral bar!
            let t = resolve_in_strip_drag_target(
                TabId(3),
                pt(350.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("B0 out past leading edge");
            assert_eq!(t.visual_slot, 3);
            assert_eq!(t.target_group, None);
            let (hi, anchor, color) =
                compute_live_drag_feedback(&refs, &groups, None, Some(t), orientation);
            assert_eq!(hi, None);
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::BeforeGroupHeader { group_id: gb })
            );
            assert_eq!(color, None);

            // 4. Drag grouped B1 out past GB's trailing edge (pos=615, > 604) -> ungroups with neutral bar!
            let t = resolve_in_strip_drag_target(
                TabId(4),
                pt(615.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("B1 out past trailing edge");
            assert_eq!(t.visual_slot, 5);
            assert_eq!(t.target_group, None);
            let (hi, anchor, color) =
                compute_live_drag_feedback(&refs, &groups, None, Some(t), orientation);
            assert_eq!(hi, None);
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 4,
                    edge: trailing
                })
            );
            assert_eq!(color, None);

            // 5. Drag grouped B0 within GB onto B1's trailing half (pos=580, <= 604) -> stays in GB with purple bar!
            let t = resolve_in_strip_drag_target(
                TabId(3),
                pt(580.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("B0 reorder inside GB");
            assert_eq!(t.visual_slot, 5);
            assert_eq!(t.target_group, Some(gb));
            let (hi, anchor, color) =
                compute_live_drag_feedback(&refs, &groups, None, Some(t), orientation);
            assert_eq!(hi, Some(gb));
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 4,
                    edge: trailing
                })
            );
            assert_eq!(color, Some(color_b));

            // 6. Drag grouped A0 directly onto GB's interior (pos=490, between B0 and B1) -> moves into GB with purple bar!
            let t = resolve_in_strip_drag_target(
                TabId(1),
                pt(490.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("A0 into GB interior");
            assert_eq!(t.visual_slot, 4);
            assert_eq!(t.target_group, Some(gb));
            let (hi, anchor, color) =
                compute_live_drag_feedback(&refs, &groups, None, Some(t), orientation);
            assert_eq!(hi, Some(gb));
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 4,
                    edge: leading
                })
            );
            assert_eq!(color, Some(color_b));
        }
    }

    #[test]
    fn edge_drag_single_tab_group_join_from_before_and_after_and_edge_ungroup_both_modes() {
        use super::super::{TabGroupView, TabItemView};

        let ga = TabGroupId(10);
        let gc = TabGroupId(30);
        let color_a = cpui::Color::hex(TabColor::Green.hex());
        let groups = [
            TabGroupView {
                id: ga,
                name: "Solo".to_string(),
                color: TabColor::Green,
                collapsed: false,
                tab_count: 1,
                contains_active_tab: false,
            },
            TabGroupView {
                id: gc,
                name: "Collapsed".to_string(),
                color: TabColor::Orange,
                collapsed: true,
                tab_count: 2,
                contains_active_tab: false,
            },
        ];
        let make_view = |id: u64, group_id: Option<TabGroupId>| TabItemView {
            id: TabId(id),
            title: format!("T{id}"),
            detail: String::new(),
            color: None,
            group_id,
            is_ssh: false,
            active: id == 0,
            alive: true,
            connecting: false,
            hidden: false,
        };

        for orientation in [
            TabStripOrientation::Horizontal,
            TabStripOrientation::Vertical,
        ] {
            let make_rect = |start: f32, len: f32| match orientation {
                TabStripOrientation::Horizontal => Rect::new(start, 4.0, len, 28.0),
                TabStripOrientation::Vertical => Rect::new(4.0, start, 190.0, len),
            };
            let pt = |pos: f32| match orientation {
                TabStripOrientation::Horizontal => (pos, 18.0),
                TabStripOrientation::Vertical => (60.0, pos),
            };
            let forgiveness_pt = |pos: f32| match orientation {
                TabStripOrientation::Horizontal => (pos, TITLEBAR_HEIGHT + 12.0),
                TabStripOrientation::Vertical => (210.0, pos),
            };
            let (leading, trailing) = match orientation {
                TabStripOrientation::Horizontal => (InsertEdge::Left, InsertEdge::Right),
                TabStripOrientation::Vertical => (InsertEdge::Top, InsertEdge::Bottom),
            };

            // Layout: [U0(0..100), GA_hdr(104..144), A0(148..248), U1(252..352), U2(356..456), GC_pill(460..484)]
            let views = [
                make_view(0, None),
                make_view(1, Some(ga)),
                make_view(2, None),
                make_view(3, None),
            ];
            let refs: Vec<&TabItemView> = views.iter().collect();
            let tab_rects = vec![
                (TabId(0), make_rect(0.0, 100.0)),   // mid 50
                (TabId(1), make_rect(148.0, 100.0)), // mid 198, end 248
                (TabId(2), make_rect(252.0, 100.0)), // mid 302, end 352
                (TabId(3), make_rect(356.0, 100.0)), // mid 406, end 456
            ];
            let group_rects = vec![(ga, make_rect(104.0, 40.0)), (gc, make_rect(460.0, 24.0))];
            let group_of = |id: TabId| views.iter().find(|t| t.id == id).and_then(|t| t.group_id);

            // (a) Dragging ungrouped tab onto right/bottom half of 1-tab group A0 (pos = 225)
            //     joins GA whether dragged from BEFORE (U0), immediately AFTER (U1), or further AFTER (U2).
            for dragged in [TabId(0), TabId(2), TabId(3)] {
                let target = resolve_in_strip_drag_target(
                    dragged,
                    pt(225.0),
                    &tab_rects,
                    &group_rects,
                    group_of,
                    orientation,
                )
                .expect("join 1-tab group on trailing half");
                assert_eq!(target.visual_slot, 2);
                assert_eq!(target.target_group, Some(ga));
                let (hi, anchor, color) =
                    compute_live_drag_feedback(&refs, &groups, None, Some(target), orientation);
                assert_eq!(hi, Some(ga));
                assert_eq!(
                    anchor,
                    Some(InsertionBarAnchor::Tab {
                        vis_idx: 1,
                        edge: trailing,
                    })
                );
                assert_eq!(color, Some(color_a));
            }

            // Dragging U1 (after GA) onto A0's leading half (pos = 170) or header (pos = 120) joins GA at slot 1.
            for pos in [120.0, 170.0] {
                let target = resolve_in_strip_drag_target(
                    TabId(2),
                    pt(pos),
                    &tab_rects,
                    &group_rects,
                    group_of,
                    orientation,
                )
                .expect("join 1-tab group on leading half/header from after");
                assert_eq!(target.visual_slot, 1);
                assert_eq!(target.target_group, Some(ga));
                let (hi, anchor, color) =
                    compute_live_drag_feedback(&refs, &groups, None, Some(target), orientation);
                assert_eq!(hi, Some(ga));
                assert_eq!(
                    anchor,
                    Some(InsertionBarAnchor::Tab {
                        vis_idx: 1,
                        edge: leading,
                    })
                );
                assert_eq!(color, Some(color_a));
            }

            // (b) Dragging sole grouped tab A0 past GA's leading edge (pos = 100 < 104) cleanly ungroups with neutral bar.
            let target_lead = resolve_in_strip_drag_target(
                TabId(1),
                pt(100.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("ungroup sole tab past leading edge");
            assert_eq!(target_lead.visual_slot, 1);
            assert_eq!(target_lead.target_group, None);
            let (hi, anchor, color) =
                compute_live_drag_feedback(&refs, &groups, None, Some(target_lead), orientation);
            assert_eq!(hi, None);
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::BeforeGroupHeader { group_id: ga })
            );
            assert_eq!(color, None);

            // (b) Dragging sole grouped tab A0 past GA's trailing edge into U1's leading half (pos = 270 > 248) cleanly ungroups with neutral bar.
            let target_trail = resolve_in_strip_drag_target(
                TabId(1),
                pt(270.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("ungroup sole tab past trailing edge");
            assert_eq!(target_trail.visual_slot, 2);
            assert_eq!(target_trail.target_group, None);
            let (hi, anchor, color) =
                compute_live_drag_feedback(&refs, &groups, None, Some(target_trail), orientation);
            assert_eq!(hi, None);
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 2,
                    edge: leading,
                })
            );
            assert_eq!(color, None);

            // Dragging inside the forgiveness band over collapsed group GC still targets GC cleanly.
            let target_collapsed = resolve_in_strip_drag_target(
                TabId(0),
                forgiveness_pt(472.0),
                &tab_rects,
                &group_rects,
                group_of,
                orientation,
            )
            .expect("collapsed group hit inside forgiveness band");
            assert!(target_collapsed.on_collapsed_group);
            assert_eq!(target_collapsed.target_group, Some(gc));
        }
    }

    #[test]
    fn cross_window_hit_test_and_live_feedback_match_edge_group_semantics_for_single_tab_and_collapsed_groups()
     {
        use super::super::{TabGroupView, TabItemView};

        let win_a = Window::MAIN;
        let win_b = Window::named(("termc-window", 2u64));
        let ga = TabGroupId(10); // 1-tab expanded group
        let gc = TabGroupId(20); // 1-tab collapsed group
        let gb = TabGroupId(30); // 2-tab expanded group
        let color_a = cpui::Color::hex(TabColor::Green.hex());
        let color_c = cpui::Color::hex(TabColor::Orange.hex());
        let color_b = cpui::Color::hex(TabColor::Purple.hex());

        let groups = [
            TabGroupView {
                id: ga,
                name: "Solo".to_string(),
                color: TabColor::Green,
                collapsed: false,
                tab_count: 1,
                contains_active_tab: false,
            },
            TabGroupView {
                id: gc,
                name: "Hidden".to_string(),
                color: TabColor::Orange,
                collapsed: true,
                tab_count: 1,
                contains_active_tab: false,
            },
            TabGroupView {
                id: gb,
                name: "Multi".to_string(),
                color: TabColor::Purple,
                collapsed: false,
                tab_count: 2,
                contains_active_tab: false,
            },
        ];
        let make_view = |id: u64, group_id: Option<TabGroupId>| TabItemView {
            id: TabId(id),
            title: format!("T{id}"),
            detail: String::new(),
            color: None,
            group_id,
            is_ssh: false,
            active: id == 0,
            alive: true,
            connecting: false,
            hidden: false,
        };
        let visible_views = [
            make_view(0, None),     // U0
            make_view(1, Some(ga)), // A0 (sole member of GA)
            make_view(2, None),     // U1
            make_view(4, Some(gb)), // B0
            make_view(5, Some(gb)), // B1
        ];
        let refs: Vec<&TabItemView> = visible_views.iter().collect();
        let tab_groups = vec![
            (TabId(1), ga),
            (TabId(3), gc), // collapsed member (not in tab_rects)
            (TabId(4), gb),
            (TabId(5), gb),
        ];

        for (orientation, scale) in [
            (TabStripOrientation::Horizontal, 1.0_f32),
            (TabStripOrientation::Horizontal, 1.5_f32),
            (TabStripOrientation::Vertical, 1.0_f32),
        ] {
            let make_rect = |start: f32, len: f32| match orientation {
                TabStripOrientation::Horizontal => Rect::new(start, 4.0, len, 28.0),
                TabStripOrientation::Vertical => Rect::new(4.0, start, 190.0, len),
            };
            let drop_zone = match orientation {
                TabStripOrientation::Horizontal => TabStripDropZone::HorizontalTitlebar,
                TabStripOrientation::Vertical => TabStripDropZone::VerticalRail {
                    rail_width: 200.0,
                    top: 0.0,
                    bottom: 800.0,
                },
            };
            let (leading, trailing) = match orientation {
                TabStripOrientation::Horizontal => (InsertEdge::Left, InsertEdge::Right),
                TabStripOrientation::Vertical => (InsertEdge::Top, InsertEdge::Bottom),
            };

            // Layout along primary axis:
            // U0(40..140), GA_hdr(144..184), A0(188..288), U1(292..392),
            // GC_collapsed(396..420), GB_hdr(424..464), B0(468..568), B1(572..672)
            let tab_rects = vec![
                (TabId(0), make_rect(40.0, 100.0)),  // mid 90
                (TabId(1), make_rect(188.0, 100.0)), // mid 238, end 288
                (TabId(2), make_rect(292.0, 100.0)), // mid 342, end 392
                (TabId(4), make_rect(468.0, 100.0)), // mid 518, end 568
                (TabId(5), make_rect(572.0, 100.0)), // mid 622, end 672
            ];
            let group_rects = vec![
                (ga, make_rect(144.0, 40.0)),
                (gc, make_rect(396.0, 24.0)),
                (gb, make_rect(424.0, 40.0)),
            ];

            let origin = (1000.0_f32 * scale, 100.0_f32 * scale);
            let screen_pt = |primary_local: f32| match orientation {
                TabStripOrientation::Horizontal => {
                    (origin.0 + primary_local * scale, origin.1 + 18.0 * scale)
                }
                TabStripOrientation::Vertical => {
                    (origin.0 + 60.0 * scale, origin.1 + primary_local * scale)
                }
            };

            let candidates = vec![
                WindowDropCandidate {
                    window: win_a,
                    bounds: Rect::new(0.0, 0.0, 900.0 * scale, 600.0 * scale),
                    scale,
                    tab_rects: sample_tabs(),
                    group_rects: Vec::new(),
                    tab_groups: Vec::new(),
                    drop_zone: TabStripDropZone::HorizontalTitlebar,
                    z_order: 2,
                },
                WindowDropCandidate {
                    window: win_b,
                    bounds: Rect::new(origin.0, origin.1, 900.0 * scale, 800.0 * scale),
                    scale,
                    tab_rects,
                    group_rects,
                    tab_groups: tab_groups.clone(),
                    drop_zone,
                    z_order: 1,
                },
            ];

            // 1. Before GA's header (pos = 138 < 144) -> ungrouped, neutral bar before GA header.
            let hit = hit_test_cross_window_target(win_a, screen_pt(138.0), &candidates)
                .expect("before GA header");
            assert_eq!(
                hit,
                CrossWindowDropTarget {
                    target_window: win_b,
                    insert_slot: 1,
                    target_group: None,
                }
            );
            let (hi, anchor, color) = compute_live_drag_feedback(
                &refs,
                &groups,
                Some((hit.insert_slot, hit.target_group)),
                None,
                orientation,
            );
            assert_eq!(hi, None);
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::BeforeGroupHeader { group_id: ga })
            );
            assert_eq!(color, None);

            // 2. On 1-tab group GA's pill/header (pos = 164) -> joins GA at slot 1, highlights GA + green bar on A0 leading edge.
            let hit = hit_test_cross_window_target(win_a, screen_pt(164.0), &candidates)
                .expect("on GA header");
            assert_eq!(
                hit,
                CrossWindowDropTarget {
                    target_window: win_b,
                    insert_slot: 1,
                    target_group: Some(ga),
                }
            );
            let (hi, anchor, color) = compute_live_drag_feedback(
                &refs,
                &groups,
                Some((hit.insert_slot, hit.target_group)),
                None,
                orientation,
            );
            assert_eq!(hi, Some(ga));
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 1,
                    edge: leading,
                })
            );
            assert_eq!(color, Some(color_a));

            // 3. On 1-tab group GA's sole member A0 leading half (pos = 210) -> joins GA at slot 1.
            let hit = hit_test_cross_window_target(win_a, screen_pt(210.0), &candidates)
                .expect("on A0 leading half");
            assert_eq!(hit.insert_slot, 1);
            assert_eq!(hit.target_group, Some(ga));

            // 4. On 1-tab group GA's sole member A0 trailing half (pos = 265) -> joins GA at slot 2, green bar on A0 trailing edge!
            let hit = hit_test_cross_window_target(win_a, screen_pt(265.0), &candidates)
                .expect("on A0 trailing half");
            assert_eq!(
                hit,
                CrossWindowDropTarget {
                    target_window: win_b,
                    insert_slot: 2,
                    target_group: Some(ga),
                }
            );
            let (hi, anchor, color) = compute_live_drag_feedback(
                &refs,
                &groups,
                Some((hit.insert_slot, hit.target_group)),
                None,
                orientation,
            );
            assert_eq!(hi, Some(ga));
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 1,
                    edge: trailing,
                })
            );
            assert_eq!(color, Some(color_a));

            // Confirm evaluate_tab_drop_for_mode preserves target_group in MergeIntoWindow.
            assert_eq!(
                evaluate_tab_drop(
                    &payload(TabId(0)),
                    Some((300.0, 200.0)),
                    (900.0, 600.0),
                    true,
                    &sample_tabs(),
                    Some(hit),
                ),
                TabDropOutcome::MergeIntoWindow {
                    tab_id: TabId(0),
                    target_window: win_b,
                    insert_slot: 2,
                    target_group: Some(ga),
                }
            );

            // 5. Past A0's trailing edge in ungrouped U1 (pos = 310 > 288) -> ungrouped, neutral bar on U1 leading edge.
            let hit = hit_test_cross_window_target(win_a, screen_pt(310.0), &candidates)
                .expect("in ungrouped U1");
            assert_eq!(hit.insert_slot, 2);
            assert_eq!(hit.target_group, None);
            let (hi, anchor, color) = compute_live_drag_feedback(
                &refs,
                &groups,
                Some((hit.insert_slot, hit.target_group)),
                None,
                orientation,
            );
            assert_eq!(hi, None);
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 2,
                    edge: leading,
                })
            );
            assert_eq!(color, None);

            // 6. On collapsed 1-tab group GC's pill/header (pos = 408) -> targets GC, highlights GC pill with GC color and no tab bar.
            let hit = hit_test_cross_window_target(win_a, screen_pt(408.0), &candidates)
                .expect("on collapsed GC header");
            assert_eq!(hit.target_group, Some(gc));
            let (hi, anchor, color) = compute_live_drag_feedback(
                &refs,
                &groups,
                Some((hit.insert_slot, hit.target_group)),
                None,
                orientation,
            );
            assert_eq!(hi, Some(gc));
            assert_eq!(anchor, None);
            assert_eq!(color, Some(color_c));

            // 7. Inside multi-tab group GB between B0 and B1 (pos = 540) -> targets GB at slot 4 with purple bar on B1 leading edge.
            let hit = hit_test_cross_window_target(win_a, screen_pt(540.0), &candidates)
                .expect("inside multi-tab GB");
            assert_eq!(hit.insert_slot, 4);
            assert_eq!(hit.target_group, Some(gb));
            let (hi, anchor, color) = compute_live_drag_feedback(
                &refs,
                &groups,
                Some((hit.insert_slot, hit.target_group)),
                None,
                orientation,
            );
            assert_eq!(hi, Some(gb));
            assert_eq!(
                anchor,
                Some(InsertionBarAnchor::Tab {
                    vis_idx: 4,
                    edge: leading,
                })
            );
            assert_eq!(color, Some(color_b));
        }
    }
}
