//! Multi-window tab drag orchestration: floating drag preview, cross-window
//! Z-order hit-testing, hover-to-raise state machine with edge hysteresis, and
//! drop commitment (in-window reorder, group join/leave, cross-window merge,
//! new-window detach, and single-tab window move).

use std::time::{Duration, Instant};

use cpui::{Rect, Response, Ui, Window};

use crate::tabs::{TabGroupId, TabId, TabManager};
use crate::ui::titlebar::drag::rect_contains_half_open;
use crate::ui::titlebar::{
    CrossWindowDropTarget, DragFeedbackMode, TabDragPayload, TabDropOutcome, TabStripOrientation,
    WindowDropCandidate, compute_moved_window_position, evaluate_tab_drop_for_mode,
    hit_test_cross_window_target, render_tab_drag_preview, should_detach_tab_for_mode,
};

use super::{CrossWindowHover, TermcApp};

/// Minimum cursor travel (in screen pixels) away from the previous raise point
/// needed to bypass [`DRAG_RAISE_EDGE_COOLDOWN`] and immediately switch windows
/// again. Prevents rapid Z-order oscillation if the pointer jitters 1-5px across
/// a shared seam between two adjacent windows right after a raise.
const DRAG_RAISE_EDGE_HYSTERESIS_PX: f32 = 6.0;

/// Short post-raise cooldown window during which tiny (< 6px) boundary jitter
/// right at the previous raise seam is ignored. Larger intentional cursor moves
/// (`>= 6px`) bypass this cooldown immediately for zero perceived lag.
const DRAG_RAISE_EDGE_COOLDOWN: Duration = Duration::from_millis(80);

/// Deduplication & boundary-hysteresis state machine for raising whichever open
/// Termc window is hovered during an active cross-window tab drag.
///
/// - Tracks `active_source` so frames rendered by non-source windows never reset
///   an in-flight drag owned by `source_window`.
/// - Seeds `last_raised_window` to `Some(source_window)` when a drag begins so
///   in-window tab reordering emits zero redundant `SetWindowPos` calls.
/// - Deduplicates repeated frames over the same hovered window (`zero spam`).
/// - Suppresses rapid micro-jitter oscillation at a shared boundary seam while
///   keeping genuine window switches instantaneous (`0ms` lag).
#[derive(Debug, Clone, Default)]
pub(super) struct DragHoverRaiseState {
    active_source: Option<Window>,
    last_raised_window: Option<Window>,
    last_raise_at: Option<Instant>,
    last_raise_cursor: Option<(f32, f32)>,
}

impl DragHoverRaiseState {
    /// Ensure tracking is initialized for an active drag originating in `source_window`.
    /// Resets prior state if a new drag starts (or starts from a different window).
    pub(super) fn ensure_drag_started(&mut self, source_window: Window) {
        if self.active_source != Some(source_window) {
            self.active_source = Some(source_window);
            self.last_raised_window = Some(source_window);
            self.last_raise_at = None;
            self.last_raise_cursor = None;
        }
    }

    /// Reset all drag-raise tracking when the drag ends or is cancelled.
    pub(super) fn reset(&mut self) {
        self.active_source = None;
        self.last_raised_window = None;
        self.last_raise_at = None;
        self.last_raise_cursor = None;
    }

    /// Returns `true` if this state currently tracks an active drag owned by `window`.
    pub(super) fn is_active_for(&self, window: Window) -> bool {
        self.active_source == Some(window)
    }

    /// Most recently raised Termc window during the active drag (initialized to
    /// `source_window` at drag start).
    pub(super) fn last_raised_window(&self) -> Option<Window> {
        self.last_raised_window
    }

    /// Clean up references if a window closes mid-drag.
    pub(super) fn on_window_closed(&mut self, window: Window) {
        if self.active_source == Some(window) {
            self.reset();
        } else if self.last_raised_window == Some(window) {
            self.last_raised_window = None;
            self.last_raise_at = None;
            self.last_raise_cursor = None;
        }
    }

    /// Evaluate whether `hovered` should be raised to the top of Z-order right now.
    ///
    /// Returns `Some(window)` only when:
    /// 1. `hovered` is `Some(window)`,
    /// 2. `window` differs from `last_raised_window` (deduplication), and
    /// 3. the switch is not a micro-jitter bounce within [`DRAG_RAISE_EDGE_HYSTERESIS_PX`]
    ///    and [`DRAG_RAISE_EDGE_COOLDOWN`] of the previous raise.
    ///
    /// Call [`Self::mark_raised`] once the raise actually succeeds so failed OS calls
    /// never poison `last_raised_window`.
    pub(super) fn next_window_to_raise(
        &self,
        hovered: Option<Window>,
        cursor: Option<(f32, f32)>,
        now: Instant,
    ) -> Option<Window> {
        let candidate = hovered?;
        if self.last_raised_window == Some(candidate) {
            return None;
        }
        if let Some(prev_at) = self.last_raise_at {
            let within_cooldown = now.saturating_duration_since(prev_at) < DRAG_RAISE_EDGE_COOLDOWN;
            let near_prev_seam = match (cursor, self.last_raise_cursor) {
                (Some((x, y)), Some((px, py))) => {
                    (x - px).hypot(y - py) < DRAG_RAISE_EDGE_HYSTERESIS_PX
                }
                _ => false,
            };
            if within_cooldown && near_prev_seam {
                return None;
            }
        }
        Some(candidate)
    }

    /// Record that `window` was successfully raised at `cursor` and `now`.
    pub(super) fn mark_raised(&mut self, window: Window, cursor: Option<(f32, f32)>, now: Instant) {
        self.last_raised_window = Some(window);
        self.last_raise_at = Some(now);
        self.last_raise_cursor = cursor;
    }

    /// Convenience helper combining [`Self::next_window_to_raise`] and [`Self::mark_raised`]
    /// for pure-Rust state machine testing.
    #[cfg(test)]
    fn observe_hover(
        &mut self,
        hovered: Option<Window>,
        cursor: Option<(f32, f32)>,
        now: Instant,
    ) -> Option<Window> {
        let window = self.next_window_to_raise(hovered, cursor, now)?;
        self.mark_raised(window, cursor, now);
        Some(window)
    }
}

/// Combined full-window hover and cross-window tab-strip drop hit-test result.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct DragHitTestResult {
    cursor_screen: Option<(f32, f32)>,
    hovered_window: Option<Window>,
    drop_target: Option<CrossWindowDropTarget>,
}

