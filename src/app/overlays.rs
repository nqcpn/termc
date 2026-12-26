//! Modal overlays & full-workspace Settings view, Host Key verification,
//! runtime Password/Passphrase prompt, Rename Tab dialog, and Edit Group dialog.

use cpui::{Key, KeyCode, Shortcut, Ui};

use crate::i18n::t;
use crate::profile::{SshImportReport, SshProfile, load_default_ssh_config};
use crate::settings::AppSettings;
use crate::tabs::{PaneId, TabColor, TabGroupId, TabId};
use crate::ui::profiles::{
    HOST_KEY_DIALOG_KEY, HostKeyModalDecision, ProfileNotice, ProfilePanelAction,
    ProfilePanelState, SECRET_PROMPT_DIALOG_KEY, SecretPromptDecision, SecretPromptState,
    render_host_key_dialog, render_secret_prompt_dialog,
};
use crate::ui::settings::{
    SettingsAction, SettingsCategory, SettingsViewContext, SettingsViewState, render_settings_view,
};
use crate::ui::statusbar::STATUSBAR_HEIGHT;
use crate::ui::titlebar::{
    EDIT_GROUP_DIALOG_KEY, EditGroupDecision, EditGroupState, RENAME_TAB_DIALOG_KEY,
    RenameTabDecision, RenameTabState, render_edit_group_dialog, render_rename_tab_dialog,
};

use super::TermcApp;

/// State for all modal dialogs, sheets, and the Tabby-style Settings view hosted by a window.
#[derive(Default)]
pub(super) struct OverlayState {
    pub(super) settings: SettingsViewState,
    pub(super) profile_panel: ProfilePanelState,
    pub(super) secret_prompt: Option<SecretPromptState>,
    pub(super) rename_tab: Option<RenameTabState>,
    pub(super) edit_group: Option<EditGroupState>,
    pub(super) active_host_key_pane: Option<PaneId>,
}

impl OverlayState {
    /// True when a modal prompt is actively capturing keyboard input and should
    /// suppress global shortcuts.
    pub(super) fn has_modal_input_capture(&self) -> bool {
        self.secret_prompt.is_some()
            || self.rename_tab.is_some()
            || self.edit_group.is_some()
            || self.active_host_key_pane.is_some()
    }

    /// True when any overlay or the Settings view should block auto-focusing the terminal.
    pub(super) fn has_blocking_dialog(&self, ui: &Ui<'_>) -> bool {
        self.has_modal_input_capture()
            || self.settings.open
            || ui.is_dialog_open(RENAME_TAB_DIALOG_KEY)
            || ui.is_dialog_open(EDIT_GROUP_DIALOG_KEY)
    }

    pub(super) fn open_secret_prompt(
        &mut self,
        profile: SshProfile,
        is_passphrase: bool,
        reconnect_active_tab: bool,
        ui: &mut Ui<'_>,
    ) {
        self.secret_prompt = Some(SecretPromptState {
            profile,
            is_passphrase,
            reconnect_active_tab,
            secret: String::new(),
            save_to_keyring: true,
        });
        ui.open_dialog(SECRET_PROMPT_DIALOG_KEY);
    }

    pub(super) fn open_rename_tab(
        &mut self,
        tab_id: TabId,
        current_title: String,
        has_custom_title: bool,
        ui: &mut Ui<'_>,
    ) {
        self.rename_tab = Some(RenameTabState {
            tab_id,
            title: current_title,
            has_custom_title,
            select_all_pending: true,
        });
        ui.open_dialog(RENAME_TAB_DIALOG_KEY);
    }

    pub(super) fn open_edit_group(
        &mut self,
        group_id: TabGroupId,
        name: String,
        color: TabColor,
        ui: &mut Ui<'_>,
    ) {
        self.edit_group = Some(EditGroupState {
            group_id,
            name,
            color,
            select_all_pending: true,
        });
        ui.open_dialog(EDIT_GROUP_DIALOG_KEY);
    }
}

impl TermcApp {
    pub(super) fn sync_terminal_blur_for_settings(&mut self) {
        self.window.viewport.terminal_focused = false;
        self.window.viewport.pending_focus_terminal = false;
        self.window.viewport.clear_selection_drag();
        if let Some(pane) = self.window.tabs.active_pane_mut() {
            pane.terminal.set_focused(false);
            pane.terminal.set_preedit("");
        }
    }

