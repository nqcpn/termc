//! Window chrome rendering: top tab titlebar (horizontal & compact vertical modes),
//! Edge-style left vertical tabs rail, right-docked SFTP sidebar, bottom status bar,
//! and unified drag-and-drop / cross-window merge coordination.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cpui::{Rect, Response, Ui, Waker, Window};

use russh::client::Handle;

use crate::i18n::t;
use crate::session::ssh::SshClientHandler;
use crate::sftp::{SftpClient, shell_quote_single};
use crate::tabs::{TabGroupId, TabId, TabManager};
use crate::ui::sftp::{PaneSftpState, SftpSidebarAction, render_sftp_sidebar};
use crate::ui::statusbar::{STATUSBAR_HEIGHT, StatusbarAction, StatusbarView, render_statusbar};
use crate::ui::titlebar::drag::rect_contains_half_open;
use crate::ui::titlebar::{
    CrossWindowDropTarget, DragFeedbackMode, TITLEBAR_HEIGHT, TabDragPayload, TabDropOutcome,
    TabGroupView, TabItemView, TabStripOrientation, TitlebarAction, TitlebarDragContext,
    VERTICAL_RAIL_COLLAPSED_WIDTH, VERTICAL_RAIL_EXPANDED_WIDTH, WindowDropCandidate,
    WindowTargetView, compute_moved_window_position, evaluate_tab_drop_for_mode,
    hit_test_cross_window_target, render_tab_drag_preview, render_titlebar, render_vertical_rail,
    should_detach_tab_for_mode,
};

use super::{CrossWindowHover, TermcApp};

/// Minimum cursor travel (in screen pixels) away from the previous raise point
/// needed to bypass [`DRAG_RAISE_EDGE_COOLDOWN`] and immediately switch windows
/// again. Prevents rapid Z-order oscillation if the pointer jitters 1-5px across
/// a shared seam between two adjacent windows right after a raise.
pub(super) const DRAG_RAISE_EDGE_HYSTERESIS_PX: f32 = 6.0;

/// Short post-raise cooldown window during which tiny (< 6px) boundary jitter
/// right at the previous raise seam is ignored. Larger intentional cursor moves
/// (`>= 6px`) bypass this cooldown immediately for zero perceived lag.
pub(super) const DRAG_RAISE_EDGE_COOLDOWN: Duration = Duration::from_millis(80);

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
    pub(super) fn observe_hover(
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
pub(super) fn hit_test_hovered_window(
    cursor_screen: (f32, f32),
    candidates: &[WindowDropCandidate],
) -> Option<Window> {
    candidates
        .iter()
        .filter(|c| rect_contains_half_open(c.bounds, cursor_screen.0, cursor_screen.1))
        .max_by_key(|c| c.z_order)
        .map(|c| c.window)
}

fn connect_sftp_client(
    sftp_state: &mut PaneSftpState,
    handle: Arc<Handle<SshClientHandler>>,
    runtime: &tokio::runtime::Handle,
    waker: Waker,
) {
    let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        waker.wake();
    });
    sftp_state.loading = true;
    sftp_state.error = None;
    sftp_state.client = Some(SftpClient::connect(handle, runtime, on_event));
}

