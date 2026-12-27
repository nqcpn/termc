//! Window chrome rendering: top tab titlebar (horizontal & compact vertical modes),
//! Edge-style left vertical tabs rail, right-docked SFTP sidebar, and bottom status bar.

use std::sync::Arc;

use cpui::{Ui, Waker};
use russh::client::Handle;

use crate::i18n::t;
use crate::session::ssh::SshClientHandler;
use crate::sftp::{SftpClient, shell_quote_single};
use crate::ui::sftp::{PaneSftpState, SftpSidebarAction, render_sftp_sidebar};
use crate::ui::statusbar::{STATUSBAR_HEIGHT, StatusbarAction, StatusbarView, render_statusbar};
use crate::ui::titlebar::{
    TITLEBAR_HEIGHT, TabGroupView, TabItemView, TitlebarAction, TitlebarDragContext,
    VERTICAL_RAIL_COLLAPSED_WIDTH, VERTICAL_RAIL_EXPANDED_WIDTH, WindowTargetView, render_titlebar,
    render_vertical_rail,
};

use super::TermcApp;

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

    fn titlebar_drag_context<'a>(
        &'a self,
        other_windows: &'a [WindowTargetView],
    ) -> TitlebarDragContext<'a> {
        let incoming_drop = self
            .cross_window_hover
            .filter(|h| h.target.target_window == self.active_window)
            .map(|h| h.target);
        TitlebarDragContext {
            prev_tab_rects: &self.window.tab_strip_rects,
            prev_group_rects: &self.window.group_header_rects,
            other_windows,
            pending_tab_grab: self.window.pending_tab_grab,
            incoming_drop_slot: incoming_drop.map(|t| t.insert_slot),
            incoming_drop_group: incoming_drop.and_then(|t| t.target_group),
            outgoing_merge_target: self
                .cross_window_hover
                .is_some_and(|h| h.source_window == self.active_window),
        }
    }

    pub(super) fn sync_vertical_rail_hover_peek(&mut self, ui: &Ui<'_>) {
        if !self.window.vertical_tabs || !self.window.vertical_rail_collapsed {
            self.window.reset_vertical_rail_peek();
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
        let drag_ctx = self.titlebar_drag_context(&other_windows);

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
        let drag_ctx = self.titlebar_drag_context(&other_windows);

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
                    self.window.reset_vertical_rail_peek();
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{PtySize, SessionBackend, SessionEvent, ShellProfile};
    use crate::settings::AppSettings;
    use crate::tabs::TabManager;
    use crate::terminal::state::{GridSize, TerminalState};
    use cpui::Window;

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

    fn add_dummy(mgr: &mut TabManager, name: &str) {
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
        mgr.add_tab(shell, term);
    }

    #[test]
    fn other_window_targets_formats_single_and_multi_tab_in_english_and_chinese() {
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
