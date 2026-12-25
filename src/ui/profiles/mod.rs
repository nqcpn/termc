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
}
