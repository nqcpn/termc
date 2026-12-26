//! SFTP settings category: default hidden-file visibility.

use cpui::Ui;

use crate::i18n::t;
use crate::settings::AppSettings;
use crate::ui::settings::{SettingsAction, SettingsViewState, setting_row};

pub(super) fn render_sftp_category(
    ui: &mut Ui<'_>,
    state: &mut SettingsViewState,
    settings: &AppSettings,
    actions: &mut Vec<SettingsAction>,
) {
    let mut show_hidden = settings.sftp_show_hidden;
    let show_hidden_title = t!("settings_pages.sftp.show_hidden");
    setting_row(
        ui,
        &show_hidden_title,
        t!("settings_pages.sftp.show_hidden_desc"),
        |ui| {
            let resp = ui
                .switch(&mut show_hidden, "")
                .aria_label(&show_hidden_title)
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
