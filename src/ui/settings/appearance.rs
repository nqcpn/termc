//! Appearance settings category: default tab bar mode and vertical rail collapse.

use cpui::Ui;

use crate::settings::AppSettings;
use crate::ui::settings::{SettingsAction, SettingsViewState, setting_row};

pub(super) fn render_appearance_category(
    ui: &mut Ui<'_>,
    state: &mut SettingsViewState,
    settings: &AppSettings,
    actions: &mut Vec<SettingsAction>,
) {
    setting_row(
        ui,
        "Tab bar mode",
        "Choose horizontal tabs in the titlebar or an Edge-style vertical rail. Applies immediately and saves to settings.toml.",
        |ui| {
            let horiz_resp = if !settings.default_vertical_tabs {
                ui.button("Horizontal").small().primary().response()
            } else {
                ui.button("Horizontal").small().outline().response()
            };
            #[cfg(test)]
            {
                state.content_rects.horizontal_tabs_btn = Some(horiz_resp.rect());
            }
            if horiz_resp.clicked() && settings.default_vertical_tabs {
                actions.push(SettingsAction::SetDefaultVerticalTabs(false));
            }

            let vert_resp = if settings.default_vertical_tabs {
                ui.button("Vertical").small().primary().response()
            } else {
                ui.button("Vertical").small().outline().response()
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
    setting_row(
        ui,
        "Collapse vertical tab rail by default",
        "Start vertical tabs in the compact 48px icon rail with hover-peek expansion. Applies immediately and saves to settings.toml.",
        |ui| {
            let resp = ui
                .switch(&mut collapsed, "")
                .aria_label("Collapse vertical tab rail by default")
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
    setting_row(
        ui,
        "Restore previous session on startup",
        "Save open windows, tabs, groups, and layout when closing Termc and restore them on next launch.",
        |ui| {
            let resp = ui
                .switch(&mut restore_session, "")
                .aria_label("Restore previous session on startup")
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