    fn prepare_profiles_panel(&mut self) {
        self.window.overlays.profile_panel.form = None;
        self.window.overlays.profile_panel.notice = None;
        let groups = self.services.profile_store.groups();
        self.window
            .overlays
            .profile_panel
            .clear_stale_filters(self.services.profile_store.profiles(), &groups);
    }

    pub(super) fn open_settings(&mut self, ui: &mut Ui<'_>) {
        self.window.overlays.settings.open = true;
        if self.window.overlays.settings.active_category == SettingsCategory::Profiles {
            self.prepare_profiles_panel();
            self.window.overlays.profile_panel.focus_search_pending = true;
        }
        self.sync_terminal_blur_for_settings();
        ui.clear_focus();
        ui.waker().wake();
    }

    pub(super) fn close_settings(&mut self, ui: &mut Ui<'_>) {
        if !self.window.overlays.settings.open {
            return;
        }
        self.window.overlays.settings.open = false;
        self.window.overlays.profile_panel.form = None;
        self.window.overlays.profile_panel.focus_search_pending = false;
        self.window.overlays.profile_panel.search_was_focused = false;
        self.window.overlays.profile_panel.search_select_all_pending = false;
        if !self.has_blocking_modal(ui) {
            self.window.viewport.request_focus();
        }
        ui.waker().wake();
    }

    pub(super) fn toggle_settings(&mut self, ui: &mut Ui<'_>) {
        if self.window.overlays.settings.open {
            self.close_settings(ui);
        } else {
            self.open_settings(ui);
        }
    }

    pub(super) fn toggle_settings_from_button(&mut self, ui: &mut Ui<'_>) {
        if self.window.overlays.settings.open {
            if self.window.overlays.settings.active_category == SettingsCategory::Profiles {
                self.window.overlays.settings.active_category =
                    self.window.overlays.settings.last_non_profiles_category;
                self.window.overlays.profile_panel.form = None;
                self.sync_terminal_blur_for_settings();
                ui.clear_focus();
                ui.waker().wake();
            } else {
                self.close_settings(ui);
            }
        } else {
            if self.window.overlays.settings.active_category == SettingsCategory::Profiles {
                self.window.overlays.settings.active_category =
                    self.window.overlays.settings.last_non_profiles_category;
            }
            self.open_settings(ui);
        }
    }

    pub(super) fn toggle_profiles_from_button(&mut self, ui: &mut Ui<'_>) {
        if self.window.overlays.settings.open
            && self.window.overlays.settings.active_category == SettingsCategory::Profiles
        {
            self.close_settings(ui);
        } else {
            self.open_settings_to_profiles(ui);
        }
    }

    pub(super) fn open_settings_to_profiles(&mut self, ui: &mut Ui<'_>) {
        self.window.overlays.settings.open = true;
        self.window.overlays.settings.active_category = SettingsCategory::Profiles;
        self.prepare_profiles_panel();
        self.window.overlays.profile_panel.focus_search_pending = true;
        self.sync_terminal_blur_for_settings();
        ui.clear_focus();
        ui.waker().wake();
    }

    pub(super) fn update_settings(&mut self, mutate: impl FnOnce(&mut AppSettings)) {
        if let Err(err) = self.services.settings_store.update(mutate) {
            log::warn!("Failed to save settings: {err}");
            self.window.notifications.error(
                t!("app.notifications.settings_save_failed"),
                err,
                Some(t!("settings.title").into_owned()),
            );
        }
        self.services.sync_default_shell();
    }

    fn sync_font_size_across_windows(&mut self, font_size: f32) {
        self.window.apply_font_size(font_size);
        for state in self.inactive_windows.values_mut() {
            state.apply_font_size(font_size);
        }
    }

    fn sync_cursor_blink_across_windows(&mut self, blink: bool) {
        self.window.apply_cursor_blink(blink);
        for state in self.inactive_windows.values_mut() {
            state.apply_cursor_blink(blink);
        }
    }

    fn sync_scrollback_lines_across_windows(&mut self, scrollback_lines: usize) {
        self.window.apply_scrollback_lines(scrollback_lines);
        for state in self.inactive_windows.values_mut() {
            state.apply_scrollback_lines(scrollback_lines);
        }
    }

