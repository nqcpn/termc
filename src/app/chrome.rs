//! Window chrome rendering: top tab titlebar (horizontal & compact vertical modes),
//! Edge-style left vertical tabs rail, right-docked SFTP sidebar, bottom status bar,
//! and unified drag-and-drop / cross-window merge coordination.

use std::sync::Arc;

use cpui::{Rect, Response, Ui, Waker};

use russh::client::Handle;

use crate::session::ssh::SshClientHandler;
use crate::sftp::{SftpClient, shell_quote_single};
use crate::tabs::{TabId, TabManager};
use crate::ui::sftp::{PaneSftpState, SftpSidebarAction, render_sftp_sidebar};
use crate::ui::statusbar::{STATUSBAR_HEIGHT, StatusbarAction, StatusbarView, render_statusbar};
use crate::ui::titlebar::{
    CrossWindowDropTarget, DragFeedbackMode, TITLEBAR_HEIGHT, TabDragPayload, TabDropOutcome,
    TabGroupView, TabItemView, TabStripOrientation, TitlebarAction, TitlebarDragContext,
    VERTICAL_RAIL_COLLAPSED_WIDTH, VERTICAL_RAIL_EXPANDED_WIDTH, WindowDropCandidate,
    WindowTargetView, compute_moved_window_position, evaluate_tab_drop_for_mode,
    hit_test_cross_window_target, render_tab_drag_preview, render_titlebar, render_vertical_rail,
    should_detach_tab_for_mode,
};

use super::{CrossWindowHover, TermcApp};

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