/// Pure-Rust Z-order full-window hover hit-test across all open Termc windows
/// (including `source_window`) in logical screen space.
///
/// Unlike [`hit_test_cross_window_target`], this tests the full window client rect
/// (not only the narrow titlebar/rail band) and uses half-open `[x, x+w) x [y, y+h)`
/// bounds so adjacent snapped windows hand off cleanly at their shared boundary.
fn hit_test_hovered_window(
    cursor_screen: (f32, f32),
    candidates: &[WindowDropCandidate],
) -> Option<Window> {
    candidates
        .iter()
        .filter(|c| rect_contains_half_open(c.bounds, cursor_screen.0, cursor_screen.1))
        .max_by_key(|c| c.z_order)
        .map(|c| c.window)
}

/// Convert a visual insertion slot (`0..=visible_rects.len()`) into an insertion
/// index in `tabs` (`0..=tabs.len()`) for cross-window `attach_tab_at`.
fn visual_slot_to_full_insert_index(
    tabs: &TabManager,
    visible_rects: &[(TabId, Rect)],
    visual_slot: usize,
) -> usize {
    if visual_slot == 0 {
        return 0;
    }
    if visual_slot >= visible_rects.len() {
        return tabs.len();
    }
    let next_id = visible_rects[visual_slot].0;
    tabs.tabs()
        .iter()
        .position(|t| t.id == next_id)
        .unwrap_or_else(|| tabs.len())
}

/// Apply an in-window drag drop of `tab_id` onto `(visual_slot, target_group)`
/// (where `visual_slot` is in `0..=visible_rects.len()`), supporting clean
/// reordering within/across ungrouped tabs and Edge-style dragging into, out of,
/// and between tab groups.
fn apply_in_window_tab_drop_with_group(
    tabs: &mut TabManager,
    visible_rects: &[(TabId, Rect)],
    tab_id: TabId,
    visual_slot: usize,
    target_group: Option<TabGroupId>,
) -> bool {
    let Some(from_full) = tabs.tabs().iter().position(|t| t.id == tab_id) else {
        return false;
    };
    if tabs.len() <= 1 {
        return false;
    }

    let target_full = if visual_slot >= visible_rects.len() {
        tabs.len() - 1
    } else {
        let next_id = visible_rects[visual_slot].0;
        let next_full = tabs
            .tabs()
            .iter()
            .position(|t| t.id == next_id)
            .unwrap_or(tabs.len() - 1);
        if from_full < next_full {
            next_full.saturating_sub(1)
        } else {
            next_full
        }
    };

    match target_group {
        Some(gid) => tabs.drag_tab(tab_id, target_full, Some(gid)),
        None => {
            if tabs.tab_group_id(tab_id).is_some() {
                tabs.drag_tab(tab_id, target_full, None)
            } else {
                tabs.move_tab_to_slot(tab_id, target_full)
            }
        }
    }
}

/// Apply an in-window drag drop of `tab_id` onto `visual_slot` (in `0..=visible_rects.len()`)
/// when only the visual slot is known (infers group membership strictly from adjacent visible tabs).
#[cfg(test)]
fn apply_in_window_tab_drop(
    tabs: &mut TabManager,
    visible_rects: &[(TabId, Rect)],
    tab_id: TabId,
    visual_slot: usize,
) -> bool {
    let prev_id = (visual_slot > 0)
        .then(|| visible_rects[visual_slot - 1].0)
        .filter(|&id| id != tab_id);
    let next_id = visible_rects
        .get(visual_slot)
        .map(|(id, _)| *id)
        .filter(|&id| id != tab_id);
    let prev_group = prev_id.and_then(|id| tabs.tab_group_id(id));
    let next_group = next_id.and_then(|id| tabs.tab_group_id(id));
    let src_group = tabs.tab_group_id(tab_id);

    let inferred_group = if let Some(target_group) = prev_group
        && prev_group == next_group
    {
        Some(target_group)
    } else if let Some(sg) = src_group
        && (prev_group == Some(sg) || next_group == Some(sg))
    {
        Some(sg)
    } else {
        None
    };

    apply_in_window_tab_drop_with_group(tabs, visible_rects, tab_id, visual_slot, inferred_group)
}

impl TermcApp {
    /// Look up the native Win32 HWND (if any) for an open, non-closing Termc window.
    fn window_native_hwnd(&self, target: Window) -> Option<usize> {
        if target == self.active_window {
            (!self.window.is_closing()).then_some(self.window.geometry.native_hwnd)
        } else {
            self.inactive_windows
                .get(&target)
                .filter(|s| !s.is_closing())
                .map(|s| s.geometry.native_hwnd)
        }
    }

    /// Advance `target`'s logical Z-order counter so offscreen / pure-Rust Z-order
    /// hit-testing stays synchronized after raising a window.
    fn bump_window_z_order(&mut self, target: Window) {
        self.z_order_seq += 1;
        let next_z = self.z_order_seq;
        if target == self.active_window {
            self.window.geometry.z_order = next_z;
        } else if let Some(state) = self.inactive_windows.get_mut(&target) {
            state.geometry.z_order = next_z;
        }
    }

    /// Raise `target` to the top of Z-order during an active tab drag without
    /// activating it, stealing keyboard focus, or breaking Win32 mouse capture.
    fn raise_window_for_drag(&mut self, target: Window) -> bool {
        let Some(native_hwnd) = self.window_native_hwnd(target) else {
            return false;
        };

        #[cfg(windows)]
        if native_hwnd != 0 && !crate::windows_hit_test::raise_window_no_activate(native_hwnd) {
            return false;
        }
        #[cfg(not(windows))]
        let _ = native_hwnd;

        self.bump_window_z_order(target);
        true
    }