    pub(super) fn apply_ssh_import_result(&mut self, result: Result<Vec<SshProfile>, String>) {
        match result {
            Ok(imported) => {
                let report = self
                    .services
                    .profile_store
                    .import_ssh_config_report(imported);
                let save_err = if report.imported > 0 {
                    self.services.profile_store.save().err()
                } else {
                    None
                };
                if report.parsed > 0 {
                    self.window.overlays.profile_panel.clear_filters();
                }
                if let Some(err) = save_err.as_deref() {
                    self.window.notifications.warning(
                        t!("app.notifications.ssh_import_title"),
                        t!(
                            "app.notifications.ssh_import_save_failed",
                            count = report.imported,
                            err = err
                        ),
                        Some(t!("app.sources.ssh_profiles").into_owned()),
                    );
                } else if report.imported > 0 {
                    self.window.notifications.info(
                        t!("app.notifications.ssh_imported_title"),
                        t!(
                            "app.notifications.ssh_imported_body",
                            imported = report.imported,
                            skipped = report.skipped
                        ),
                        Some(t!("app.sources.ssh_profiles").into_owned()),
                    );
                }
                self.window.overlays.profile_panel.notice =
                    Some(format_ssh_import_notice(report, save_err.as_deref()));
            }
            Err(err) => {
                self.window.notifications.error(
                    t!("app.notifications.ssh_import_failed"),
                    err.clone(),
                    Some(t!("app.sources.ssh_profiles").into_owned()),
                );
                self.window.overlays.profile_panel.notice = Some(ProfileNotice::error(
                    t!("app.notices.ssh_import_failed", err = err).into_owned(),
                ));
            }
        }
    }

    pub(super) fn render_settings_workspace(&mut self, ui: &mut Ui<'_>) {
        let profiles_snapshot: Vec<SshProfile> = self.services.profile_store.profiles().to_vec();
        let groups = self.services.profile_store.groups();
        let ctx = SettingsViewContext {
            settings: self.services.settings_store.settings(),
            available_shells: &self.services.available_shells,
            default_shell: &self.services.default_shell,
            ssh_profiles: &profiles_snapshot,
            ssh_groups: &groups,
            settings_path: self.services.settings_store.path(),
            profiles_path: self.services.profile_store.path(),
        };

        let actions = render_settings_view(
            ui,
            &mut self.window.overlays.settings,
            &mut self.window.overlays.profile_panel,
            &ctx,
        );

        let mut close_requested = false;
        for action in actions {
            match action {
                SettingsAction::Close => close_requested = true,
                SettingsAction::SelectCategory(category) => {
                    self.window.overlays.settings.active_category = category;
                    if category == SettingsCategory::Profiles {
                        self.prepare_profiles_panel();
                    } else {
                        self.window.overlays.settings.last_non_profiles_category = category;
                    }
                }
                SettingsAction::SetLanguage(pref) => {
                    self.update_settings(|s| s.language = pref);
                    let resolved = crate::i18n::apply_locale(pref);
                    ui.set_locale(resolved.to_cpui_locale());
                    ui.waker().wake();
                }
                SettingsAction::SetDefaultVerticalTabs(vertical) => {
                    self.update_settings(|s| s.default_vertical_tabs = vertical);
                    self.window.vertical_tabs = vertical;
                    self.window.vertical_rail_hover_peek = false;
                    self.window.vertical_rail_expanded_menu_open = false;
                    self.window.vertical_rail_peek_suppressed = false;
                }
                SettingsAction::SetDefaultVerticalRailCollapsed(collapsed) => {
                    self.update_settings(|s| s.default_vertical_rail_collapsed = collapsed);
                    self.window.vertical_rail_collapsed = collapsed;
                    self.window.vertical_rail_hover_peek = false;
                    self.window.vertical_rail_expanded_menu_open = false;
                    self.window.vertical_rail_peek_suppressed = false;
                }
                SettingsAction::SetRestorePreviousSession(enabled) => {
                    self.update_settings(|s| s.restore_previous_session = enabled);
                    if enabled {
                        self.save_session_snapshot_if_enabled();
                    } else {
                        self.clear_saved_session();
                    }
                }
                SettingsAction::SetDefaultShellId(shell_id) => {
                    self.update_settings(|s| s.default_shell_id = shell_id);
                    ui.waker().wake();
                }
                SettingsAction::SetFontSize(font_size) => {
                    self.update_settings(|s| s.font_size = font_size);
                    let clamped = self.services.settings_store.settings().font_size;
                    self.sync_font_size_across_windows(clamped);
                    ui.waker().wake();
                }
                SettingsAction::ResetFontSize => {
                    self.update_settings(|s| s.font_size = crate::settings::DEFAULT_FONT_SIZE);
                    let clamped = self.services.settings_store.settings().font_size;
                    self.sync_font_size_across_windows(clamped);
                    ui.waker().wake();
                }
                SettingsAction::SetCursorBlink(blink) => {
                    self.update_settings(|s| s.cursor_blink = blink);
                    self.sync_cursor_blink_across_windows(blink);
                    ui.waker().wake();
                }
                SettingsAction::SetScrollbackLines(lines) => {
                    self.update_settings(|s| s.scrollback_lines = lines);
                    let clamped = self.services.settings_store.settings().scrollback_lines;
                    self.sync_scrollback_lines_across_windows(clamped);
                    ui.waker().wake();
                }
                SettingsAction::SetSftpShowHidden(show_hidden) => {
                    self.update_settings(|s| s.sftp_show_hidden = show_hidden);
                }
                SettingsAction::Profile(profile_action) => {
                    self.handle_profile_panel_action(profile_action, ui);
                }
                SettingsAction::CopyText(text) => {
                    ui.copy_text(text);
                }
            }
        }

        // Let Esc close Settings when not inside an inline profile form, modal dialog,
        // notification panel, or open popup/select menu.
        if !close_requested
            && self.window.overlays.settings.open
            && self.window.overlays.profile_panel.form.is_none()
            && !self.has_modal_input_capture()
            && !self.window.notifications.is_panel_open()
        {
            let esc_shortcut = Shortcut::new(Key::Escape);
            let esc_shortcut_pressed = ui.shortcut_pressed(esc_shortcut);
            let has_any_esc_shortcut = ui.input().shortcuts.iter().any(|s| {
                !s.mods.ctrl
                    && !s.mods.alt
                    && !s.mods.shift
                    && !s.mods.cmd
                    && s.key == KeyCode::Named(Key::Escape)
            });
            let raw_esc = !has_any_esc_shortcut && ui.take_key(Key::Escape);
            if esc_shortcut_pressed || raw_esc {
                let _ = ui.take_key(Key::Escape);
                close_requested = true;
            }
        }

        if close_requested {
            self.close_settings(ui);
        }
    }

