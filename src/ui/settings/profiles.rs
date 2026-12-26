//! Embedded SSH Profiles & Connections category inside the Tabby-style Settings view.

use cpui::{Color, IconName, Rect, Scrollbar, Ui};

use crate::i18n::t;
use crate::profile::{SshAuthMethod, filter_profiles};
use crate::ui::ChromeColors;
use crate::ui::profiles::{
    ProfileFormState, ProfileNoticeTone, ProfilePanelAction, ProfilePanelState, form,
};
use crate::ui::settings::{SettingsAction, SettingsViewContext, SettingsViewState};

pub(super) fn render_profiles_category(
    ui: &mut Ui<'_>,
    state: &mut SettingsViewState,
    profile_panel: &mut ProfilePanelState,
    ctx: &SettingsViewContext<'_>,
    actions: &mut Vec<SettingsAction>,
) {
    // Handle native file picker result for private key selection.
    if let Some([chosen]) = ui.file_dialog_result(form::KEY_FILE_DIALOG_KEY)
        && let Some(form_state) = &mut profile_panel.form
    {
        form_state.key_path = chosen.to_string_lossy().into_owned();
    }

    let mut profile_actions = Vec::new();
    if let Some(form_state) = &mut profile_panel.form {
        profile_panel.search_was_focused = false;
        profile_panel.search_select_all_pending = false;
        profile_panel.focus_search_pending = false;

        let heading = if form_state.editing_id.is_some() {
            t!("profiles.form.edit_title")
        } else {
            t!("profiles.form.new_title")
        };
        let mut back_clicked = false;
        let mut close_form = false;

        ui.column().fill().px(24).py(18).gap(12).children(|ui| {
            ui.column().fill().max_w(680).gap(12).children(|ui| {
                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    if ui
                        .button(t!("profiles.form.back_to_profiles"))
                        .icon(IconName::ArrowLeft)
                        .small()
                        .ghost()
                        .clicked()
                    {
                        back_clicked = true;
                    }
                    ui.text(heading)
                        .text_size(14)
                        .font_semibold()
                        .text_color(ChromeColors::TEXT_PRIMARY);
                });

                ui.row()
                    .w_fill()
                    .h(1)
                    .bg(ChromeColors::BORDER)
                    .children(|_| {});

                close_form = form::render_profile_form(ui, form_state, &mut profile_actions);
            });
        });

        if back_clicked || close_form {
            profile_panel.form = None;
        }
    } else {
        render_profile_list(ui, state, profile_panel, ctx, &mut profile_actions);
    }

    actions.extend(profile_actions.into_iter().map(SettingsAction::Profile));
}

