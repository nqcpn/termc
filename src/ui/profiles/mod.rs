//! Tabby-style SSH Profile Manager sheet, Host Key verification dialog,
//! and runtime secret prompt dialog.

pub mod dialogs;
pub mod form;

pub use dialogs::{
    HOST_KEY_DIALOG_KEY, HostKeyModalDecision, SECRET_PROMPT_DIALOG_KEY, SecretPromptDecision,
    SecretPromptState, render_host_key_dialog, render_secret_prompt_dialog,
};
pub use form::ProfileFormState;

use cpui::{Color, IconName, Rect, Ui};

use crate::profile::{SshAuthMethod, SshProfile};
use crate::ui::ChromeColors;

pub const PROFILES_SHEET_KEY: &str = "ssh-profiles";

/// Visual tone for inline status notices in the SSH Profiles sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileNoticeTone {
    Success,
    Info,
    Warning,
    Error,
}

/// Status banner shown at the top of the SSH Profiles list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileNotice {
    pub tone: ProfileNoticeTone,
    pub message: String,
}

impl ProfileNotice {
    pub fn success(message: impl Into<String>) -> Self {
        Self {
            tone: ProfileNoticeTone::Success,
            message: message.into(),
        }
    }

    pub fn info(message: impl Into<String>) -> Self {
        Self {
            tone: ProfileNoticeTone::Info,
            message: message.into(),
        }
    }

    pub fn warning(message: impl Into<String>) -> Self {
        Self {
            tone: ProfileNoticeTone::Warning,
            message: message.into(),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            tone: ProfileNoticeTone::Error,
            message: message.into(),
        }
    }
}

/// UI state owned by `TermcApp` for the SSH Profiles manager sheet.
#[derive(Debug, Default)]
pub struct ProfilePanelState {
    pub search_query: String,
    pub selected_group: Option<String>,
    pub form: Option<ProfileFormState>,
    pub notice: Option<ProfileNotice>,
    pub search_was_focused: bool,
    pub search_select_all_pending: bool,
    #[cfg(test)]
    pub search_rect: Option<cpui::Rect>,
}

impl ProfilePanelState {
    /// Reset both the text search query and group filter.
    pub fn clear_filters(&mut self) {
        self.search_query.clear();
        self.selected_group = None;
        self.search_select_all_pending = false;
    }

    /// Clear `selected_group` if that group no longer exists, and clear active
    /// filters if they would hide all existing profiles.
    pub fn clear_stale_filters(&mut self, profiles: &[SshProfile], groups: &[String]) {
        if let Some(grp) = &self.selected_group
            && !groups.iter().any(|g| g == grp)
        {
            self.selected_group = None;
        }
        if profiles.is_empty() {
            return;
        }
        let has_active_filter =
            !self.search_query.trim().is_empty() || self.selected_group.is_some();
        if !has_active_filter {
            return;
        }
        let q = self.search_query.trim().to_lowercase();
        let any_match = profiles
            .iter()
            .any(|p| profile_matches_filter(p, &q, self.selected_group.as_deref()));
        if !any_match {
            self.clear_filters();
        }
    }
}

/// Slice-level mirror of `ProfileStore::filter` used until the panel accepts `&ProfileStore`.
fn profile_matches_filter(
    profile: &SshProfile,
    normalized_query: &str,
    selected_group: Option<&str>,
) -> bool {
    if let Some(grp) = selected_group
        && profile.group.as_deref() != Some(grp)
    {
        return false;
    }
    if normalized_query.is_empty() {
        return true;
    }
    profile.name.to_lowercase().contains(normalized_query)
        || profile.host.to_lowercase().contains(normalized_query)
        || profile.username.to_lowercase().contains(normalized_query)
        || profile
            .group
            .as_deref()
            .is_some_and(|g| g.to_lowercase().contains(normalized_query))
}

/// Actions emitted by the SSH Profiles sheet.
#[derive(Debug, Clone)]
pub enum ProfilePanelAction {
    Connect(SshProfile),
    Save {
        profile: SshProfile,
        secret: Option<String>,
    },
    Delete(String),
    ImportSshConfig,
}