    pub(super) fn render_overlays(&mut self, ui: &mut Ui<'_>) {
        self.render_notifications_overlay(ui);
        self.render_host_key_overlay(ui);
        self.render_secret_prompt_overlay(ui);
        self.render_rename_tab_overlay(ui);
        self.render_edit_group_overlay(ui);
    }

    fn render_notifications_overlay(&mut self, ui: &mut Ui<'_>) {
        if self.window.notifications.is_panel_open()
            && ui.input().pressed
            && let Some(panel_rect) = self.window.notification_panel_rect
            && panel_rect.w > 0.0
            && panel_rect.h > 0.0
            && let Some((px, py)) = ui.pointer()
            && !panel_rect.contains(px, py)
            && !self.window.notification_bell_rect.contains(px, py)
            && !self
                .window
                .notification_error_status_rect
                .is_some_and(|r| r.contains(px, py))
        {
            self.window.notifications.close_panel();
            self.window.notification_panel_rect = None;
        }

        let out = crate::ui::notifications::render_notifications_overlay(
            ui,
            &mut self.window.notifications,
            STATUSBAR_HEIGHT,
        );
        self.window.notification_panel_rect = out.panel_rect;
        if out.closed_panel && !self.has_blocking_modal(ui) {
            self.window.viewport.request_focus();
        }
    }

