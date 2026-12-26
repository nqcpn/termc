//! SFTP settings category: default hidden-file visibility.

use cpui::Ui;

use crate::settings::AppSettings;
use crate::ui::settings::{SettingsAction, SettingsViewState, setting_row};

pub(super) fn render_sftp_category(
    ui: &mut Ui<'_>,
    state: &mut SettingsViewState,
    settings: &AppSettings,
    actions: &mut Vec<SettingsAction>,
) {
    let mut show_hidden = settings.sftp_show_hidden;
    setting_row(
        ui,
        "Show hidden files by default",
        "Display dotfiles in newly opened SFTP file browser sidebars. You can still toggle visibility per tab from the SFTP header.",
        |ui| {
            let resp = ui
                .switch(&mut show_hidden, "")
                .aria_label("Show hidden files by default")
                .response();
            #[cfg(test)]
            {
                state.content_rects.sftp_show_hidden_switch = Some(resp.rect());
            }
            if resp.changed() {
                actions.push(SettingsAction::SetSftpShowHidden(show_hidden));
            }
        },
    );

    #[cfg(not(test))]
    let _ = state;
}