/// Render the SSH Profiles sheet (list + search + groups + add/edit form).
pub fn render_profiles_sheet(
    ui: &mut Ui<'_>,
    state: &mut ProfilePanelState,
    profiles: &[SshProfile],
    groups: &[String],
) -> Vec<ProfilePanelAction> {
    let mut actions = Vec::new();
    let title = match &state.form {
        Some(f) if f.editing_id.is_some() => "Edit SSH Profile",
        Some(_) => "New SSH Profile",
        None => "SSH Profiles",
    };

    // Handle native file picker result for private key selection.
    if let Some([chosen]) = ui.file_dialog_result(form::KEY_FILE_DIALOG_KEY)
        && let Some(form) = &mut state.form
    {
        form.key_path = chosen.to_string_lossy().into_owned();
    }

    if !ui.is_dialog_open(PROFILES_SHEET_KEY) || state.form.is_some() {
        state.search_was_focused = false;
        state.search_select_all_pending = false;
    }

    ui.sheet(PROFILES_SHEET_KEY)
        .title(title)
        .size(440)
        .children(|ui| {
            if let Some(form) = &mut state.form {
                if form::render_profile_form(ui, form, &mut actions) {
                    state.form = None;
                }
            } else {
                render_profile_list(ui, state, profiles, groups, &mut actions);
            }
        });

    actions
}

fn render_profile_list(
    ui: &mut Ui<'_>,
    state: &mut ProfilePanelState,
    profiles: &[SshProfile],
    groups: &[String],
    actions: &mut Vec<ProfilePanelAction>,
) {
    if let Some(grp) = &state.selected_group
        && !groups.iter().any(|g| g == grp)
    {
        state.selected_group = None;
    }

    // Top toolbar: New Profile + Import ~/.ssh/config.
    ui.row().w_fill().gap(8).items_center().children(|ui| {
        if ui
            .button("New Profile")
            .icon(IconName::Plus)
            .primary()
            .clicked()
        {
            state.notice = None;
            state.form = Some(ProfileFormState::default());
        }
        if ui
            .button("Import ~/.ssh/config")
            .icon(IconName::Download)
            .outline()
            .clicked()
        {
            actions.push(ProfilePanelAction::ImportSshConfig);
        }
    });

    // Search input with native clear button and auto-select-all on re-activation.
    let search_resp = ui
        .text_input(&mut state.search_query)
        .placeholder("Filter by name, host, user, or group…")
        .autofocus()
        .clearable()
        .w_fill()
        .response();
    ui.focus_on_open(&search_resp);

    let search_focused = search_resp.focused();
    if search_focused && !state.search_was_focused && !state.search_query.is_empty() {
        state.search_select_all_pending = true;
    }
    if state.search_select_all_pending {
        if !search_focused || state.search_query.is_empty() {
            state.search_select_all_pending = false;
        } else if !ui.input().down {
            let has_drag_selection = ui
                .text_selection(&search_resp)
                .is_some_and(|sel| !sel.range().is_empty());
            if !has_drag_selection {
                ui.select_text(&search_resp, 0..state.search_query.len());
            }
            state.search_select_all_pending = false;
        }
    }
    state.search_was_focused = search_focused;
    #[cfg(test)]
    {
        state.search_rect = Some(search_resp.rect());
    }

    // Group filter bar (when groups exist).
    if !groups.is_empty() {
        ui.flow().w_fill().gap(6).children(|ui| {
            let all_active = state.selected_group.is_none();
            let all_btn = if all_active {
                ui.button("All").small().primary()
            } else {
                ui.button("All").small().outline()
            };
            if all_btn.clicked() {
                state.selected_group = None;
            }
            for grp in groups {
                let active = state.selected_group.as_deref() == Some(grp.as_str());
                let btn = if active {
                    ui.button(grp).small().primary()
                } else {
                    ui.button(grp).small().outline()
                };
                if btn.clicked() {
                    state.selected_group = Some(grp.clone());
                }
            }
        });
    }

    if let Some(notice) = state.notice.clone() {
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
                    state.notice = None;
                }
            });
    }

    // Filter matching profiles.
    let q = state.search_query.trim().to_lowercase();
    let filtered: Vec<&SshProfile> = profiles
        .iter()
        .filter(|p| profile_matches_filter(p, &q, state.selected_group.as_deref()))
        .collect();

    if filtered.is_empty() {
        ui.column()
            .w_fill()
            .py(28)
            .gap(8)
            .items_center()
            .children(|ui| {
                let msg = if profiles.is_empty() {
                    "No SSH profiles yet. Create one or import ~/.ssh/config."
                } else {
                    "No SSH profiles match the current filter."
                };
                ui.text(msg).muted();
                if !profiles.is_empty() && ui.button("Clear Filter").small().outline().clicked() {
                    state.clear_filters();
                }
            });
        return;
    }

    ui.scroll().fill().gap(8).children(|ui| {
        for profile in filtered {
            ui.key(&profile.id, |ui| {
                let auth_badge = match &profile.auth {
                    SshAuthMethod::Password => "Password",
                    SshAuthMethod::PrivateKey { .. } => "Private Key",
                };

                ui.column()
                    .w_fill()
                    .p(12)
                    .gap(6)
                    .rounded(8)
                    .bg(Color::hex(0x161b26))
                    .border(1, ChromeColors::TAB_BORDER)
                    .children(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.icon(IconName::Lock)
                                .size(13)
                                .text_color(ChromeColors::TAB_ACCENT);
                            ui.text(&profile.name)
                                .font_semibold()
                                .text_color(ChromeColors::TEXT_PRIMARY)
                                .truncate();
                            ui.spacer();
                            if let Some(group) = &profile.group {
                                ui.text(group)
                                    .text_size(11)
                                    .text_color(ChromeColors::TEXT_MUTED);
                            }
                        });

                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(format_args!(
                                "{}@{}:{} · {}",
                                profile.username, profile.host, profile.port, auth_badge
                            ))
                            .mono()
                            .text_size(11)
                            .text_color(ChromeColors::TEXT_MUTED)
                            .truncate();
                        });

                        ui.row().w_fill().gap(6).pt(2).children(|ui| {
                            if ui.button("Connect").small().primary().clicked() {
                                actions.push(ProfilePanelAction::Connect(profile.clone()));
                                ui.close_dialog(PROFILES_SHEET_KEY);
                            }
                            if ui
                                .button("Edit")
                                .icon(IconName::Edit)
                                .small()
                                .ghost()
                                .clicked()
                            {
                                state.notice = None;
                                state.form = Some(ProfileFormState::from_profile(profile));
                            }
                            ui.spacer();
                            if ui
                                .button("Delete")
                                .icon(IconName::Trash)
                                .small()
                                .ghost()
                                .clicked()
                            {
                                actions.push(ProfilePanelAction::Delete(profile.id.clone()));
                            }
                        });
                    });
            });
        }
    });
}