    fn handle_profile_panel_action(&mut self, action: ProfilePanelAction, ui: &mut Ui<'_>) {
        match action {
            ProfilePanelAction::Connect(profile) => {
                self.close_settings(ui);
                self.begin_ssh_connect(profile, false, ui);
            }
            ProfilePanelAction::Save { profile, secret } => {
                let profile_name = profile.name.clone();
                let id = self.services.profile_store.upsert(profile);
                let mut notices = Vec::new();
                if let Err(err) = self.services.profile_store.save() {
                    notices.push(t!("app.notices.save_failed", err = err).into_owned());
                }
                if let Some(secret_val) = secret
                    && let Err(err) = self.services.credentials.set_secret(&id, &secret_val)
                {
                    notices
                        .push(t!("app.notices.credential_manager_error", err = err).into_owned());
                }
                if !notices.is_empty() {
                    self.window.notifications.warning(
                        t!("app.notifications.profile_save_warning"),
                        notices.join(" · "),
                        Some(profile_name),
                    );
                }
                self.window.overlays.profile_panel.notice = if notices.is_empty() {
                    Some(ProfileNotice::success(t!("app.notices.profile_saved")))
                } else {
                    Some(ProfileNotice::warning(notices.join(" · ")))
                };
            }
            ProfilePanelAction::Delete(id) => {
                self.services.profile_store.remove(&id);
                let _ = self.services.credentials.delete_secret(&id);
                if let Err(err) = self.services.profile_store.save() {
                    self.window.notifications.error(
                        t!("app.notifications.profile_delete_failed"),
                        err.clone(),
                        Some(t!("app.sources.ssh_profiles").into_owned()),
                    );
                    self.window.overlays.profile_panel.notice = Some(ProfileNotice::error(
                        t!("app.notices.profile_delete_save_failed", err = err).into_owned(),
                    ));
                } else {
                    self.window.overlays.profile_panel.notice =
                        Some(ProfileNotice::info(t!("app.notices.profile_deleted")));
                }
            }
            ProfilePanelAction::ImportSshConfig => {
                self.apply_ssh_import_result(load_default_ssh_config());
            }
        }
    }

    fn render_host_key_overlay(&mut self, ui: &mut Ui<'_>) {
        // Auto-open when any SSH pane requests confirmation.
        if self.window.overlays.active_host_key_pane.is_none()
            && let Some(pane_id) = self.window.tabs.find_pending_host_key_pane()
        {
            self.window.overlays.active_host_key_pane = Some(pane_id);
            ui.open_dialog(HOST_KEY_DIALOG_KEY);
        }
        if let Some(pane_id) = self.window.overlays.active_host_key_pane {
            let decision = self
                .window
                .tabs
                .pane(pane_id)
                .and_then(|p| p.terminal.pending_host_key())
                .and_then(|prompt| render_host_key_dialog(ui, prompt));

            if let Some(decision) = decision {
                if let Some(pane) = self.window.tabs.pane_mut(pane_id)
                    && let Some(prompt) = pane.terminal.take_pending_host_key()
                {
                    prompt.respond(decision == HostKeyModalDecision::Trust);
                }
                self.window.overlays.active_host_key_pane = None;
                self.window.viewport.request_focus();
            } else if self
                .window
                .tabs
                .pane(pane_id)
                .and_then(|p| p.terminal.pending_host_key())
                .is_none()
            {
                // Tab was closed or session exited while prompt was open.
                ui.close_dialog(HOST_KEY_DIALOG_KEY);
                self.window.overlays.active_host_key_pane = None;
            }
        }
    }

    fn render_secret_prompt_overlay(&mut self, ui: &mut Ui<'_>) {
        if let Some(mut state) = self.window.overlays.secret_prompt.take() {
            match render_secret_prompt_dialog(ui, &mut state) {
                Some(SecretPromptDecision::Connect) => {
                    if state.save_to_keyring
                        && !state.secret.is_empty()
                        && let Err(err) = self
                            .services
                            .credentials
                            .set_secret(&state.profile.id, &state.secret)
                    {
                        log::warn!("Failed to save secret to Credential Manager: {err}");
                        self.window.notifications.warning(
                            t!("app.notifications.credential_save_failed"),
                            err,
                            Some(state.profile.name.clone()),
                        );
                    }
                    let waker = ui.waker();
                    self.launch_ssh_session(
                        state.profile,
                        Some(state.secret),
                        state.reconnect_active_tab,
                        waker,
                    );
                }
                Some(SecretPromptDecision::Cancel) => {
                    self.window.viewport.request_focus();
                }
                None => {
                    self.window.overlays.secret_prompt = Some(state);
                }
            }
        }
    }

    fn render_rename_tab_overlay(&mut self, ui: &mut Ui<'_>) {
        if let Some(mut state) = self.window.overlays.rename_tab.take() {
            if self.window.tabs.tab(state.tab_id).is_none() {
                ui.close_dialog(RENAME_TAB_DIALOG_KEY);
                self.window.viewport.request_focus();
            } else {
                match render_rename_tab_dialog(ui, &mut state) {
                    Some(RenameTabDecision::Save(title)) => {
                        self.window.tabs.set_tab_title(state.tab_id, title);
                        self.window.viewport.request_focus();
                    }
                    Some(RenameTabDecision::Cancel) => {
                        self.window.viewport.request_focus();
                    }
                    None => {
                        self.window.overlays.rename_tab = Some(state);
                    }
                }
            }
        }
    }