/// Convert a visual insertion slot (`0..=visible_rects.len()`) into an insertion
/// index in `tabs` (`0..=tabs.len()`) for cross-window `attach_tab_at`.
pub(super) fn visual_slot_to_full_insert_index(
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
pub(super) fn apply_in_window_tab_drop_with_group(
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
pub(super) fn apply_in_window_tab_drop(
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
    fn build_tab_and_group_views(&self) -> (Vec<TabItemView>, Vec<TabGroupView>) {
        let active_idx = self.window.tabs.active_index();
        let active_id = self.window.tabs.active_tab().map(|t| t.id);

        let tab_views: Vec<TabItemView> = self
            .window
            .tabs
            .tabs()
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                let (detail, is_ssh) = self
                    .window
                    .tabs
                    .pane(tab.active_pane)
                    .map(|p| (p.target.detail_label(), p.target.is_ssh()))
                    .unwrap_or_else(|| {
                        (
                            self.services.default_shell.display_name().into_owned(),
                            false,
                        )
                    });
                TabItemView {
                    id: tab.id,
                    title: self.window.tabs.tab_title(tab),
                    detail,
                    color: tab.color,
                    group_id: tab.group_id,
                    is_ssh,
                    active: idx == active_idx,
                    alive: self.window.tabs.tab_is_alive(tab),
                    connecting: self.window.tabs.tab_is_connecting(tab),
                    hidden: self.window.tabs.tab_is_hidden(tab),
                }
            })
            .collect();

        let group_views: Vec<TabGroupView> = self
            .window
            .tabs
            .groups()
            .iter()
            .map(|group| {
                let members = self.window.tabs.group_tabs(group.id);
                let contains_active_tab =
                    active_id.is_some_and(|aid| members.iter().any(|t| t.id == aid));
                TabGroupView {
                    id: group.id,
                    name: group.name.clone(),
                    color: group.color,
                    collapsed: group.collapsed,
                    tab_count: self.window.tabs.group_tab_count(group.id),
                    contains_active_tab,
                }
            })
            .collect();

        (tab_views, group_views)
    }

    pub(super) fn sync_vertical_rail_hover_peek(&mut self, ui: &Ui<'_>) {
        if !self.window.vertical_tabs || !self.window.vertical_rail_collapsed {
            self.window.vertical_rail_hover_peek = false;
            self.window.vertical_rail_expanded_menu_open = false;
            self.window.vertical_rail_peek_suppressed = false;
            return;
        }
        // Keep the hover-peek rail (and therefore the menu host containing any open
        // launcher dropdown, tab/group right-click context menu, or nested submenu) alive
        // while the pointer moves onto menu/submenu items outside the 200px rail.
        // Only menus opened from the expanded (peek overlay) render need this: collapsing
        // to the inline compact rail would unmount the overlay and close the menu.
        if self.window.vertical_rail_expanded_menu_open {
            self.window.vertical_rail_hover_peek = true;
            return;
        }
        let (_, win_h) = ui.window_size();
        let bottom_y = (win_h - STATUSBAR_HEIGHT).max(TITLEBAR_HEIGHT);
        let Some((px, py)) = ui.pointer() else {
            self.window.vertical_rail_hover_peek = false;
            self.window.vertical_rail_peek_suppressed = false;
            return;
        };
        let in_vertical_band = (TITLEBAR_HEIGHT..=bottom_y).contains(&py);
        let over_collapsed_rail = in_vertical_band && px < VERTICAL_RAIL_COLLAPSED_WIDTH;
        let over_expanded_band = in_vertical_band && px <= VERTICAL_RAIL_EXPANDED_WIDTH;

        if self.window.vertical_rail_peek_suppressed {
            // The collapse click happens on the collapse button, which sits inside the
            // collapsed 40px rail. Only lift the suppression once the pointer has left the
            // collapsed rail region; moving right of it within the old 200px band counts.
            if !over_collapsed_rail {
                self.window.vertical_rail_peek_suppressed = false;
            }
            self.window.vertical_rail_hover_peek = false;
            return;
        }

        if self.window.vertical_rail_hover_peek {
            let stay_open = ui.is_dragging() || over_expanded_band;
            self.window.vertical_rail_hover_peek = stay_open;
        } else if over_collapsed_rail {
            self.window.vertical_rail_hover_peek = true;
        }
    }

    pub(super) fn render_top_titlebar(&mut self, ui: &mut Ui<'_>) {
        let (tab_views, group_views) = self.build_tab_and_group_views();
        let active_is_ssh = self
            .window
            .tabs
            .active_pane()
            .is_some_and(|p| p.target.is_ssh());
        let other_windows = self.other_window_targets();
        let incoming_drop = self
            .cross_window_hover
            .filter(|h| h.target.target_window == self.active_window)
            .map(|h| h.target);
        let incoming_drop_slot = incoming_drop.map(|t| t.insert_slot);
        let incoming_drop_group = incoming_drop.and_then(|t| t.target_group);
        let outgoing_merge_target = self
            .cross_window_hover
            .is_some_and(|h| h.source_window == self.active_window);
        let drag_ctx = TitlebarDragContext {
            prev_tab_rects: &self.window.tab_strip_rects,
            prev_group_rects: &self.window.group_header_rects,
            other_windows: &other_windows,
            pending_tab_grab: self.window.pending_tab_grab,
            incoming_drop_slot,
            incoming_drop_group,
            outgoing_merge_target,
        };

        let active_sftp_open = self.window.tabs.active_tab_sftp_open();
        let settings_open = self.window.overlays.settings.open;
        let profiles_active = settings_open
            && self.window.overlays.settings.active_category
                == crate::ui::settings::SettingsCategory::Profiles;
        let settings_active = settings_open && !profiles_active;
        let out = render_titlebar(
            ui,
            &tab_views,
            &group_views,
            self.window.vertical_tabs,
            settings_active,
            profiles_active,
            active_sftp_open,
            active_is_ssh,
            &drag_ctx,
            &self.services.available_shells,
            &self.services.default_shell,
            self.services.profile_store.profiles(),
        );
        #[cfg(test)]
        {
            self.window.profiles_button_rect = out.profiles_button_rect;
            self.window.settings_button_rect = out.settings_button_rect;
            self.window.titlebar_new_tab_button_rect = out.new_tab_button_rect;
            self.window.titlebar_close_button_rect = out.close_button_rect;
        }
        if !self.window.vertical_tabs {
            self.window.tab_strip_rects = out.tab_rects;
            self.window.group_header_rects = out.group_rects;
            self.window.pending_tab_grab = out.pending_tab_grab;
        }
        #[cfg(test)]
        {
            self.window.titlebar_toggle_slot_rect = Some(out.vertical_toggle_slot_rect);
            self.window.titlebar_toggle_button_rect = Some(out.vertical_toggle_button_rect);
        }

        self.handle_titlebar_actions(out.actions, ui);
    }

    pub(super) fn render_left_vertical_rail(&mut self, ui: &mut Ui<'_>, is_overlay: bool) {
        let (tab_views, group_views) = self.build_tab_and_group_views();
        let other_windows = self.other_window_targets();
        let incoming_drop = self
            .cross_window_hover
            .filter(|h| h.target.target_window == self.active_window)
            .map(|h| h.target);
        let incoming_drop_slot = incoming_drop.map(|t| t.insert_slot);
        let incoming_drop_group = incoming_drop.and_then(|t| t.target_group);
        let outgoing_merge_target = self
            .cross_window_hover
            .is_some_and(|h| h.source_window == self.active_window);
        let drag_ctx = TitlebarDragContext {
            prev_tab_rects: &self.window.tab_strip_rects,
            prev_group_rects: &self.window.group_header_rects,
            other_windows: &other_windows,
            pending_tab_grab: self.window.pending_tab_grab,
            incoming_drop_slot,
            incoming_drop_group,
            outgoing_merge_target,
        };

        let expanded_display =
            !self.window.vertical_rail_collapsed || self.window.vertical_rail_hover_peek;
        let out = render_vertical_rail(
            ui,
            &tab_views,
            &group_views,
            self.window.vertical_rail_collapsed,
            expanded_display,
            is_overlay,
            &drag_ctx,
            &self.services.available_shells,
            &self.services.default_shell,
            self.services.profile_store.profiles(),
        );
        self.window.tab_strip_rects = out.tab_rects;
        self.window.group_header_rects = out.group_rects;
        self.window.pending_tab_grab = out.pending_tab_grab;
        self.window.vertical_rail_rect = Some(out.rail_rect);
        #[cfg(test)]
        {
            self.window.vertical_rail_launcher_button_rect = out.launcher_button_rect;
            self.window.vertical_rail_new_tab_button_rect = out.new_tab_button_rect;
            self.window.vertical_rail_toggle_button_rect = Some(out.toggle_button_rect);
        }
        let prev_expanded_menu_open = self.window.vertical_rail_expanded_menu_open;
        self.window.vertical_rail_expanded_menu_open = out.context_menu_open && expanded_display;
        if prev_expanded_menu_open && !self.window.vertical_rail_expanded_menu_open {
            ui.waker().wake();
        }

        self.handle_titlebar_actions(out.actions, ui);
    }

    fn handle_titlebar_actions(&mut self, actions: Vec<TitlebarAction>, ui: &mut Ui<'_>) {
        for action in actions {
            match action {
                TitlebarAction::ToggleVerticalTabs => {
                    self.window.vertical_tabs = !self.window.vertical_tabs;
                    self.window.vertical_rail_hover_peek = false;
                    self.window.vertical_rail_expanded_menu_open = false;
                    self.window.vertical_rail_peek_suppressed = false;
                    if !self.has_blocking_modal(ui) {
                        self.window.viewport.request_focus();
                    }
                }
                TitlebarAction::ToggleVerticalRailCollapsed => {
                    self.window.vertical_rail_collapsed = !self.window.vertical_rail_collapsed;
                    if self.window.vertical_rail_collapsed {
                        self.window.vertical_rail_hover_peek = false;
                        self.window.vertical_rail_peek_suppressed = true;
                    } else {
                        self.window.vertical_rail_hover_peek = false;
                        self.window.vertical_rail_peek_suppressed = false;
                    }
                    if !self.has_blocking_modal(ui) {
                        self.window.viewport.request_focus();
                    }
                }
                TitlebarAction::ToggleSftp => {
                    self.toggle_active_tab_sftp();
                }
                TitlebarAction::SelectTab(id) => {
                    if self.window.overlays.settings.open {
                        self.close_settings(ui);
                    }
                    if self.window.tabs.select_tab(id) {
                        self.window.viewport.clear_selection_drag();
                        self.reset_cursor_blink();
                    }
                    self.window.viewport.request_focus();
                }
                TitlebarAction::KeepTerminalFocus => {
                    if self.window.viewport.terminal_focused && !self.has_blocking_modal(ui) {
                        self.window.viewport.request_focus();
                        ui.waker().wake();
                    }
                }
                TitlebarAction::CloseTab(id) => {
                    self.handle_tab_close(id, ui);
                }
                TitlebarAction::CloseOtherTabs(id) => {
                    self.handle_close_other_tabs(id);
                }
                TitlebarAction::CloseAllTabs => {
                    self.handle_close_all_tabs(ui);
                }
                TitlebarAction::DetachTab(id) => {
                    self.detach_tab_to_new_window(id, None, ui);
                }
                TitlebarAction::MergeTabIntoWindow(id, target_window) => {
                    let append_slot = self
                        .inactive_windows
                        .get(&target_window)
                        .map_or(0, |w| w.tabs.len());
                    self.merge_tab_into_window(id, target_window, append_slot, None, ui);
                }
                TitlebarAction::RequestRenameTab(id) => {
                    if let Some(tab) = self.window.tabs.tab(id) {
                        let current_title = self.window.tabs.tab_title(tab);
                        let has_custom_title = tab.custom_title.is_some();
                        self.window.overlays.open_rename_tab(
                            id,
                            current_title,
                            has_custom_title,
                            ui,
                        );
                    }
                }
                TitlebarAction::SetTabColor(id, color) => {
                    self.window.tabs.set_tab_color(id, color);
                }
                TitlebarAction::ToggleGroupCollapsed(group_id) => {
                    self.window.tabs.toggle_group_collapsed(group_id);
                    self.window.viewport.request_focus();
                }
                TitlebarAction::CreateGroupWithTab(tab_id) => {
                    if let Some(group_id) = self.window.tabs.create_group_with_tab(tab_id, "", None)
                        && let Some(group) = self.window.tabs.group(group_id).cloned()
                    {
                        self.window
                            .overlays
                            .open_edit_group(group.id, group.name, group.color, ui);
                    }
                }
                TitlebarAction::AddTabToGroup(tab_id, group_id) => {
                    self.window.tabs.add_tab_to_group(tab_id, group_id);
                    self.window.viewport.request_focus();
                }
                TitlebarAction::RemoveTabFromGroup(tab_id) => {
                    self.window.tabs.remove_tab_from_group(tab_id);
                    self.window.viewport.request_focus();
                }
                TitlebarAction::RequestEditGroup(group_id) => {
                    if let Some(group) = self.window.tabs.group(group_id).cloned() {
                        self.window
                            .overlays
                            .open_edit_group(group.id, group.name, group.color, ui);
                    }
                }
                TitlebarAction::SetGroupColor(group_id, color) => {
                    self.window.tabs.set_group_color(group_id, color);
                    self.window.viewport.request_focus();
                }
                TitlebarAction::NewTabInGroup(group_id) => {
                    if self.window.overlays.settings.open {
                        self.close_settings(ui);
                    }
                    let shell = self.services.default_shell();
                    let waker = ui.waker();
                    if let Some(new_tab_id) = self.spawn_tab(&shell, waker) {
                        self.window.tabs.add_tab_to_group(new_tab_id, group_id);
                        self.window.tabs.set_group_collapsed(group_id, false);
                        self.window.tabs.select_tab(new_tab_id);
                        self.window.viewport.on_tab_switched();
                    }
                }
                TitlebarAction::Ungroup(group_id) => {
                    self.window.tabs.ungroup(group_id);
                    self.window.viewport.request_focus();
                }
                TitlebarAction::CloseGroup(group_id) => {
                    self.handle_close_group(group_id, ui);
                }
                TitlebarAction::NewDefaultTab => {
                    if self.window.overlays.settings.open {
                        self.close_settings(ui);
                    }
                    let shell = self.services.default_shell();
                    let waker = ui.waker();
                    self.spawn_tab(&shell, waker);
                }
                TitlebarAction::NewShellTab(shell) => {
                    if self.window.overlays.settings.open {
                        self.close_settings(ui);
                    }
                    let waker = ui.waker();
                    self.spawn_tab(&shell, waker);
                }
                TitlebarAction::ConnectSshProfile(profile) => {
                    if self.window.overlays.settings.open {
                        self.close_settings(ui);
                    }
                    self.begin_ssh_connect(profile, false, ui);
                }
                TitlebarAction::OpenProfilesManager => {
                    self.open_settings_to_profiles(ui);
                }
                TitlebarAction::ToggleProfiles => {
                    self.toggle_profiles_from_button(ui);
                }
                TitlebarAction::ToggleSettings => {
                    self.toggle_settings_from_button(ui);
                }
                TitlebarAction::Minimize => ui.minimize_window(),
                TitlebarAction::ToggleMaximize => {
                    let max = ui.window_maximized();
                    ui.set_window_maximized(!max);
                }
                TitlebarAction::RequestClose => {
                    if !self.has_other_live_windows() {
                        self.save_session_snapshot_if_enabled();
                    }
                    ui.request_close();
                }
            }
        }
    }

    pub(super) fn render_active_sftp_sidebar(&mut self, ui: &mut Ui<'_>) {
        if !self.window.tabs.active_tab_sftp_open() {
            return;
        }
        let Some((pane_id, is_ssh, ssh_connected, ssh_handle)) =
            self.window.tabs.active_pane().map(|p| {
                (
                    p.id,
                    p.target.is_ssh(),
                    p.terminal.is_alive() && p.terminal.is_connected(),
                    p.terminal.ssh_client_handle(),
                )
            })
        else {
            return;
        };
        if !is_ssh {
            return;
        }

        let default_show_hidden = self.services.settings_store.settings().sftp_show_hidden;
        let sftp_state = self
            .window
            .sftp_states
            .entry(pane_id)
            .or_insert_with(|| PaneSftpState::with_show_hidden(default_show_hidden));

        if ssh_connected
            && sftp_state.client.is_none()
            && let Some(handle) = ssh_handle.clone()
        {
            connect_sftp_client(
                sftp_state,
                handle,
                self.services.runtime.handle(),
                ui.waker(),
            );
        }

        let overlay_blocked = self.window.overlays.has_blocking_dialog(ui)
            || self.window.notifications.is_panel_open();
        let action = render_sftp_sidebar(ui, sftp_state, ssh_connected, overlay_blocked);

        if let Some(act) = action {
            match act {
                SftpSidebarAction::Close => {
                    self.window.tabs.close_active_tab_sftp();
                    self.window.viewport.request_focus();
                }
                SftpSidebarAction::TerminalCd(dir) => {
                    let cmd = format!("cd {}\r", shell_quote_single(&dir));
                    if let Some(pane) = self.window.tabs.active_pane_mut() {
                        pane.terminal.write_input(cmd.as_bytes());
                    }
                    self.window.viewport.request_focus();
                    self.reset_cursor_blink();
                }
                SftpSidebarAction::ReconnectSftp => {
                    if let Some(sftp_state) = self.window.sftp_states.get_mut(&pane_id) {
                        sftp_state.close();
                        sftp_state.error = None;
                        if ssh_connected && let Some(handle) = ssh_handle {
                            connect_sftp_client(
                                sftp_state,
                                handle,
                                self.services.runtime.handle(),
                                ui.waker(),
                            );
                        }
                    }
                }
                SftpSidebarAction::StartOutboundDrag(entry) => {
                    #[cfg(windows)]
                    if let Some(transfer) = self
                        .window
                        .sftp_states
                        .get(&pane_id)
                        .and_then(|s| s.client.as_ref())
                        .map(SftpClient::transfer_handle)
                    {
                        self.pending_sftp_drag = Some(crate::windows_sftp_drag::OutboundSftpDrag {
                            entry,
                            transfer,
                            source_hwnd: self.window.geometry.native_hwnd,
                            scale: self.window.geometry.scale,
                        });
                        ui.waker().wake();
                    }
                    #[cfg(not(windows))]
                    let _ = entry;
                }
            }
        }
    }

    pub(super) fn render_bottom_statusbar(&mut self, ui: &mut Ui<'_>) {
        let unread_notifications = self.window.notifications.unread_count();
        let highest_unread_level = self.window.notifications.highest_unread_level();
        let notifications_open = self.window.notifications.is_panel_open();

        let out = if let Some(pane) = self.window.tabs.active_pane() {
            let sz = pane.terminal.size();
            let target_label = pane.target.detail_label();
            let view = StatusbarView {
                target_label: &target_label,
                is_ssh: pane.target.is_ssh(),
                sftp_open: self.window.tabs.active_tab_sftp_open(),
                tab_index: self.window.tabs.active_index(),
                tab_count: self.window.tabs.len(),
                cols: sz.cols,
                rows: sz.rows,
                font_size: self.window.font_size,
                alive: pane.terminal.is_alive(),
                connected: pane.terminal.is_connected(),
                has_error: pane.terminal.last_error().is_some(),
                scroll_offset: pane.terminal.display_offset(),
                unread_notifications,
                highest_unread_level,
                notifications_open,
            };
            render_statusbar(ui, &view)
        } else {
            let default_shell_name = self.services.default_shell.display_name();
            let view = StatusbarView {
                target_label: &default_shell_name,
                is_ssh: false,
                sftp_open: false,
                tab_index: 0,
                tab_count: 0,
                cols: 0,
                rows: 0,
                font_size: self.window.font_size,
                alive: false,
                connected: false,
                has_error: self.window.spawn_error.is_some(),
                scroll_offset: 0,
                unread_notifications,
                highest_unread_level,
                notifications_open,
            };
            render_statusbar(ui, &view)
        };

        self.window.notification_bell_rect = out.bell_rect;
        self.window.notification_error_status_rect = out.error_status_rect;

        if let Some(act) = out.action {
            match act {
                StatusbarAction::Reconnect => {
                    self.reconnect_active_tab(ui);
                }
                StatusbarAction::ScrollToBottom => {
                    if let Some(pane) = self.window.tabs.active_pane_mut() {
                        pane.terminal.scroll_to_bottom();
                    }
                    self.window.viewport.request_focus();
                }
                StatusbarAction::ToggleSftp => {
                    self.toggle_active_tab_sftp();
                }
                StatusbarAction::ToggleNotifications => {
                    let opened = self.window.notifications.toggle_panel();
                    if !opened {
                        self.window.notification_panel_rect = None;
                        if !self.has_blocking_modal(ui) {
                            self.window.viewport.request_focus();
                        }
                    }
                }
                StatusbarAction::OpenNotifications => {
                    self.window.notifications.open_panel();
                }
            }
        }
    }

    /// Build a deterministically ordered list of other open Termc windows for
    /// the tab context menu's "Merge into Window" submenu.
    fn other_window_targets(&self) -> Vec<WindowTargetView> {
        let mut entries: Vec<(u64, WindowTargetView)> = self
            .inactive_windows
            .iter()
            .filter(|(_, state)| !state.is_closing() && !state.tabs.is_empty())
            .map(|(&window, state)| {
                let active_title = state
                    .tabs
                    .active_tab()
                    .map(|t| state.tabs.tab_title(t))
                    .unwrap_or_else(|| t!("app.window.default_title").into_owned());
                let count = state.tabs.len();
                let label = if count == 1 {
                    t!(
                        "app.window.single_tab",
                        number = state.window_number,
                        title = active_title
                    )
                    .into_owned()
                } else {
                    t!(
                        "app.window.multi_tab",
                        number = state.window_number,
                        title = active_title,
                        count = count
                    )
                    .into_owned()
                };
                (state.window_number, WindowTargetView { window, label })
            })
            .collect();
        entries.sort_by_key(|(num, _)| *num);
        entries.into_iter().map(|(_, v)| v).collect()
    }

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

    #[test]
    fn other_window_targets_formats_single_and_multi_tab_in_english_and_chinese() {
        use crate::settings::AppSettings;

        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = crate::i18n::apply_locale(crate::i18n::LanguagePreference::Auto);
            }
        }
        let _guard = Guard;

        let mut app = TermcApp::new();
        let win2 = Window::named(("termc-window", 2u64));
        let mut state2 = super::super::WindowState::new(2, &AppSettings::default());
        add_dummy(&mut state2.tabs, "Alpha");
        app.inactive_windows.insert(win2, state2);

        let win3 = Window::named(("termc-window", 3u64));
        let mut state3 = super::super::WindowState::new(3, &AppSettings::default());
        add_dummy(&mut state3.tabs, "Beta");
        add_dummy(&mut state3.tabs, "Gamma");
        app.inactive_windows.insert(win3, state3);

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::En);
        let targets_en = app.other_window_targets();
        assert_eq!(targets_en.len(), 2);
        assert_eq!(targets_en[0].label, "Window 2 — Alpha");
        assert_eq!(targets_en[1].label, "Window 3 — Gamma (2 tabs)");

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::ZhCn);
        let targets_zh = app.other_window_targets();
        assert_eq!(targets_zh.len(), 2);
        assert_eq!(targets_zh[0].label, "窗口 2 — Alpha");
        assert_eq!(targets_zh[1].label, "窗口 3 — Gamma（2 个标签页）");

        app.close_all_windows();
    }
}