    /// Resolve both:
    /// 1. Which open Termc window (full window rect, including `self.active_window`)
    ///    is topmost under the current drag cursor (for hover-to-raise), and
    /// 2. Whether the cursor is also inside another open Termc window's active tab
    ///    strip (horizontal titlebar OR vertical rail) for cross-window merge.
    ///
    /// Uses native Win32 Z-order hit-testing when real HWNDs are attached and
    /// pure-Rust logical Z-order hit-testing offscreen / on non-Windows hosts.
    fn resolve_drag_hit_test(&self, ui: &Ui<'_>) -> DragHitTestResult {
        if self.inactive_windows.is_empty() {
            return DragHitTestResult::default();
        }

        #[cfg(windows)]
        if self.window.geometry.native_hwnd != 0 {
            let mut entries = Vec::with_capacity(1 + self.inactive_windows.len());
            if !self.window.is_closing() {
                entries.push(crate::windows_hit_test::NativeWindowEntry {
                    window: self.active_window,
                    hwnd: self.window.geometry.native_hwnd,
                    fallback_scale: self.window.geometry.scale,
                    tab_rects: &self.window.tab_strip_rects,
                    group_rects: &self.window.group_header_rects,
                    tab_groups: self.window.tab_group_memberships(),
                    drop_zone: self.window.active_drop_zone(),
                });
            }
            for (&win, state) in &self.inactive_windows {
                if !state.is_closing() && state.geometry.native_hwnd != 0 {
                    entries.push(crate::windows_hit_test::NativeWindowEntry {
                        window: win,
                        hwnd: state.geometry.native_hwnd,
                        fallback_scale: state.geometry.scale,
                        tab_rects: &state.tab_strip_rects,
                        group_rects: &state.group_header_rects,
                        tab_groups: state.tab_group_memberships(),
                        drop_zone: state.active_drop_zone(),
                    });
                }
            }
            return match crate::windows_hit_test::hit_test_native_drag(self.active_window, &entries)
            {
                Some(hit) => DragHitTestResult {
                    cursor_screen: Some(hit.cursor_screen),
                    hovered_window: hit.hovered_window,
                    drop_target: hit.drop_target,
                },
                None => DragHitTestResult::default(),
            };
        }

        let Some((px, py)) = ui.pointer() else {
            return DragHitTestResult::default();
        };
        let source_bounds = self.window.geometry.bounds;
        let cursor_screen = (source_bounds.x + px, source_bounds.y + py);
        let mut candidates = Vec::with_capacity(1 + self.inactive_windows.len());
        if !self.window.is_closing() {
            candidates.push(WindowDropCandidate {
                window: self.active_window,
                bounds: source_bounds,
                scale: 1.0,
                tab_rects: self.window.tab_strip_rects.clone(),
                group_rects: self.window.group_header_rects.clone(),
                tab_groups: self.window.tab_group_memberships(),
                drop_zone: self.window.active_drop_zone(),
                z_order: self.window.geometry.z_order,
            });
        }
        for (&win, state) in &self.inactive_windows {
            if !state.is_closing() {
                candidates.push(WindowDropCandidate {
                    window: win,
                    bounds: state.geometry.bounds,
                    scale: 1.0,
                    tab_rects: state.tab_strip_rects.clone(),
                    group_rects: state.group_header_rects.clone(),
                    tab_groups: state.tab_group_memberships(),
                    drop_zone: state.active_drop_zone(),
                    z_order: state.geometry.z_order,
                });
            }
        }
        DragHitTestResult {
            cursor_screen: Some(cursor_screen),
            hovered_window: hit_test_hovered_window(cursor_screen, &candidates),
            drop_target: hit_test_cross_window_target(
                self.active_window,
                cursor_screen,
                &candidates,
            ),
        }
    }