    fn render_edit_group_overlay(&mut self, ui: &mut Ui<'_>) {
        if let Some(mut state) = self.window.overlays.edit_group.take() {
            if self.window.tabs.group(state.group_id).is_none() {
                ui.close_dialog(EDIT_GROUP_DIALOG_KEY);
                self.window.viewport.request_focus();
            } else {
                match render_edit_group_dialog(ui, &mut state) {
                    Some(EditGroupDecision::Save { name, color }) => {
                        self.window.tabs.rename_group(state.group_id, name);
                        self.window.tabs.set_group_color(state.group_id, color);
                        self.window.viewport.request_focus();
                    }
                    Some(EditGroupDecision::Cancel) => {
                        self.window.viewport.request_focus();
                    }
                    None => {
                        self.window.overlays.edit_group = Some(state);
                    }
                }
            }
        }
    }
}

fn format_ssh_import_notice(report: SshImportReport, save_err: Option<&str>) -> ProfileNotice {
    if report.parsed == 0 {
        ProfileNotice::info(t!("app.notices.ssh_import_empty"))
    } else if report.imported > 0 {
        if let Some(err) = save_err {
            ProfileNotice::warning(
                t!(
                    "app.notices.ssh_import_partial",
                    parsed = report.parsed,
                    imported = report.imported,
                    skipped = report.skipped,
                    err = err
                )
                .into_owned(),
            )
        } else {
            ProfileNotice::success(
                t!(
                    "app.notices.ssh_import_success",
                    parsed = report.parsed,
                    imported = report.imported,
                    skipped = report.skipped
                )
                .into_owned(),
            )
        }
    } else {
        ProfileNotice::info(
            t!(
                "app.notices.ssh_import_up_to_date",
                parsed = report.parsed,
                skipped = report.skipped
            )
            .into_owned(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{ProfileStore, SshAuthMethod};

    #[test]
    fn format_ssh_import_notice_covers_all_report_variants() {
        let empty = format_ssh_import_notice(
            SshImportReport {
                parsed: 0,
                imported: 0,
                skipped: 0,
            },
            None,
        );
        assert_eq!(empty.tone, crate::ui::profiles::ProfileNoticeTone::Info);
        assert!(empty.message.contains("parsed 0"));
        assert!(empty.message.contains("imported 0"));
        assert!(empty.message.contains("skipped 0"));

        let added = format_ssh_import_notice(
            SshImportReport {
                parsed: 4,
                imported: 3,
                skipped: 1,
            },
            None,
        );
        assert_eq!(added.tone, crate::ui::profiles::ProfileNoticeTone::Success);
        assert!(added.message.contains("parsed 4"));
        assert!(added.message.contains("imported 3 new"));
        assert!(added.message.contains("skipped 1"));

        let save_failed = format_ssh_import_notice(
            SshImportReport {
                parsed: 2,
                imported: 2,
                skipped: 0,
            },
            Some("disk full"),
        );
        assert_eq!(
            save_failed.tone,
            crate::ui::profiles::ProfileNoticeTone::Warning
        );
        assert!(save_failed.message.contains("parsed 2"));
        assert!(save_failed.message.contains("imported 2 new"));
        assert!(save_failed.message.contains("skipped 0"));
        assert!(save_failed.message.contains("disk full"));

        let up_to_date = format_ssh_import_notice(
            SshImportReport {
                parsed: 3,
                imported: 0,
                skipped: 3,
            },
            None,
        );
        assert_eq!(
            up_to_date.tone,
            crate::ui::profiles::ProfileNoticeTone::Info
        );
        assert!(up_to_date.message.contains("parsed 3"));
        assert!(up_to_date.message.contains("imported 0 new"));
        assert!(up_to_date.message.contains("skipped 3"));
    }

    #[test]
    fn apply_ssh_import_result_updates_notice_clears_filters_and_handles_reimport_and_error() {
        let temp_dir =
            std::env::temp_dir().join(format!("termc_app_import_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        let temp_path = temp_dir.join("profiles.toml");

        let mut app = TermcApp::new();
        app.services.profile_store = ProfileStore::load(temp_path.clone());
        app.window.overlays.profile_panel.search_query = "stale-filter".to_string();
        app.window.overlays.profile_panel.selected_group = Some("Old Group".to_string());

        let batch = vec![
            SshProfile {
                id: "ip-git".to_string(),
                name: "192.168.31.254".to_string(),
                group: Some("SSH Config".to_string()),
                host: "192.168.31.254".to_string(),
                port: 2222,
                username: "git".to_string(),
                auth: SshAuthMethod::Password,
                keepalive_secs: 30,
            },
            SshProfile {
                id: "ip-nqcpn".to_string(),
                name: "192.168.31.254".to_string(),
                group: Some("SSH Config".to_string()),
                host: "192.168.31.254".to_string(),
                port: 49999,
                username: "nqcpn".to_string(),
                auth: SshAuthMethod::Password,
                keepalive_secs: 30,
            },
        ];

        // First import adds both, saves to temp_path, and clears stale filters.
        app.apply_ssh_import_result(Ok(batch.clone()));
        assert_eq!(app.services.profile_store.profiles().len(), 2);
        assert!(app.window.overlays.profile_panel.search_query.is_empty());
        assert_eq!(app.window.overlays.profile_panel.selected_group, None);
        let notice = app
            .window
            .overlays
            .profile_panel
            .notice
            .as_ref()
            .expect("import notice");
        assert_eq!(notice.tone, crate::ui::profiles::ProfileNoticeTone::Success);
        assert!(notice.message.contains("parsed 2"));
        assert!(notice.message.contains("imported 2 new"));
        assert!(notice.message.contains("skipped 0"));
        assert!(temp_path.exists());

        // Re-import with stale filters set skips both and clears filters so entries remain visible.
        app.window.overlays.profile_panel.search_query = "missing".to_string();
        app.window.overlays.profile_panel.selected_group = Some("Other".to_string());
        app.apply_ssh_import_result(Ok(batch));
        assert_eq!(app.services.profile_store.profiles().len(), 2);
        assert!(app.window.overlays.profile_panel.search_query.is_empty());
        assert_eq!(app.window.overlays.profile_panel.selected_group, None);
        let reimport_notice = app
            .window
            .overlays
            .profile_panel
            .notice
            .as_ref()
            .expect("reimport notice");
        assert_eq!(
            reimport_notice.tone,
            crate::ui::profiles::ProfileNoticeTone::Info
        );
        assert!(reimport_notice.message.contains("parsed 2"));
        assert!(reimport_notice.message.contains("imported 0 new"));
        assert!(reimport_notice.message.contains("skipped 2"));

        // Error case sets an error notice without touching existing profiles.
        app.apply_ssh_import_result(Err("permission denied".to_string()));
        let err_notice = app
            .window
            .overlays
            .profile_panel
            .notice
            .as_ref()
            .expect("error notice");
        assert_eq!(
            err_notice.tone,
            crate::ui::profiles::ProfileNoticeTone::Error
        );
        assert!(err_notice.message.contains("permission denied"));
        assert_eq!(app.services.profile_store.profiles().len(), 2);

        app.window.tabs.close_all();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn app_import_and_profile_notices_translate_to_chinese() {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = crate::i18n::apply_locale(crate::i18n::LanguagePreference::Auto);
            }
        }
        let _guard = Guard;

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::ZhCn);
        let empty = format_ssh_import_notice(
            SshImportReport {
                parsed: 0,
                imported: 0,
                skipped: 0,
            },
            None,
        );
        assert!(empty.message.contains("未找到具体主机条目"));

        let added = format_ssh_import_notice(
            SshImportReport {
                parsed: 4,
                imported: 3,
                skipped: 1,
            },
            None,
        );
        assert!(added.message.contains("已解析 4"));
        assert!(added.message.contains("新导入 3"));
        assert!(added.message.contains("已跳过 1"));

        let mut app = TermcApp::new();
        crate::i18n::apply_locale(crate::i18n::LanguagePreference::ZhCn);
        app.apply_ssh_import_result(Err("permission denied".to_string()));
        assert_eq!(
            app.window.notifications.items()[0].title,
            "SSH 配置导入失败"
        );
        assert_eq!(
            app.window.notifications.items()[0].message,
            "permission denied"
        );
        assert!(
            app.window
                .overlays
                .profile_panel
                .notice
                .as_ref()
                .unwrap()
                .message
                .contains("permission denied")
        );
        app.window.tabs.close_all();
    }
}
