//! SSH Profile manager state, form, Host Key verification dialog,
//! and runtime secret prompt dialog.
//!
//! The profile list and inline editor are rendered inside the Tabby-style
//! Settings view (`crate::ui::settings::profiles`); connection-time dialogs
//! remain independent so live SSH sessions can prompt from any view.

pub mod dialogs;
pub mod form;

pub use dialogs::{
    HOST_KEY_DIALOG_KEY, HostKeyModalDecision, SECRET_PROMPT_DIALOG_KEY, SecretPromptDecision,
    SecretPromptState, render_host_key_dialog, render_secret_prompt_dialog,
};
pub use form::ProfileFormState;

use crate::profile::{SshProfile, filter_profiles};

/// Visual tone for inline status notices in the SSH Profiles manager.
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

/// UI state owned by `TermcApp` for the embedded SSH Profiles manager.
#[derive(Debug, Default)]
pub struct ProfilePanelState {
    pub search_query: String,
    pub selected_group: Option<String>,
    pub form: Option<ProfileFormState>,
    pub notice: Option<ProfileNotice>,
    pub focus_search_pending: bool,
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
        let any_match =
            !filter_profiles(profiles, &self.search_query, self.selected_group.as_deref())
                .is_empty();
        if !any_match {
            self.clear_filters();
        }
    }
}

/// Actions emitted by the SSH Profiles manager.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::SshAuthMethod;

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

    struct LocaleGuard;

    impl Drop for LocaleGuard {
        fn drop(&mut self) {
            let _ = crate::i18n::apply_locale(crate::i18n::LanguagePreference::Auto);
        }
    }

    #[test]
    fn profiles_i18n_validation_forms_and_dialogs_render_in_en_and_zh_cn() {
        use crate::i18n::{LanguagePreference, ResolvedLocale, apply_locale, t};
        use crate::session::HostKeyPrompt;
        use cpui::{App, Context, Offscreen, Theme, Ui};

        let _guard = LocaleGuard;

        struct DialogsHarness {
            form_pw: ProfileFormState,
            form_key: ProfileFormState,
            host_unknown: HostKeyPrompt,
            host_mismatch: HostKeyPrompt,
            secret_pw: SecretPromptState,
            secret_key: SecretPromptState,
            opened: bool,
        }

        impl App for DialogsHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                if !self.opened {
                    ui.open_dialog(HOST_KEY_DIALOG_KEY);
                    ui.open_dialog(SECRET_PROMPT_DIALOG_KEY);
                    self.opened = true;
                }
                let mut actions = Vec::new();
                let _ = form::render_profile_form(ui, &mut self.form_pw, &mut actions);
                let _ = form::render_profile_form(ui, &mut self.form_key, &mut actions);
                let _ = render_host_key_dialog(ui, &self.host_unknown);
                let _ = render_host_key_dialog(ui, &self.host_mismatch);
                let _ = render_secret_prompt_dialog(ui, &mut self.secret_pw);
                let _ = render_secret_prompt_dialog(ui, &mut self.secret_key);
            }
        }

        let base_profile = test_profile("p1", "Prod API", Some("Production"), "10.0.0.1");

        for (pref, expected_locale) in [
            (LanguagePreference::En, ResolvedLocale::En),
            (LanguagePreference::ZhCn, ResolvedLocale::ZhCn),
        ] {
            assert_eq!(apply_locale(pref), expected_locale);

            // Verify validation messages localize per active locale.
            let empty_host = ProfileFormState::default();
            assert_eq!(
                empty_host.validate().unwrap_err(),
                t!("profiles.validation.host_empty").as_ref()
            );

            let empty_user = ProfileFormState {
                host: "example.com".to_string(),
                username: String::new(),
                ..Default::default()
            };
            assert_eq!(
                empty_user.validate().unwrap_err(),
                t!("profiles.validation.username_empty").as_ref()
            );

            let bad_port = ProfileFormState {
                host: "example.com".to_string(),
                username: "alice".to_string(),
                port: "0".to_string(),
                ..Default::default()
            };
            assert_eq!(
                bad_port.validate().unwrap_err(),
                t!("profiles.validation.port_invalid").as_ref()
            );

            let bad_keepalive = ProfileFormState {
                host: "example.com".to_string(),
                username: "alice".to_string(),
                keepalive_secs: "abc".to_string(),
                ..Default::default()
            };
            assert_eq!(
                bad_keepalive.validate().unwrap_err(),
                t!("profiles.validation.keepalive_invalid").as_ref()
            );

            let empty_key = ProfileFormState {
                host: "example.com".to_string(),
                username: "alice".to_string(),
                use_private_key: true,
                key_path: String::new(),
                ..Default::default()
            };
            assert_eq!(
                empty_key.validate().unwrap_err(),
                t!("profiles.validation.key_path_empty").as_ref()
            );

            if expected_locale == ResolvedLocale::En {
                assert_eq!(t!("profiles.list.new_profile"), "New Profile");
                assert_eq!(t!("profiles.host_key.verify_title"), "Verify SSH Host Key");
                assert_eq!(
                    t!("profiles.secret_prompt.password_title", name = "Prod API"),
                    "Password for Prod API"
                );
            } else {
                assert_eq!(t!("profiles.list.new_profile"), "新建配置");
                assert_eq!(t!("profiles.host_key.verify_title"), "验证 SSH 主机密钥");
                assert_eq!(
                    t!("profiles.secret_prompt.password_title", name = "Prod API"),
                    "输入 Prod API 的密码"
                );
            }

            let mut form_key = ProfileFormState::from_profile(&base_profile);
            form_key.use_private_key = true;
            let mut app = DialogsHarness {
                form_pw: ProfileFormState {
                    error: Some(t!("profiles.validation.host_empty").into_owned()),
                    ..Default::default()
                },
                form_key,
                host_unknown: HostKeyPrompt::new(
                    "prod.example.com".to_string(),
                    22,
                    "ssh-ed25519".to_string(),
                    "SHA256:abc".to_string(),
                    false,
                    None,
                    |_| {},
                ),
                host_mismatch: HostKeyPrompt::new(
                    "prod.example.com".to_string(),
                    22,
                    "ssh-ed25519".to_string(),
                    "SHA256:new".to_string(),
                    true,
                    Some("SHA256:old".to_string()),
                    |_| {},
                ),
                secret_pw: SecretPromptState {
                    profile: base_profile.clone(),
                    is_passphrase: false,
                    reconnect_active_tab: false,
                    secret: String::new(),
                    save_to_keyring: true,
                },
                secret_key: SecretPromptState {
                    profile: base_profile.clone(),
                    is_passphrase: true,
                    reconnect_active_tab: false,
                    secret: String::new(),
                    save_to_keyring: false,
                },
                opened: false,
            };

            let mut target = Offscreen::new(960.0, 720.0, 1.0).expect("offscreen");
            let mut ctx = Context::new(Theme::dark());
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
        }
    }
}