fn render_profile_list(
    ui: &mut Ui<'_>,
    state: &mut SettingsViewState,
    profile_panel: &mut ProfilePanelState,
    ctx: &SettingsViewContext<'_>,
    actions: &mut Vec<ProfilePanelAction>,
) {
    let profiles = ctx.ssh_profiles;
    let groups = ctx.ssh_groups;

    if let Some(grp) = &profile_panel.selected_group
        && !groups.iter().any(|g| g == grp)
    {
        profile_panel.selected_group = None;
    }

    ui.column().fill().px(24).py(18).gap(12).children(|ui| {
        // Sticky toolbar: + New Profile, Import ~/.ssh/config, count.
        ui.row()
            .w_fill()
            .max_w(760)
            .gap(8)
            .items_center()
            .children(|ui| {
                let new_resp = ui
                    .button(t!("profiles.list.new_profile"))
                    .icon(IconName::Plus)
                    .primary()
                    .response();
                #[cfg(test)]
                {
                    state.content_rects.new_profile_btn = Some(new_resp.rect());
                }
                if new_resp.clicked() {
                    profile_panel.notice = None;
                    profile_panel.form = Some(ProfileFormState::default());
                }

                let import_resp = ui
                    .button(t!("profiles.list.import_ssh_config"))
                    .icon(IconName::Download)
                    .outline()
                    .response();
                #[cfg(test)]
                {
                    state.content_rects.import_ssh_btn = Some(import_resp.rect());
                }
                if import_resp.clicked() {
                    actions.push(ProfilePanelAction::ImportSshConfig);
                }

                ui.spacer();
                let label = if profiles.len() == 1 {
                    t!("profiles.list.count_one")
                } else {
                    t!("profiles.list.count_many", count = profiles.len())
                };
                ui.text(label)
                    .text_size(11.5)
                    .text_color(ChromeColors::TEXT_MUTED);
            });

        // Search input with icon, clear button, and auto-select-all on re-activation.
        let mut search_rect = None;
        ui.row().w_fill().max_w(760).children(|ui| {
            let search_resp = ui
                .text_input(&mut profile_panel.search_query)
                .placeholder(t!("profiles.list.search_placeholder"))
                .icon(IconName::Search)
                .clearable()
                .w_fill()
                .response();

            if std::mem::take(&mut profile_panel.focus_search_pending) {
                ui.focus(&search_resp);
            }

            let search_focused = search_resp.focused();
            if search_focused
                && !profile_panel.search_was_focused
                && !profile_panel.search_query.is_empty()
            {
                profile_panel.search_select_all_pending = true;
            }
            if profile_panel.search_select_all_pending {
                if !search_focused || profile_panel.search_query.is_empty() {
                    profile_panel.search_select_all_pending = false;
                } else if !ui.input().down {
                    let has_drag_selection = ui
                        .text_selection(&search_resp)
                        .is_some_and(|sel| !sel.range().is_empty());
                    if !has_drag_selection {
                        ui.select_text(&search_resp, 0..profile_panel.search_query.len());
                    }
                    profile_panel.search_select_all_pending = false;
                }
            }
            profile_panel.search_was_focused = search_focused;
            search_rect = Some(search_resp.rect());
        });
        #[cfg(test)]
        {
            profile_panel.search_rect = search_rect;
        }
        #[cfg(not(test))]
        let _ = search_rect;

        // Group filter pills.
        if !groups.is_empty() {
            ui.flow().w_fill().max_w(760).gap(6).children(|ui| {
                let all_active = profile_panel.selected_group.is_none();
                let all_label = t!("profiles.list.filter_all");
                let all_btn = if all_active {
                    ui.button(all_label).small().primary()
                } else {
                    ui.button(all_label).small().outline()
                };
                if all_btn.clicked() {
                    profile_panel.selected_group = None;
                }
                for grp in groups {
                    let active = profile_panel.selected_group.as_deref() == Some(grp.as_str());
                    let btn = if active {
                        ui.button(grp).small().primary()
                    } else {
                        ui.button(grp).small().outline()
                    };
                    if btn.clicked() {
                        profile_panel.selected_group = Some(grp.clone());
                    }
                }
            });
        }

        // Dismissible status notice banner.
        if let Some(notice) = profile_panel.notice.clone() {
            let (bg, border, dot) = match notice.tone {
                ProfileNoticeTone::Success => (
                    Color::hex(0x13261d),
                    Color::hex(0x234d37),
                    ChromeColors::STATUS_ONLINE,
                ),
                ProfileNoticeTone::Info => (
                    Color::hex(0x1b2434),
                    ChromeColors::TAB_BORDER,
                    ChromeColors::TAB_ACCENT,
                ),
                ProfileNoticeTone::Warning => (
                    Color::hex(0x2d2212),
                    Color::hex(0x5c421c),
                    ChromeColors::STATUS_CONNECTING,
                ),
                ProfileNoticeTone::Error => (
                    Color::hex(0x3a181c),
                    Color::hex(0x6b2830),
                    ChromeColors::STATUS_EXITED,
                ),
            };
            ui.row()
                .w_fill()
                .max_w(760)
                .px(10)
                .py(6)
                .gap(8)
                .rounded(6)
                .bg(bg)
                .border(1, border)
                .items_center()
                .children(|ui| {
                    ui.column().w(6).h(6).rounded(3).bg(dot).children(|_| {});
                    ui.column().w_fill().children(|ui| {
                        ui.text(&notice.message)
                            .text_size(12)
                            .text_color(ChromeColors::TEXT_PRIMARY);
                    });
                    if notice_dismiss_button(ui) {
                        profile_panel.notice = None;
                    }
                });
        }

        // Filtered profile cards list.
        let filtered = filter_profiles(
            profiles,
            &profile_panel.search_query,
            profile_panel.selected_group.as_deref(),
        );

        if filtered.is_empty() {
            ui.column()
                .w_fill()
                .max_w(760)
                .py(32)
                .gap(8)
                .items_center()
                .children(|ui| {
                    let msg = if profiles.is_empty() {
                        t!("profiles.list.empty_no_profiles")
                    } else {
                        t!("profiles.list.empty_no_match")
                    };
                    ui.text(msg).muted();
                    if !profiles.is_empty()
                        && ui
                            .button(t!("profiles.list.clear_filter"))
                            .small()
                            .outline()
                            .clicked()
                    {
                        profile_panel.clear_filters();
                    }
                });
            return;
        }

        ui.scroll()
            .flex_col()
            .fill()
            .gap(8)
            .scrollbar(Scrollbar::Auto)
            .children(|ui| {
                ui.column().w_fill().max_w(760).gap(8).children(|ui| {
                    for profile in filtered {
                        ui.key(&profile.id, |ui| {
                            let auth_badge = match &profile.auth {
                                SshAuthMethod::Password => t!("profiles.auth.password"),
                                SshAuthMethod::PrivateKey { .. } => {
                                    t!("profiles.auth.private_key")
                                }
                            };

                            ui.row()
                                .w_fill()
                                .p(12)
                                .gap(12)
                                .rounded(8)
                                .bg(Color::hex(0x161b26))
                                .border(1, ChromeColors::TAB_BORDER)
                                .items_center()
                                .children(|ui| {
                                    ui.column().w_fill().gap(4).children(|ui| {
                                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                                            ui.icon(IconName::Lock)
                                                .size(13)
                                                .text_color(ChromeColors::TAB_ACCENT);
                                            ui.text(&profile.name)
                                                .font_semibold()
                                                .text_color(ChromeColors::TEXT_PRIMARY)
                                                .truncate();
                                            if let Some(group) = &profile.group {
                                                ui.badge(group);
                                            }
                                        });

                                        ui.text(format_args!(
                                            "{}@{}:{} · {}",
                                            profile.username,
                                            profile.host,
                                            profile.port,
                                            auth_badge
                                        ))
                                        .mono()
                                        .text_size(11.5)
                                        .text_color(ChromeColors::TEXT_MUTED)
                                        .truncate();
                                    });

                                    ui.row().gap(6).items_center().children(|ui| {
                                        let connect_resp = ui
                                            .button(t!("profiles.list.connect"))
                                            .small()
                                            .primary()
                                            .response();
                                        #[cfg(test)]
                                        state
                                            .content_rects
                                            .profile_connect_btns
                                            .push((profile.id.clone(), connect_resp.rect()));
                                        if connect_resp.clicked() {
                                            actions
                                                .push(ProfilePanelAction::Connect(profile.clone()));
                                        }
                                        if ui
                                            .button(t!("common.edit"))
                                            .icon(IconName::Edit)
                                            .small()
                                            .ghost()
                                            .clicked()
                                        {
                                            profile_panel.notice = None;
                                            profile_panel.form =
                                                Some(ProfileFormState::from_profile(profile));
                                        }
                                        if ui
                                            .button(t!("common.delete"))
                                            .icon(IconName::Trash)
                                            .small()
                                            .ghost()
                                            .clicked()
                                        {
                                            actions.push(ProfilePanelAction::Delete(
                                                profile.id.clone(),
                                            ));
                                        }
                                    });
                                });
                        });
                    }
                });
            });
    });

    #[cfg(not(test))]
    let _ = state;
}

fn notice_dismiss_button(ui: &mut Ui<'_>) -> bool {
    let dismiss_label = t!("profiles.list.dismiss_notice");
    let resp = ui.canvas(20, 20).aria_label(&dismiss_label).paint(|p| {
        let hovered = p.response().hovered();
        if hovered {
            p.rounded(
                Rect::new(0.0, 0.0, 20.0, 20.0),
                4.0,
                ChromeColors::WINDOW_BTN_HOVER,
            );
        }
        let color = if hovered {
            ChromeColors::TEXT_PRIMARY
        } else {
            ChromeColors::TEXT_MUTED
        };
        p.icon(IconName::Close, Rect::new(4.0, 4.0, 12.0, 12.0), color);
    });
    ui.tooltip(&resp, t!("profiles.list.dismiss_tooltip"));
    resp.clicked()
}
