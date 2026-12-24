//! Window chrome rendering: top tab titlebar, right-docked SFTP sidebar
//! (including lazy-connect and terminal `cd` wiring), and bottom status bar.

use std::sync::Arc;

use cpui::{Ui, Waker};

use russh::client::Handle;

use crate::session::ssh::SshClientHandler;
use crate::sftp::{SftpClient, shell_quote_single};
use crate::ui::sftp::{PaneSftpState, SftpSidebarAction, render_sftp_sidebar};
use crate::ui::statusbar::{StatusbarAction, StatusbarView, render_statusbar};
use crate::ui::titlebar::{TabItemView, TitlebarAction, render_titlebar};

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
    pub(super) fn render_top_titlebar(&mut self, ui: &mut Ui<'_>) {
        let active_idx = self.window.tabs.active_index();
        let tab_views: Vec<TabItemView> = self
            .window
            .tabs
            .tabs()
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                let detail = self
                    .window
                    .tabs
                    .pane(tab.active_pane)
                    .map(|p| p.target.detail_label())
                    .unwrap_or_else(|| self.services.default_shell.name.clone());
                TabItemView {
                    id: tab.id,
                    title: self.window.tabs.tab_title(tab),
                    detail,
                    color: tab.color,
                    active: idx == active_idx,
                    alive: self.window.tabs.tab_is_alive(tab),
                    connecting: self.window.tabs.tab_is_connecting(tab),
                }
            })
            .collect();

        let actions = render_titlebar(
            ui,
            &tab_views,
            &self.services.available_shells,
            &self.services.default_shell,
            self.services.profile_store.profiles(),
        );

        for action in actions {
            match action {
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
                TitlebarAction::RequestRenameTab(id) => {
                    if let Some(tab) = self.window.tabs.tabs().iter().find(|t| t.id == id) {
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

        // Lazily attach an SFTP subsystem channel once the SSH handle is ready.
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
        let action = if let Some(pane) = self.window.tabs.active_pane() {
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
                status_message: pane.terminal.status_message(),
                exit_code: pane.terminal.exit_code(),
                scroll_offset: pane.terminal.display_offset(),
                last_error: pane.terminal.last_error(),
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
                status_message: None,
                exit_code: None,
                scroll_offset: 0,
                last_error: self.window.spawn_error.as_deref(),
            };
            render_statusbar(ui, &view)
        };

        if let Some(act) = action {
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
            }
        }
    }
}
