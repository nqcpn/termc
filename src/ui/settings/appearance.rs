//! Appearance settings category: language, default tab bar mode, vertical rail
//! collapse, and session restore on startup.

use cpui::Ui;

use crate::i18n::{LanguagePreference, t};
use crate::settings::AppSettings;
use crate::ui::ChromeColors;
use crate::ui::settings::{SettingsAction, SettingsViewState, setting_row};

pub(super) fn render_appearance_category(
    ui: &mut Ui<'_>,
    state: &mut SettingsViewState,
    settings: &AppSettings,
    actions: &mut Vec<SettingsAction>,
) {
    setting_row(
        ui,
        t!("settings.language.title"),
        t!("settings.language.description"),
        |ui| {
            ui.row()
                .p(3)
                .gap(2)
                .rounded(6)
                .bg(ChromeColors::TAB_INACTIVE_BG)
                .border(1, ChromeColors::TAB_BORDER)
                .items_center()
                .children(|ui| {
                    for &pref in LanguagePreference::ALL {
                        let label = match pref {
                            LanguagePreference::Auto => t!("settings.language.auto"),
                            LanguagePreference::En => t!("settings.language.english"),
                            LanguagePreference::ZhCn => t!("settings.language.zh_cn"),
                        };
                        let active = settings.language == pref;
                        let resp = if active {
                            ui.button(label).small().primary().response()
                        } else {
                            ui.button(label).small().ghost().response()
                        };
                        #[cfg(test)]
                        match pref {
                            LanguagePreference::Auto => {
                                state.content_rects.language_auto_btn = Some(resp.rect());
                            }
                            LanguagePreference::En => {
                                state.content_rects.language_en_btn = Some(resp.rect());
                            }
                            LanguagePreference::ZhCn => {
                                state.content_rects.language_zh_cn_btn = Some(resp.rect());
                            }
                        }
                        if resp.clicked() && !active {
                            actions.push(SettingsAction::SetLanguage(pref));
                        }
                    }
                });
        },
    );

    setting_row(
        ui,
        t!("settings.appearance.tab_bar_mode"),
        t!("settings.appearance.tab_bar_mode_desc"),
        |ui| {
            let horiz_resp = if !settings.default_vertical_tabs {
                ui.button(t!("settings.appearance.horizontal"))
                    .small()
                    .primary()
                    .response()
            } else {
                ui.button(t!("settings.appearance.horizontal"))
                    .small()
                    .outline()
                    .response()
            };
            #[cfg(test)]
            {
                state.content_rects.horizontal_tabs_btn = Some(horiz_resp.rect());
            }
            if horiz_resp.clicked() && settings.default_vertical_tabs {
                actions.push(SettingsAction::SetDefaultVerticalTabs(false));
            }

            let vert_resp = if settings.default_vertical_tabs {
                ui.button(t!("settings.appearance.vertical"))
                    .small()
                    .primary()
                    .response()
            } else {
                ui.button(t!("settings.appearance.vertical"))
                    .small()
                    .outline()
                    .response()
            };
            #[cfg(test)]
            {
                state.content_rects.vertical_tabs_btn = Some(vert_resp.rect());
            }
            if vert_resp.clicked() && !settings.default_vertical_tabs {
                actions.push(SettingsAction::SetDefaultVerticalTabs(true));
            }
        },
    );

    let mut collapsed = settings.default_vertical_rail_collapsed;
    let collapse_title = t!("settings.appearance.collapse_vertical_rail");
    setting_row(
        ui,
        &collapse_title,
        t!("settings.appearance.collapse_vertical_rail_desc"),
        |ui| {
            let resp = ui
                .switch(&mut collapsed, "")
                .aria_label(&collapse_title)
                .response();
            #[cfg(test)]
            {
                state.content_rects.collapse_rail_switch = Some(resp.rect());
            }
            if resp.changed() {
                actions.push(SettingsAction::SetDefaultVerticalRailCollapsed(collapsed));
            }
        },
    );

    let mut restore_session = settings.restore_previous_session;
    let restore_title = t!("settings.appearance.restore_session");
    setting_row(
        ui,
        &restore_title,
        t!("settings.appearance.restore_session_desc"),
        |ui| {
            let resp = ui
                .switch(&mut restore_session, "")
                .aria_label(&restore_title)
                .response();
            #[cfg(test)]
            {
                state.content_rects.restore_session_switch = Some(resp.rect());
            }
            if resp.changed() {
                actions.push(SettingsAction::SetRestorePreviousSession(restore_session));
            }
        },
    );

    #[cfg(not(test))]
    let _ = state;
}