fn notice_dismiss_button(ui: &mut Ui<'_>) -> bool {
    let resp = ui.canvas(20, 20).aria_label("Dismiss notice").paint(|p| {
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
    ui.tooltip(&resp, "Dismiss");
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{App, Context, Offscreen, Theme};

    struct TestSheetApp {
        state: ProfilePanelState,
        open_once: bool,
        blur_once: bool,
        search_rect: Option<cpui::Rect>,
        last_selection: Option<std::ops::Range<usize>>,
    }

    impl App for TestSheetApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            if std::mem::take(&mut self.open_once) {
                ui.open_dialog(PROFILES_SHEET_KEY);
            }
            if std::mem::take(&mut self.blur_once) {
                ui.clear_focus();
            }
            ui.column().fill().children(|_| {});
            let _ = render_profiles_sheet(ui, &mut self.state, &[], &[]);
            // Mirror reading search box selection by checking focused state.
            let _ = (&mut self.search_rect, &mut self.last_selection);
        }
    }

    #[test]
    fn search_input_auto_selects_on_open_and_reactivation_and_clears() {
        let mut app = TestSheetApp {
            state: ProfilePanelState {
                search_query: "prod-api".to_string(),
                ..Default::default()
            },
            open_once: true,
            blur_once: false,
            search_rect: None,
            last_selection: None,
        };
        let mut target = Offscreen::new(900.0, 600.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

        // Frame 1: open sheet -> search box focuses and selects all "prod-api".
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.state.search_was_focused);
        assert!(!app.state.search_select_all_pending);

        // Typing a character should replace the selected "prod-api" with "x".
        ctx.input.text = "x".to_string();
        ctx.frame(&mut target, &mut app);
        ctx.input.text.clear();
        assert_eq!(
            app.state.search_query, "x",
            "opening sheet should auto-select existing search text"
        );

        // Append more text, then blur search box.
        ctx.input.text = "yz".to_string();
        ctx.frame(&mut target, &mut app);
        ctx.input.text.clear();
        assert_eq!(app.state.search_query, "xyz");

        app.blur_once = true;
        ctx.frame(&mut target, &mut app);
        assert!(!app.state.search_was_focused);

        // Re-activate by clicking into the search box at its actual layout rect.
        let rect = app.state.search_rect.expect("search box rect");
        let click_x = rect.x + rect.w * 0.25;
        let click_y = rect.y + rect.h * 0.5;
        ctx.input.pointer = Some((click_x, click_y));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(app.state.search_was_focused);

        ctx.input.text = "q".to_string();
        ctx.frame(&mut target, &mut app);
        ctx.input.text.clear();
        assert_eq!(
            app.state.search_query, "q",
            "re-activating search box by click should auto-select all text"
        );

        // Click the trailing clearable button just to the right of the inner text rect.
        let rect = app.state.search_rect.expect("updated search box rect");
        let clear_x = rect.x + rect.w + 12.0;
        let clear_y = rect.y + rect.h * 0.5;
        ctx.input.pointer = Some((clear_x, clear_y));
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(
            app.state.search_query.is_empty(),
            "clicking clear button should clear search query (rect={rect:?}, clear=({clear_x},{clear_y}), query={:?})",
            app.state.search_query
        );
    }

    fn test_profile(id: &str, name: &str, group: Option<&str>, host: &str) -> SshProfile {
        SshProfile {
            id: id.to_string(),
            name: name.to_string(),
            group: group.map(str::to_owned),
            host: host.to_string(),
            port: 22,
            username: "alice".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        }
    }

    #[test]
    fn clear_filters_and_clear_stale_filters_behave_correctly() {
        let profiles = vec![
            test_profile("p1", "Prod API", Some("SSH Config"), "prod.example.com"),
            test_profile("p2", "Home Lab", Some("Lab"), "192.168.1.2"),
        ];
        let groups = vec!["Lab".to_string(), "SSH Config".to_string()];

        let mut state = ProfilePanelState {
            search_query: "prod".to_string(),
            selected_group: Some("SSH Config".to_string()),
            search_select_all_pending: true,
            ..Default::default()
        };
        // Matching query + valid group are preserved.
        state.clear_stale_filters(&profiles, &groups);
        assert_eq!(state.search_query, "prod");
        assert_eq!(state.selected_group.as_deref(), Some("SSH Config"));

        // Missing group alone is dropped while matching query stays.
        state.selected_group = Some("Deleted".to_string());
        state.clear_stale_filters(&profiles, &groups);
        assert_eq!(state.selected_group, None);
        assert_eq!(state.search_query, "prod");

        // Zero-match query clears both query and group filter.
        state.search_query = "no-such-host".to_string();
        state.selected_group = Some("Lab".to_string());
        state.search_select_all_pending = true;
        state.clear_stale_filters(&profiles, &groups);
        assert!(state.search_query.is_empty());
        assert_eq!(state.selected_group, None);
        assert!(!state.search_select_all_pending);

        // Explicit clear_filters resets everything unconditionally.
        state.search_query = "prod".to_string();
        state.selected_group = Some("Lab".to_string());
        state.search_select_all_pending = true;
        state.clear_filters();
        assert!(state.search_query.is_empty());
        assert_eq!(state.selected_group, None);
        assert!(!state.search_select_all_pending);
    }

    #[test]
    fn render_profiles_sheet_shows_notice_and_clears_stale_selected_group() {
        struct NoticeSheetApp {
            state: ProfilePanelState,
            profiles: Vec<SshProfile>,
            groups: Vec<String>,
            open_once: bool,
        }

        impl App for NoticeSheetApp {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                if std::mem::take(&mut self.open_once) {
                    ui.open_dialog(PROFILES_SHEET_KEY);
                }
                ui.column().fill().children(|_| {});
                let _ = render_profiles_sheet(ui, &mut self.state, &self.profiles, &self.groups);
            }
        }

        let mut app = NoticeSheetApp {
            state: ProfilePanelState {
                selected_group: Some("RemovedGroup".to_string()),
                notice: Some(ProfileNotice::success(
                    "~/.ssh/config: parsed 3, imported 2 new, skipped 1.",
                )),
                ..Default::default()
            },
            profiles: vec![test_profile("p1", "Prod", Some("SSH Config"), "10.0.0.1")],
            groups: vec!["SSH Config".to_string()],
            open_once: true,
        };
        let mut target = Offscreen::new(900.0, 600.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

        ctx.frame(&mut target, &mut app);
        assert_eq!(app.state.selected_group, None);
        assert!(app.state.notice.is_some());
    }
}