/// Apply an in-window drag drop of `tab_id` onto `visual_slot` (in `0..=visible_rects.len()`),
/// supporting clean reordering within/across ungrouped tabs and dragging tabs into or out of
/// tab groups via [`TabManager::move_tab_to_slot`] and [`TabManager::drag_tab`].
pub(super) fn apply_in_window_tab_drop(
    tabs: &mut TabManager,
    visible_rects: &[(TabId, Rect)],
    tab_id: TabId,
    visual_slot: usize,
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

    if let Some(target_group) = prev_group
        && prev_group == next_group
    {
        if src_group == Some(target_group) {
            return tabs.move_tab_to_slot(tab_id, target_full);
        }
        return tabs.drag_tab(tab_id, target_full, Some(target_group));
    }

    if let Some(sg) = src_group {
        let in_own_span = tabs
            .group_span(sg)
            .is_some_and(|(start, end)| (start..=end).contains(&target_full));
        if in_own_span && (prev_group == Some(sg) || next_group == Some(sg)) {
            return tabs.move_tab_to_slot(tab_id, target_full);
        }
        return tabs.drag_tab(tab_id, target_full, None);
    }

    tabs.move_tab_to_slot(tab_id, target_full)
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
                    .unwrap_or_else(|| (self.services.default_shell.name.clone(), false));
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
                let contains_active =
                    active_id.is_some_and(|aid| members.iter().any(|t| t.id == aid));
                TabGroupView {
                    id: group.id,
                    name: group.name.clone(),
                    color: group.color,
                    collapsed: group.collapsed,
                    tab_count: self.window.tabs.group_tab_count(group.id),
                    contains_active,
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
        // Keep the hover-peek rail (and therefore the menu host containing the open
        // tab/group context menu) alive while the pointer moves onto the menu items.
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
            // collapsed 48px rail. Only lift the suppression once the pointer has left the
            // collapsed rail region; moving right of it within the old 220px band counts.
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
        let incoming_drop_slot = self
            .cross_window_hover
            .filter(|h| h.target.target_window == self.active_window)
            .map(|h| h.target.insert_slot);
        let outgoing_merge_target = self
            .cross_window_hover
            .is_some_and(|h| h.source_window == self.active_window);
        let drag_ctx = TitlebarDragContext {
            prev_tab_rects: &self.window.tab_strip_rects,
            prev_group_rects: &self.window.group_header_rects,
            other_windows: &other_windows,
            pending_tab_grab: self.window.pending_tab_grab,
            incoming_drop_slot,
            outgoing_merge_target,
        };

        let out = render_titlebar(
            ui,
            &tab_views,
            &group_views,
            self.window.vertical_tabs,
            self.window.sftp_open,
            active_is_ssh,
            &drag_ctx,
            &self.services.available_shells,
            &self.services.default_shell,
            self.services.profile_store.profiles(),
        );
        if !self.window.vertical_tabs {
            self.window.tab_strip_rects = out.tab_rects;
            self.window.group_header_rects = out.group_rects;
            self.window.pending_tab_grab = out.pending_tab_grab;
        }

        self.handle_titlebar_actions(out.actions, ui);
    }

    pub(super) fn render_left_vertical_rail(&mut self, ui: &mut Ui<'_>, is_overlay: bool) {
        let (tab_views, group_views) = self.build_tab_and_group_views();
        let other_windows = self.other_window_targets();
        let incoming_drop_slot = self
            .cross_window_hover
            .filter(|h| h.target.target_window == self.active_window)
            .map(|h| h.target.insert_slot);
        let outgoing_merge_target = self
            .cross_window_hover
            .is_some_and(|h| h.source_window == self.active_window);
        let drag_ctx = TitlebarDragContext {
            prev_tab_rects: &self.window.tab_strip_rects,
            prev_group_rects: &self.window.group_header_rects,
            other_windows: &other_windows,
            pending_tab_grab: self.window.pending_tab_grab,
            incoming_drop_slot,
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
        self.window.vertical_rail_expanded_menu_open = out.context_menu_open && expanded_display;

        self.handle_titlebar_actions(out.actions, ui);
    }

    fn handle_titlebar_actions(&mut self, actions: Vec<TitlebarAction>, ui: &mut Ui<'_>) {
        for action in actions {
            match action {
                TitlebarAction::ToggleVerticalTabs => {
                    self.window.vertical_tabs = !self.window.vertical_tabs;
                    self.window.vertical_rail_hover_peek = false;
                    self.window.vertical_rail_peek_suppressed = false;
                    self.window.viewport.request_focus();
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
                    self.window.viewport.request_focus();
                }
                TitlebarAction::ToggleSftp => {
                    if self
                        .window
                        .tabs
                        .active_pane()
                        .is_some_and(|p| p.target.is_ssh())
                    {
                        self.window.sftp_open = !self.window.sftp_open;
                        if !self.window.sftp_open {
                            self.window.viewport.request_focus();
                        }
                    }
                }
                TitlebarAction::SelectTab(id) => {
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
                    self.merge_tab_into_window(id, target_window, append_slot, ui);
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
                    let shell = self.services.default_shell.clone();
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
                    let shell = self.services.default_shell.clone();
                    let waker = ui.waker();
                    self.spawn_tab(&shell, waker);
                }
                TitlebarAction::NewShellTab(shell) => {
                    let waker = ui.waker();
                    self.spawn_tab(&shell, waker);
                }
                TitlebarAction::ConnectSshProfile(profile) => {
                    self.begin_ssh_connect(profile, false, ui);
                }
                TitlebarAction::OpenProfilesManager => {
                    self.open_profiles_sheet(ui);
                }
                TitlebarAction::Minimize => ui.minimize_window(),
                TitlebarAction::ToggleMaximize => {
                    let max = ui.window_maximized();
                    ui.set_window_maximized(!max);
                }
                TitlebarAction::RequestClose => ui.request_close(),
            }
        }
    }

    pub(super) fn render_active_sftp_sidebar(&mut self, ui: &mut Ui<'_>) {
        if !self.window.sftp_open {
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

        let sftp_state = self.window.sftp_states.entry(pane_id).or_default();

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

        let action = render_sftp_sidebar(ui, sftp_state, ssh_connected);

        if let Some(act) = action {
            match act {
                SftpSidebarAction::Close => {
                    self.window.sftp_open = false;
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
                sftp_open: self.window.sftp_open && pane.target.is_ssh(),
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
            let view = StatusbarView {
                target_label: &self.services.default_shell.name,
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
                    self.window.sftp_open = !self.window.sftp_open;
                    if !self.window.sftp_open {
                        self.window.viewport.request_focus();
                    }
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
            .filter(|(_, state)| !state.closing_after_transfer && !state.tabs.is_empty())
            .map(|(&window, state)| {
                let active_title = state
                    .tabs
                    .active_tab()
                    .map(|t| state.tabs.tab_title(t))
                    .unwrap_or_else(|| "Terminal".to_string());
                let count = state.tabs.len();
                let label = if count == 1 {
                    format!("Window {} — {}", state.window_number, active_title)
                } else {
                    format!(
                        "Window {} — {} ({} tabs)",
                        state.window_number, active_title, count
                    )
                };
                (state.window_number, WindowTargetView { window, label })
            })
            .collect();
        entries.sort_by_key(|(num, _)| *num);
        entries.into_iter().map(|(_, v)| v).collect()
    }

    /// Resolve whether the current drag cursor is hovering over another open
    /// Termc window's active tab strip (horizontal titlebar OR vertical rail),
    /// using native Win32 Z-order hit-testing when real HWNDs are attached and
    /// pure-Rust logical Z-order hit-testing offscreen / on non-Windows hosts.
    fn resolve_cross_window_target(&self, ui: &Ui<'_>) -> Option<CrossWindowDropTarget> {
        if self.inactive_windows.is_empty() {
            return None;
        }

        #[cfg(windows)]
        if self.window.geometry.native_hwnd != 0 {
            let mut entries = Vec::with_capacity(1 + self.inactive_windows.len());
            entries.push(crate::windows_hit_test::NativeWindowEntry {
                window: self.active_window,
                hwnd: self.window.geometry.native_hwnd,
                fallback_scale: self.window.geometry.scale,
                tab_rects: &self.window.tab_strip_rects,
                drop_zone: self.window.active_drop_zone(),
            });
            for (&win, state) in &self.inactive_windows {
                if !state.closing_after_transfer && state.geometry.native_hwnd != 0 {
                    entries.push(crate::windows_hit_test::NativeWindowEntry {
                        window: win,
                        hwnd: state.geometry.native_hwnd,
                        fallback_scale: state.geometry.scale,
                        tab_rects: &state.tab_strip_rects,
                        drop_zone: state.active_drop_zone(),
                    });
                }
            }
            return crate::windows_hit_test::hit_test_native_cross_window_target(
                self.active_window,
                &entries,
            );
        }

        let (px, py) = ui.pointer()?;
        let source_bounds = self.window.geometry.bounds;
        let cursor_screen = (source_bounds.x + px, source_bounds.y + py);
        let mut candidates = Vec::with_capacity(1 + self.inactive_windows.len());
        candidates.push(WindowDropCandidate {
            window: self.active_window,
            bounds: source_bounds,
            scale: 1.0,
            tab_rects: self.window.tab_strip_rects.clone(),
            drop_zone: self.window.active_drop_zone(),
            z_order: self.window.geometry.z_order,
        });
        for (&win, state) in &self.inactive_windows {
            if !state.closing_after_transfer {
                candidates.push(WindowDropCandidate {
                    window: win,
                    bounds: state.geometry.bounds,
                    scale: 1.0,
                    tab_rects: state.tab_strip_rects.clone(),
                    drop_zone: state.active_drop_zone(),
                    z_order: state.geometry.z_order,
                });
            }
        }
        hit_test_cross_window_target(self.active_window, cursor_screen, &candidates)
    }

    /// Track live cross-window drag hover, render the floating drag preview,
    /// and commit reorder / group drop / cross-window merge / new-window detach
    /// / single-tab window move when released in both Horizontal & Vertical modes.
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
            let target = self.resolve_cross_window_target(ui);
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
                self.window.tabs.len(),
                orientation,
                rail_width,
                target,
            );
            match outcome {
                TabDropOutcome::MergeIntoWindow {
                    tab_id,
                    target_window,
                    insert_slot,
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
                    self.merge_tab_into_window(tab_id, target_window, full_slot, ui);
                }
                TabDropOutcome::DropOnGroup { tab_id, group_id } => {
                    let start = self.window.tabs.group_span(group_id).map_or(0, |(s, _)| s);
                    if self.window.tabs.drag_tab(tab_id, start, Some(group_id)) {
                        self.window.viewport.request_focus();
                    }
                }
                TabDropOutcome::Reorder {
                    tab_id,
                    visual_slot,
                    ..
                } => {
                    let visible_rects = self.window.tab_strip_rects.clone();
                    if apply_in_window_tab_drop(
                        &mut self.window.tabs,
                        &visible_rects,
                        tab_id,
                        visual_slot,
                    ) {
                        self.window.viewport.request_focus();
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
                    self.window.viewport.request_focus();
                }
                TabDropOutcome::NoOp => {}
            }
            return;
        }

        if let Some(payload) = ui.drag_payload::<TabDragPayload>().cloned() {
            let target = self.resolve_cross_window_target(ui);
            let next_hover = target.map(|t| CrossWindowHover {
                source_window: self.active_window,
                target: t,
            });
            if self.cross_window_hover != next_hover {
                self.cross_window_hover = next_hover;
                ui.waker().wake();
            }

            let mode = if target.is_some() {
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
        } else if self
            .cross_window_hover
            .is_some_and(|h| h.source_window == self.active_window)
        {
            self.cross_window_hover = None;
            ui.waker().wake();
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
}