    /// Track live cross-window hover-to-raise & drop highlight, render the floating
    /// drag preview, and commit reorder / group drop / cross-window merge / new-window
    /// detach / single-tab window move when released in both Horizontal & Vertical modes.
    pub(super) fn finish_tab_drag(&mut self, ui: &mut Ui<'_>, root_resp: &Response) {
        let orientation = if self.window.vertical_tabs {
            TabStripOrientation::Vertical
        } else {
            TabStripOrientation::Horizontal
        };
        let rail_width = self.window.effective_vertical_rail_width();

        let dropped_outside = ui.take_dropped_outside::<TabDragPayload>();
        let was_outside = dropped_outside.is_some();
        let dropped =
            dropped_outside.or_else(|| ui.drop_target::<TabDragPayload>(root_resp).drop());

        if let Some(payload) = dropped {
            let hit = self.resolve_drag_hit_test(ui);
            let last_raised = self.drag_hover_raise.last_raised_window();
            if self.drag_hover_raise.is_active_for(self.active_window) {
                self.drag_hover_raise.reset();
            }
            let cleared_hover = self
                .cross_window_hover
                .is_some_and(|h| h.source_window == self.active_window);
            if cleared_hover {
                self.cross_window_hover = None;
                ui.waker().wake();
            }

            let outcome = evaluate_tab_drop_for_mode(
                &payload,
                ui.pointer(),
                ui.window_size(),
                was_outside,
                &self.window.tab_strip_rects,
                &self.window.group_header_rects,
                |id| self.window.tabs.tab_group_id(id),
                self.window.tabs.len(),
                orientation,
                rail_width,
                hit.drop_target,
            );
            match outcome {
                TabDropOutcome::MergeIntoWindow {
                    tab_id,
                    target_window,
                    insert_slot,
                    target_group,
                } => {
                    let full_slot =
                        self.inactive_windows
                            .get(&target_window)
                            .map_or(0, |target_state| {
                                visual_slot_to_full_insert_index(
                                    &target_state.tabs,
                                    &target_state.tab_strip_rects,
                                    insert_slot,
                                )
                            });
                    self.merge_tab_into_window(tab_id, target_window, full_slot, target_group, ui);
                }
                TabDropOutcome::DropOnGroup { tab_id, group_id } => {
                    // Prepend to the group's start (`0` clamps to `g_start`).
                    if self.window.tabs.drag_tab(tab_id, 0, Some(group_id)) {
                        self.window.viewport.request_focus();
                    }
                    if last_raised.is_some_and(|w| w != self.active_window) {
                        self.raise_window_for_drag(self.active_window);
                    }
                }
                TabDropOutcome::Reorder {
                    tab_id,
                    visual_slot,
                    target_group,
                    ..
                } => {
                    let visible_rects = self.window.tab_strip_rects.clone();
                    if apply_in_window_tab_drop_with_group(
                        &mut self.window.tabs,
                        &visible_rects,
                        tab_id,
                        visual_slot,
                        target_group,
                    ) {
                        self.window.viewport.request_focus();
                    }
                    if last_raised.is_some_and(|w| w != self.active_window) {
                        self.raise_window_for_drag(self.active_window);
                    }
                }
                TabDropOutcome::Detach {
                    tab_id,
                    drop_pointer,
                } => {
                    self.detach_tab_to_new_window(tab_id, drop_pointer, ui);
                }
                TabDropOutcome::MoveWindow {
                    drop_pointer,
                    grab_offset,
                } => {
                    let monitor_areas: Vec<Rect> =
                        ui.monitors().iter().map(|m| m.work_area).collect();
                    if let Some((nx, ny)) = compute_moved_window_position(
                        ui.window_position(),
                        ui.window_size(),
                        drop_pointer,
                        grab_offset,
                        &monitor_areas,
                    ) {
                        if ui.window_maximized() {
                            ui.set_window_maximized(false);
                        }
                        ui.set_window_position(nx, ny);
                        self.window.geometry.bounds.x = nx;
                        self.window.geometry.bounds.y = ny;
                    }
                    if last_raised.is_some_and(|w| w != self.active_window) {
                        self.raise_window_for_drag(self.active_window);
                    }
                    self.window.viewport.request_focus();
                }
                TabDropOutcome::NoOp => {
                    if last_raised.is_some_and(|w| w != self.active_window) {
                        self.raise_window_for_drag(self.active_window);
                    }
                }
            }
            return;
        }

        if let Some(payload) = ui.drag_payload::<TabDragPayload>().cloned() {
            self.drag_hover_raise
                .ensure_drag_started(self.active_window);
            let hit = self.resolve_drag_hit_test(ui);
            let now = Instant::now();
            if let Some(window_to_raise) = self.drag_hover_raise.next_window_to_raise(
                hit.hovered_window,
                hit.cursor_screen,
                now,
            ) && self.raise_window_for_drag(window_to_raise)
            {
                self.drag_hover_raise
                    .mark_raised(window_to_raise, hit.cursor_screen, now);
                ui.waker().wake();
            }

            let next_hover = hit.drop_target.map(|t| CrossWindowHover {
                source_window: self.active_window,
                target: t,
            });
            if self.cross_window_hover != next_hover {
                self.cross_window_hover = next_hover;
                ui.waker().wake();
            }

            let mode = if hit.drop_target.is_some() {
                DragFeedbackMode::MergeIntoWindow
            } else if self.window.tabs.len() <= 1 {
                DragFeedbackMode::MoveWindow
            } else if should_detach_tab_for_mode(
                ui.pointer(),
                ui.window_size(),
                ui.drag_outside_window(),
                self.window.tabs.len(),
                orientation,
                rail_width,
            ) {
                DragFeedbackMode::DetachNewWindow
            } else {
                DragFeedbackMode::Reorder
            };
            render_tab_drag_preview(ui, &payload, mode);
        } else {
            if self.drag_hover_raise.is_active_for(self.active_window) {
                let last_raised = self.drag_hover_raise.last_raised_window();
                self.drag_hover_raise.reset();
                // If Escape cancelled the drag while the source window still holds
                // keyboard focus, restore the source window back to top so it isn't
                // left focused behind a previously hovered Termc window.
                if ui.window_focused() && last_raised.is_some_and(|w| w != self.active_window) {
                    self.raise_window_for_drag(self.active_window);
                }
            }
            if self
                .cross_window_hover
                .is_some_and(|h| h.source_window == self.active_window)
            {
                self.cross_window_hover = None;
                ui.waker().wake();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{PtySize, SessionBackend, SessionEvent, ShellProfile};
    use crate::tabs::TabColor;
    use crate::terminal::state::{GridSize, TerminalState};
    use crate::ui::titlebar::{TabGroupView, TabItemView};

    struct DummyBackend;
    impl SessionBackend for DummyBackend {
        fn write(&self, _data: &[u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn resize(&self, _size: PtySize) -> std::io::Result<()> {
            Ok(())
        }
        fn try_recv(&self) -> Option<SessionEvent> {
            None
        }
        fn is_alive(&self) -> bool {
            true
        }
        fn close(&self) {}
    }

    fn add_dummy(mgr: &mut TabManager, name: &str) -> TabId {
        let shell = ShellProfile {
            id: name.to_string(),
            name: name.to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let term = TerminalState::new(
            name.to_string(),
            GridSize::new(80, 24),
            Box::new(DummyBackend),
        );
        mgr.add_tab(shell, term)
    }

    fn visible_rects_for(mgr: &TabManager) -> Vec<(TabId, Rect)> {
        mgr.tabs()
            .iter()
            .filter(|t| !mgr.tab_is_hidden(t))
            .enumerate()
            .map(|(i, t)| (t.id, Rect::new(0.0, i as f32 * 36.0, 200.0, 32.0)))
            .collect()
    }

    #[test]
    fn apply_in_window_tab_drop_reorders_and_drags_into_and_out_of_groups() {
        let mut mgr = TabManager::new();
        let t0 = add_dummy(&mut mgr, "T0");
        let t1 = add_dummy(&mut mgr, "T1");
        let t2 = add_dummy(&mut mgr, "T2");
        let t3 = add_dummy(&mut mgr, "T3");

        let g = mgr
            .create_group_with_tab(t0, "Work", Some(TabColor::Blue))
            .unwrap();
        assert!(mgr.add_tab_to_group(t1, g));
        // Order: [t0(G), t1(G), t2, t3]

        // 1. Reorder t0 inside G to after t1 (visual slot 2, right between t1 and t2):
        //    stays in G as [t1(G), t0(G), t2, t3].
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop(&mut mgr, &vis, t0, 2));
        let ids: Vec<TabId> = mgr.tabs().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![t1, t0, t2, t3]);
        assert_eq!(mgr.tab_group_id(t0), Some(g));
        assert_eq!(mgr.tab_group_id(t1), Some(g));

        // 2. Drag ungrouped t3 between t1(G) and t0(G) (visual slot 1) -> joins G!
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop(&mut mgr, &vis, t3, 1));
        assert_eq!(mgr.tab_group_id(t3), Some(g));
        assert_eq!(mgr.group_tab_count(g), 3);

        // 3. Drag grouped t3 past ungrouped t2 to the end -> leaves G!
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop(&mut mgr, &vis, t3, vis.len()));
        assert_eq!(mgr.tab_group_id(t3), None);
        assert_eq!(mgr.group_tab_count(g), 2);

        // 4. Visual slot mapping skips hidden tabs inside a collapsed group cleanly.
        assert!(mgr.select_tab(t2));
        assert!(mgr.set_group_collapsed(g, true));
        let vis = visible_rects_for(&mgr);
        assert_eq!(vis.len(), 2); // only t2, t3 visible
        assert_eq!(visual_slot_to_full_insert_index(&mgr, &vis, 0), 0);
        assert_eq!(visual_slot_to_full_insert_index(&mgr, &vis, 1), 3);
        assert_eq!(visual_slot_to_full_insert_index(&mgr, &vis, 2), 4);
    }

    #[test]
    fn apply_in_window_tab_drop_joins_exact_interior_index_keeps_boundary_ungrouped_and_ungroups_outward()
     {
        let mut mgr = TabManager::new();
        let u0 = add_dummy(&mut mgr, "U0");
        let g0 = add_dummy(&mut mgr, "G0");
        let g1 = add_dummy(&mut mgr, "G1");
        let g2 = add_dummy(&mut mgr, "G2");
        let u1 = add_dummy(&mut mgr, "U1");

        let g = mgr
            .create_group_with_tab(g0, "Prod", Some(TabColor::Green))
            .unwrap();
        assert!(mgr.add_tab_to_group(g1, g));
        assert!(mgr.add_tab_to_group(g2, g));
        // Order: [u0, g0(G), g1(G), g2(G), u1]

        // 1. Drag ungrouped u0 into the interior gap between g0 and g1 (visual_slot = 2)
        //    -> joins G at exact position between g0 and g1: [g0, u0, g1, g2, u1].
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop(&mut mgr, &vis, u0, 2));
        let ids: Vec<TabId> = mgr.tabs().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![g0, u0, g1, g2, u1]);
        assert_eq!(mgr.tab_group_id(u0), Some(g));

        // 2. Drag grouped u0 out past ungrouped u1 to the end (visual_slot = 5) -> leaves G cleanly.
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop(&mut mgr, &vis, u0, vis.len()));
        let ids: Vec<TabId> = mgr.tabs().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![g0, g1, g2, u1, u0]);
        assert_eq!(mgr.tab_group_id(u0), None);

        // 3. Drag ungrouped u1 into the interior gap between g1 and g2 (visual_slot = 2)
        //    -> joins G at exact position between g1 and g2: [g0, g1, u1, g2, u0].
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop(&mut mgr, &vis, u1, 2));
        let ids: Vec<TabId> = mgr.tabs().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![g0, g1, u1, g2, u0]);
        assert_eq!(mgr.tab_group_id(u1), Some(g));

        // 4. Drag ungrouped u0 to the left boundary before g0 (visual_slot = 0) -> stays ungrouped!
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop(&mut mgr, &vis, u0, 0));
        let ids: Vec<TabId> = mgr.tabs().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![u0, g0, g1, u1, g2]);
        assert_eq!(mgr.tab_group_id(u0), None);

        // 5. Drag ungrouped u0 to the right boundary after g2 (visual_slot = 5) -> stays ungrouped!
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop(&mut mgr, &vis, u0, vis.len()));
        let ids: Vec<TabId> = mgr.tabs().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![g0, g1, u1, g2, u0]);
        assert_eq!(mgr.tab_group_id(u0), None);
    }

    #[test]
    fn apply_in_window_tab_drop_with_group_covers_single_tab_group_ungroup_edges_and_cross_group() {
        let mut mgr = TabManager::new();
        let u0 = add_dummy(&mut mgr, "U0");
        let a0 = add_dummy(&mut mgr, "A0");
        let b0 = add_dummy(&mut mgr, "B0");
        let b1 = add_dummy(&mut mgr, "B1");
        let ga = mgr
            .create_group_with_tab(a0, "Solo", Some(TabColor::Green))
            .unwrap();
        let gb = mgr
            .create_group_with_tab(b0, "Beta", Some(TabColor::Purple))
            .unwrap();
        assert!(mgr.add_tab_to_group(b1, gb));
        // Order: [u0, a0(GA), b0(GB), b1(GB)]

        // 1. Append ungrouped u0 into 1-tab group GA (visual_slot = 2, target_group = Some(GA)).
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop_with_group(
            &mut mgr,
            &vis,
            u0,
            2,
            Some(ga),
        ));
        assert_eq!(
            mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![a0, u0, b0, b1]
        );
        assert_eq!(mgr.tab_group_id(u0), Some(ga));

        // 2. Drag a0 out past GA's leading edge (visual_slot = 0, target_group = None).
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop_with_group(
            &mut mgr, &vis, a0, 0, None,
        ));
        assert_eq!(
            mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![a0, u0, b0, b1]
        );
        assert_eq!(mgr.tab_group_id(a0), None);
        assert_eq!(mgr.tab_group_id(u0), Some(ga));

        // 3. Drag sole member u0 from GA directly into GB's middle (visual_slot = 3, Some(GB)):
        //    GA is pruned and u0 lands strictly between b0 and b1!
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop_with_group(
            &mut mgr,
            &vis,
            u0,
            3,
            Some(gb),
        ));
        assert!(mgr.group(ga).is_none());
        assert_eq!(
            mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![a0, b0, u0, b1]
        );
        assert_eq!(mgr.tab_group_id(u0), Some(gb));

        // 4. Drag last member b1 out past GB's trailing edge (visual_slot = 4, target_group = None).
        let vis = visible_rects_for(&mgr);
        assert!(apply_in_window_tab_drop_with_group(
            &mut mgr, &vis, b1, 4, None,
        ));
        assert_eq!(
            mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![a0, b0, u0, b1]
        );
        assert_eq!(mgr.tab_group_id(b1), None);
        assert_eq!(mgr.group_tab_count(gb), 2);

        // 5. Reorder inside GB when a collapsed group follows GB: stays inside GB without sliding GB!
        let gc = mgr
            .create_group_with_tab(b1, "Collapsed", Some(TabColor::Red))
            .unwrap();
        assert!(mgr.set_group_collapsed(gc, true));
        assert!(mgr.select_tab(b0));
        let vis = visible_rects_for(&mgr); // [a0, b0, u0] (b1 hidden)
        assert_eq!(vis.len(), 3);
        assert!(apply_in_window_tab_drop_with_group(
            &mut mgr,
            &vis,
            b0,
            3,
            Some(gb),
        ));
        assert_eq!(
            mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![a0, u0, b0, b1]
        );
        assert_eq!(mgr.tab_group_id(b0), Some(gb));
        assert_eq!(mgr.tab_group_id(b1), Some(gc));
    }

    #[test]
    fn edge_drag_end_to_end_live_bar_color_matches_drop_outcome_for_single_and_multi_tab_groups() {
        use crate::ui::titlebar::drag::{compute_live_drag_feedback, resolve_in_strip_drag_target};

        let run_drag_and_verify = |mgr: &mut TabManager,
                                   orientation: TabStripOrientation,
                                   tab_rects: &[(TabId, Rect)],
                                   group_rects: &[(TabGroupId, Rect)],
                                   dragged_id: TabId,
                                   pointer: (f32, f32)| {
            let views: Vec<TabItemView> = mgr
                .tabs()
                .iter()
                .filter(|t| !mgr.tab_is_hidden(t))
                .map(|t| TabItemView {
                    id: t.id,
                    title: mgr.tab_title(t),
                    detail: String::new(),
                    color: t.color,
                    group_id: t.group_id,
                    is_ssh: false,
                    active: false,
                    alive: true,
                    connecting: false,
                    hidden: false,
                })
                .collect();
            let refs: Vec<&TabItemView> = views.iter().collect();
            let group_views: Vec<TabGroupView> = mgr
                .groups()
                .iter()
                .map(|g| TabGroupView {
                    id: g.id,
                    name: g.name.clone(),
                    color: g.color,
                    collapsed: g.collapsed,
                    tab_count: mgr.group_tab_count(g.id),
                    contains_active_tab: false,
                })
                .collect();

            let target = resolve_in_strip_drag_target(
                dragged_id,
                pointer,
                tab_rects,
                group_rects,
                |id| mgr.tab_group_id(id),
                orientation,
            )
            .expect("expected active drag target");
            let (_, _, bar_color) =
                compute_live_drag_feedback(&refs, &group_views, None, Some(target), orientation);
            let payload = TabDragPayload {
                tab_id: dragged_id,
                title: "Tab".to_string(),
                color: None,
                grab_offset: (20.0, 12.0),
            };
            let outcome = evaluate_tab_drop_for_mode(
                &payload,
                Some(pointer),
                (1100.0, 700.0),
                false,
                tab_rects,
                group_rects,
                |id| mgr.tab_group_id(id),
                mgr.len(),
                orientation,
                200.0,
                None,
            );
            match outcome {
                TabDropOutcome::Reorder {
                    tab_id,
                    visual_slot,
                    target_group,
                    ..
                } => {
                    assert!(apply_in_window_tab_drop_with_group(
                        mgr,
                        tab_rects,
                        tab_id,
                        visual_slot,
                        target_group,
                    ));
                }
                other => panic!("expected Reorder outcome, got {other:?}"),
            }

            let actual_group = mgr.tab_group_id(dragged_id);
            let expected_color = actual_group
                .and_then(|gid| mgr.group(gid))
                .map(|g| cpui::Color::hex(g.color.hex()));
            assert_eq!(
                bar_color, expected_color,
                "live insertion-bar color must match actual post-drop group membership"
            );
            actual_group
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

            // (a1) Join 1-tab group on trailing half from BEFORE: [U0, GA_hdr, A0(GA), U1]
            let mut mgr = TabManager::new();
            let u0 = add_dummy(&mut mgr, "U0");
            let a0 = add_dummy(&mut mgr, "A0");
            let u1 = add_dummy(&mut mgr, "U1");
            let ga = mgr
                .create_group_with_tab(a0, "Solo", Some(TabColor::Green))
                .unwrap();
            let tab_rects = vec![
                (u0, make_rect(0.0, 100.0)),
                (a0, make_rect(148.0, 100.0)),
                (u1, make_rect(252.0, 100.0)),
            ];
            let group_rects = vec![(ga, make_rect(104.0, 40.0))];
            assert_eq!(
                run_drag_and_verify(
                    &mut mgr,
                    orientation,
                    &tab_rects,
                    &group_rects,
                    u0,
                    pt(225.0)
                ),
                Some(ga)
            );
            assert_eq!(
                mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
                vec![a0, u0, u1]
            );

            // (a2) Join 1-tab group on trailing half from immediately AFTER: [U0, GA_hdr, A0(GA), U1]
            let mut mgr = TabManager::new();
            let u0 = add_dummy(&mut mgr, "U0");
            let a0 = add_dummy(&mut mgr, "A0");
            let u1 = add_dummy(&mut mgr, "U1");
            let ga = mgr
                .create_group_with_tab(a0, "Solo", Some(TabColor::Green))
                .unwrap();
            let tab_rects = vec![
                (u0, make_rect(0.0, 100.0)),
                (a0, make_rect(148.0, 100.0)),
                (u1, make_rect(252.0, 100.0)),
            ];
            let group_rects = vec![(ga, make_rect(104.0, 40.0))];
            assert_eq!(
                run_drag_and_verify(
                    &mut mgr,
                    orientation,
                    &tab_rects,
                    &group_rects,
                    u1,
                    pt(225.0)
                ),
                Some(ga)
            );
            assert_eq!(
                mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
                vec![u0, a0, u1]
            );

            // (a3) Join 1-tab group on trailing half from further AFTER: [U0, GA_hdr, A0(GA), U1, U2]
            let mut mgr = TabManager::new();
            let u0 = add_dummy(&mut mgr, "U0");
            let a0 = add_dummy(&mut mgr, "A0");
            let u1 = add_dummy(&mut mgr, "U1");
            let u2 = add_dummy(&mut mgr, "U2");
            let ga = mgr
                .create_group_with_tab(a0, "Solo", Some(TabColor::Green))
                .unwrap();
            let tab_rects = vec![
                (u0, make_rect(0.0, 100.0)),
                (a0, make_rect(148.0, 100.0)),
                (u1, make_rect(252.0, 100.0)),
                (u2, make_rect(356.0, 100.0)),
            ];
            let group_rects = vec![(ga, make_rect(104.0, 40.0))];
            assert_eq!(
                run_drag_and_verify(
                    &mut mgr,
                    orientation,
                    &tab_rects,
                    &group_rects,
                    u2,
                    pt(225.0)
                ),
                Some(ga)
            );
            assert_eq!(
                mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
                vec![u0, a0, u2, u1]
            );

            // (b1) Drag sole 1-tab group member past leading edge AND past trailing edge -> ungroups & prunes group.
            for exit_pos in [100.0, 270.0] {
                let mut mgr = TabManager::new();
                let u0 = add_dummy(&mut mgr, "U0");
                let a0 = add_dummy(&mut mgr, "A0");
                let u1 = add_dummy(&mut mgr, "U1");
                let ga = mgr
                    .create_group_with_tab(a0, "Solo", Some(TabColor::Green))
                    .unwrap();
                let tab_rects = vec![
                    (u0, make_rect(0.0, 100.0)),
                    (a0, make_rect(148.0, 100.0)),
                    (u1, make_rect(252.0, 100.0)),
                ];
                let group_rects = vec![(ga, make_rect(104.0, 40.0))];
                assert_eq!(
                    run_drag_and_verify(
                        &mut mgr,
                        orientation,
                        &tab_rects,
                        &group_rects,
                        a0,
                        pt(exit_pos),
                    ),
                    None
                );
                assert!(mgr.group(ga).is_none());
                assert_eq!(
                    mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
                    vec![u0, a0, u1]
                );
            }

            // (b2) Multi-tab group [U0, GA_hdr, A0(GA), A1(GA), A2(GA), U1]:
            //      Every member (first, middle, last) dragged past leading edge (< 104)
            //      OR past trailing edge into adjacent ungrouped U1 (> 456, < 510) ungroups cleanly.
            for (member_idx, exit_pos, expected_order_fn) in [
                (0usize, 100.0f32, [0, 1, 2, 3, 4]), // [U0, A0(None), A1, A2, U1]
                (1, 100.0, [0, 2, 1, 3, 4]),         // [U0, A1(None), A0, A2, U1]
                (2, 100.0, [0, 3, 1, 2, 4]),         // [U0, A2(None), A0, A1, U1]
                (0, 470.0, [0, 2, 3, 1, 4]),         // [U0, A1, A2, A0(None), U1]
                (1, 470.0, [0, 1, 3, 2, 4]),         // [U0, A0, A2, A1(None), U1]
                (2, 470.0, [0, 1, 2, 3, 4]),         // [U0, A0, A1, A2(None), U1]
            ] {
                let mut mgr = TabManager::new();
                let u0 = add_dummy(&mut mgr, "U0");
                let a0 = add_dummy(&mut mgr, "A0");
                let a1 = add_dummy(&mut mgr, "A1");
                let a2 = add_dummy(&mut mgr, "A2");
                let u1 = add_dummy(&mut mgr, "U1");
                let all = [u0, a0, a1, a2, u1];
                let ga = mgr
                    .create_group_with_tab(a0, "Team", Some(TabColor::Blue))
                    .unwrap();
                assert!(mgr.add_tab_to_group(a1, ga));
                assert!(mgr.add_tab_to_group(a2, ga));
                let tab_rects = vec![
                    (u0, make_rect(0.0, 100.0)),
                    (a0, make_rect(148.0, 100.0)),
                    (a1, make_rect(252.0, 100.0)),
                    (a2, make_rect(356.0, 100.0)),
                    (u1, make_rect(460.0, 100.0)),
                ];
                let group_rects = vec![(ga, make_rect(104.0, 40.0))];
                let dragged = [a0, a1, a2][member_idx];
                assert_eq!(
                    run_drag_and_verify(
                        &mut mgr,
                        orientation,
                        &tab_rects,
                        &group_rects,
                        dragged,
                        pt(exit_pos),
                    ),
                    None
                );
                let expected: Vec<TabId> = expected_order_fn.iter().map(|&i| all[i]).collect();
                assert_eq!(
                    mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
                    expected
                );
                assert_eq!(mgr.group_tab_count(ga), 2);
            }
        }
    }

    #[test]
    fn hit_test_hovered_window_covers_full_window_rect_z_order_and_seam_boundaries() {
        use crate::ui::titlebar::TabStripDropZone;

        let win_a = Window::MAIN;
        let win_b = Window::named(("termc-window", 2u64));
        let win_c = Window::named(("termc-window", 3u64));

        let mut candidates = vec![
            WindowDropCandidate {
                window: win_a,
                bounds: Rect::new(0.0, 0.0, 800.0, 600.0),
                scale: 1.0,
                tab_rects: Vec::new(),
                group_rects: Vec::new(),
                tab_groups: Vec::new(),
                drop_zone: TabStripDropZone::HorizontalTitlebar,
                z_order: 3,
            },
            WindowDropCandidate {
                window: win_b,
                bounds: Rect::new(500.0, 0.0, 800.0, 600.0),
                scale: 1.0,
                tab_rects: Vec::new(),
                group_rects: Vec::new(),
                tab_groups: Vec::new(),
                drop_zone: TabStripDropZone::HorizontalTitlebar,
                z_order: 2,
            },
            WindowDropCandidate {
                window: win_c,
                bounds: Rect::new(1300.0, 0.0, 800.0, 600.0),
                scale: 1.0,
                tab_rects: Vec::new(),
                group_rects: Vec::new(),
                tab_groups: Vec::new(),
                drop_zone: TabStripDropZone::HorizontalTitlebar,
                z_order: 1,
            },
            // Zero-sized window rect must be skipped.
            WindowDropCandidate {
                window: Window::named(("termc-window", 99u64)),
                bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
                scale: 1.0,
                tab_rects: Vec::new(),
                group_rects: Vec::new(),
                tab_groups: Vec::new(),
                drop_zone: TabStripDropZone::HorizontalTitlebar,
                z_order: 99,
            },
        ];

        // Hovering deep in win_a's terminal body (y=480, far below titlebar) hits win_a.
        assert_eq!(
            hit_test_hovered_window((200.0, 480.0), &candidates),
            Some(win_a)
        );
        // Overlap between win_a (z=3) and win_b (z=2) hits win_a first.
        assert_eq!(
            hit_test_hovered_window((650.0, 480.0), &candidates),
            Some(win_a)
        );
        // Exposed body of win_b (x=950, y=520) hits win_b even far below its titlebar.
        assert_eq!(
            hit_test_hovered_window((950.0, 520.0), &candidates),
            Some(win_b)
        );
        // After raising win_b above win_a (z=4 > 3), the overlap region now hits win_b!
        candidates[1].z_order = 4;
        assert_eq!(
            hit_test_hovered_window((650.0, 480.0), &candidates),
            Some(win_b)
        );
        // Shared seam between snapped win_b [500, 1300) and win_c [1300, 2100): exact handoff.
        assert_eq!(
            hit_test_hovered_window((1299.5, 300.0), &candidates),
            Some(win_b)
        );
        assert_eq!(
            hit_test_hovered_window((1300.0, 300.0), &candidates),
            Some(win_c)
        );
        // Empty desktop outside all Termc windows returns None.
        assert_eq!(hit_test_hovered_window((2500.0, 300.0), &candidates), None);
    }

    #[test]
    fn drag_hover_raise_deduplicates_switches_across_targets_and_resets_cleanly() {
        let win_a = Window::MAIN;
        let win_b = Window::named(("termc-window", 2u64));
        let win_c = Window::named(("termc-window", 3u64));
        let t0 = Instant::now();

        let mut state = DragHoverRaiseState::default();
        assert!(!state.is_active_for(win_a));
        assert_eq!(state.last_raised_window(), None);

        // Starting a drag seeds last_raised_window to source window so in-window
        // tab reordering produces zero redundant SetWindowPos calls.
        state.ensure_drag_started(win_a);
        assert!(state.is_active_for(win_a));
        assert!(!state.is_active_for(win_b));
        assert_eq!(state.last_raised_window(), Some(win_a));
        assert_eq!(
            state.observe_hover(Some(win_a), Some((120.0, 18.0)), t0),
            None
        );
        assert_eq!(
            state.observe_hover(
                Some(win_a),
                Some((340.0, 22.0)),
                t0 + Duration::from_millis(5)
            ),
            None
        );

        // Hovering another Termc window raises it immediately on the first frame.
        assert_eq!(
            state.observe_hover(
                Some(win_b),
                Some((950.0, 300.0)),
                t0 + Duration::from_millis(10)
            ),
            Some(win_b)
        );
        assert_eq!(state.last_raised_window(), Some(win_b));

        // Staying over win_b across multiple frames is deduplicated (zero spam).
        assert_eq!(
            state.observe_hover(
                Some(win_b),
                Some((960.0, 120.0)),
                t0 + Duration::from_millis(15)
            ),
            None
        );
        assert_eq!(
            state.observe_hover(
                Some(win_b),
                Some((960.0, 18.0)),
                t0 + Duration::from_millis(20)
            ),
            None
        );

        // Passing over empty desktop / foreign app does not raise and keeps win_b cached,
        // so returning to win_b also emits zero redundant raises.
        assert_eq!(
            state.observe_hover(None, Some((1500.0, 18.0)), t0 + Duration::from_millis(25)),
            None
        );
        assert_eq!(
            state.observe_hover(
                Some(win_b),
                Some((980.0, 18.0)),
                t0 + Duration::from_millis(30)
            ),
            None
        );

        // Switching to a second target window win_c raises win_c immediately.
        assert_eq!(
            state.observe_hover(
                Some(win_c),
                Some((1450.0, 200.0)),
                t0 + Duration::from_millis(35)
            ),
            Some(win_c)
        );

        // Moving back over the source window win_a raises win_a back to top.
        assert_eq!(
            state.observe_hover(
                Some(win_a),
                Some((200.0, 200.0)),
                t0 + Duration::from_millis(40)
            ),
            Some(win_a)
        );

        // Failed OS raise (calling next_window_to_raise without mark_raised) must not
        // poison last_raised_window.
        assert_eq!(
            state.next_window_to_raise(
                Some(win_b),
                Some((950.0, 200.0)),
                t0 + Duration::from_millis(45)
            ),
            Some(win_b)
        );
        assert_eq!(state.last_raised_window(), Some(win_a));

        // Closing a non-source last-raised window clears only the cached target.
        state.mark_raised(win_b, Some((950.0, 200.0)), t0 + Duration::from_millis(50));
        state.on_window_closed(win_b);
        assert!(state.is_active_for(win_a));
        assert_eq!(state.last_raised_window(), None);

        // Closing the active source window (or calling reset) resets everything cleanly.
        state.on_window_closed(win_a);
        assert!(!state.is_active_for(win_a));
        assert_eq!(state.last_raised_window(), None);

        state.ensure_drag_started(win_b);
        state.reset();
        assert!(!state.is_active_for(win_b));
        assert_eq!(state.last_raised_window(), None);
    }

    #[test]
    fn drag_hover_raise_edge_hysteresis_blocks_micro_jitter_but_allows_intentional_moves_and_cooldown()
     {
        let win_a = Window::MAIN;
        let win_b = Window::named(("termc-window", 2u64));
        let t0 = Instant::now();

        let mut state = DragHoverRaiseState::default();
        state.ensure_drag_started(win_a);

        // Cross shared seam x=800 from win_a onto win_b -> raises win_b immediately.
        assert_eq!(
            state.observe_hover(Some(win_b), Some((801.0, 200.0)), t0),
            Some(win_b)
        );

        // Micro-jitter 2px back onto win_a 10ms later -> suppressed to prevent boundary flicker.
        assert_eq!(
            state.observe_hover(
                Some(win_a),
                Some((799.0, 200.0)),
                t0 + Duration::from_millis(10)
            ),
            None
        );
        // Still within < 6px of seam at 30ms -> still suppressed.
        assert_eq!(
            state.observe_hover(
                Some(win_a),
                Some((796.0, 202.0)),
                t0 + Duration::from_millis(30)
            ),
            None
        );
        assert_eq!(state.last_raised_window(), Some(win_b));

        // Intentional move >= 6px into win_a bypasses cooldown immediately (0ms lag).
        assert_eq!(
            state.observe_hover(
                Some(win_a),
                Some((790.0, 200.0)),
                t0 + Duration::from_millis(35)
            ),
            Some(win_a)
        );

        // Now cross back onto win_b at (801, 200) at t1, then hold 2px inside win_a
        // until DRAG_RAISE_EDGE_COOLDOWN elapses -> raises win_a once cooldown expires.
        let t1 = t0 + Duration::from_millis(40);
        assert_eq!(
            state.observe_hover(Some(win_b), Some((801.0, 200.0)), t1),
            Some(win_b)
        );
        assert_eq!(
            state.observe_hover(
                Some(win_a),
                Some((799.0, 200.0)),
                t1 + DRAG_RAISE_EDGE_COOLDOWN - Duration::from_millis(1)
            ),
            None
        );
        assert_eq!(
            state.observe_hover(
                Some(win_a),
                Some((799.0, 200.0)),
                t1 + DRAG_RAISE_EDGE_COOLDOWN
            ),
            Some(win_a)
        );
    }
}
