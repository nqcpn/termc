//! Tabby-style SSH Profile Manager sheet, Host Key verification dialog,
//! and runtime secret prompt dialog.

use std::path::PathBuf;

use cpui::{Color, FileDialog, IconName, Rect, Ui};

use crate::profile::{SshAuthMethod, SshProfile};
use crate::session::HostKeyPrompt;
use crate::ui::ChromeColors;

pub const PROFILES_SHEET_KEY: &str = "ssh-profiles";
pub const HOST_KEY_DIALOG_KEY: &str = "ssh-host-key";
pub const SECRET_PROMPT_DIALOG_KEY: &str = "ssh-secret-prompt";
const KEY_FILE_DIALOG_KEY: &str = "ssh-private-key-file";

/// Editable form fields for creating or updating an [`SshProfile`].
#[derive(Debug, Clone)]
pub struct ProfileFormState {
    /// Empty string for a new profile; existing ID when editing.
    pub editing_id: Option<String>,
    pub name: String,
    pub group: String,
    pub host: String,
    pub port: String,
    pub username: String,
    pub use_private_key: bool,
    pub key_path: String,
    /// Password (when `!use_private_key`) or optional key passphrase (when `use_private_key`).
    /// Only written to Windows Credential Manager when non-empty.
    pub secret: String,
    pub keepalive_secs: String,
    pub error: Option<String>,
}

impl Default for ProfileFormState {
    fn default() -> Self {
        Self {
            editing_id: None,
            name: String::new(),
            group: String::new(),
            host: String::new(),
            port: "22".to_string(),
            username: default_username(),
            use_private_key: false,
            key_path: default_key_path(),
            secret: String::new(),
            keepalive_secs: "30".to_string(),
            error: None,
        }
    }
}

impl ProfileFormState {
    pub fn from_profile(profile: &SshProfile) -> Self {
        let (use_private_key, key_path) = match &profile.auth {
            SshAuthMethod::Password => (false, default_key_path()),
            SshAuthMethod::PrivateKey { key_path } => {
                (true, key_path.to_string_lossy().into_owned())
            }
        };
        Self {
            editing_id: Some(profile.id.clone()),
            name: profile.name.clone(),
            group: profile.group.clone().unwrap_or_default(),
            host: profile.host.clone(),
            port: profile.port.to_string(),
            username: profile.username.clone(),
            use_private_key,
            key_path,
            secret: String::new(),
            keepalive_secs: profile.keepalive_secs.to_string(),
            error: None,
        }
    }

    pub fn validate(&self) -> Result<(SshProfile, Option<String>), String> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err("Host cannot be empty.".to_string());
        }
        let username = self.username.trim();
        if username.is_empty() {
            return Err("Username cannot be empty.".to_string());
        }
        let port: u16 = self
            .port
            .trim()
            .parse()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| "Port must be a number between 1 and 65535.".to_string())?;
        let keepalive_secs: u64 = self
            .keepalive_secs
            .trim()
            .parse()
            .map_err(|_| "KeepAlive interval must be a non-negative integer.".to_string())?;

        let auth = if self.use_private_key {
            let kp = self.key_path.trim();
            if kp.is_empty() {
                return Err("Private key path cannot be empty.".to_string());
            }
            SshAuthMethod::PrivateKey {
                key_path: PathBuf::from(kp),
            }
        } else {
            SshAuthMethod::Password
        };

        let name = {
            let trimmed = self.name.trim();
            if trimmed.is_empty() {
                format!("{username}@{host}")
            } else {
                trimmed.to_string()
            }
        };

        let group = {
            let trimmed = self.group.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };

        let profile = SshProfile {
            id: self.editing_id.clone().unwrap_or_default(),
            name,
            group,
            host: host.to_string(),
            port,
            username: username.to_string(),
            auth,
            keepalive_secs,
        };

        let secret = if self.secret.is_empty() {
            None
        } else {
            Some(self.secret.clone())
        };

        Ok((profile, secret))
    }
}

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
    if let Some([chosen]) = ui.file_dialog_result(KEY_FILE_DIALOG_KEY)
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
                if render_profile_form(ui, form, &mut actions) {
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

fn render_profile_form(
    ui: &mut Ui<'_>,
    form: &mut ProfileFormState,
    actions: &mut Vec<ProfilePanelAction>,
) -> bool {
    let mut close_form = false;

    ui.scroll().fill().gap(10).children(|ui| {
        labeled_input(ui, "Profile Name", &mut form.name, "e.g. Prod API");
        labeled_input(ui, "Group (optional)", &mut form.group, "e.g. Production");

        ui.row().w_fill().gap(8).children(|ui| {
            ui.column().w_fill().gap(4).children(|ui| {
                ui.text("Host").text_size(12).muted();
                ui.text_input(&mut form.host)
                    .placeholder("192.168.1.10 or example.com")
                    .w_fill();
            });
            ui.column().w(84).gap(4).children(|ui| {
                ui.text("Port").text_size(12).muted();
                ui.text_input(&mut form.port).placeholder("22").w_fill();
            });
        });

        labeled_input(ui, "Username", &mut form.username, "root");

        // Auth method selector.
        ui.column().w_fill().gap(4).children(|ui| {
            ui.text("Authentication").text_size(12).muted();
            ui.row().w_fill().gap(8).children(|ui| {
                let pw_btn = if !form.use_private_key {
                    ui.button("Password").small().primary()
                } else {
                    ui.button("Password").small().outline()
                };
                if pw_btn.clicked() {
                    form.use_private_key = false;
                }

                let key_btn = if form.use_private_key {
                    ui.button("Private Key").small().primary()
                } else {
                    ui.button("Private Key").small().outline()
                };
                if key_btn.clicked() {
                    form.use_private_key = true;
                }
            });
        });

        if form.use_private_key {
            ui.column().w_fill().gap(4).children(|ui| {
                ui.text("Private Key Path").text_size(12).muted();
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.text_input(&mut form.key_path)
                        .placeholder(r"C:\Users\you\.ssh\id_ed25519")
                        .w_fill();
                    if ui.button("Browse…").small().outline().clicked() {
                        let mut dlg = FileDialog::open_file().title("Select SSH Private Key");
                        if let Some(ssh_dir) = dirs::home_dir().map(|h| h.join(".ssh"))
                            && ssh_dir.is_dir()
                        {
                            dlg = dlg.directory(ssh_dir);
                        }
                        ui.show_file_dialog(KEY_FILE_DIALOG_KEY, dlg);
                    }
                });
            });

            ui.column().w_fill().gap(4).children(|ui| {
                ui.text("Key Passphrase (saved in Windows Credential Manager)")
                    .text_size(12)
                    .muted();
                let ph = if form.editing_id.is_some() {
                    "Leave blank to keep existing passphrase"
                } else {
                    "Optional passphrase"
                };
                ui.text_input(&mut form.secret)
                    .password()
                    .placeholder(ph)
                    .w_fill();
            });
        } else {
            ui.column().w_fill().gap(4).children(|ui| {
                ui.text("Password (saved in Windows Credential Manager)")
                    .text_size(12)
                    .muted();
                let ph = if form.editing_id.is_some() {
                    "Leave blank to keep existing or prompt on connect"
                } else {
                    "Optional — will prompt on connect if blank"
                };
                ui.text_input(&mut form.secret)
                    .password()
                    .placeholder(ph)
                    .w_fill();
            });
        }

        labeled_input(
            ui,
            "KeepAlive Interval (seconds, 0 = disabled)",
            &mut form.keepalive_secs,
            "30",
        );

        if let Some(err) = &form.error {
            ui.text(err)
                .text_size(12)
                .text_color(ChromeColors::STATUS_EXITED);
        }
    });

    ui.row().w_fill().gap(8).justify_end().pt(8).children(|ui| {
        if ui.button("Cancel").outline().clicked() {
            close_form = true;
        }
        if ui.button("Save Profile").primary().clicked() {
            match form.validate() {
                Ok((profile, secret)) => {
                    form.error = None;
                    actions.push(ProfilePanelAction::Save { profile, secret });
                    close_form = true;
                }
                Err(msg) => {
                    form.error = Some(msg);
                }
            }
        }
    });

    close_form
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

fn labeled_input(ui: &mut Ui<'_>, label: &str, value: &mut String, placeholder: &str) {
    ui.column().w_fill().gap(4).children(|ui| {
        ui.text(label).text_size(12).muted();
        ui.text_input(value).placeholder(placeholder).w_fill();
    });
}

/// Decision returned by the Host Key verification modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyModalDecision {
    Trust,
    Reject,
}

/// Render the Host Key verification dialog for `prompt`.
pub fn render_host_key_dialog(
    ui: &mut Ui<'_>,
    prompt: &HostKeyPrompt,
) -> Option<HostKeyModalDecision> {
    let mut decision = None;
    let title = if prompt.is_mismatch {
        "SSH Host Key Changed!"
    } else {
        "Verify SSH Host Key"
    };

    ui.dialog(HOST_KEY_DIALOG_KEY).title(title).children(|ui| {
        ui.column().w_fill().gap(10).children(|ui| {
            if prompt.is_mismatch {
                ui.row()
                    .w_fill()
                    .p(10)
                    .rounded(6)
                    .bg(Color::hex(0x3a181c))
                    .border(1, ChromeColors::STATUS_EXITED)
                    .children(|ui| {
                        ui.text(
                            "WARNING: The remote host key has changed since your last connection. \
                             This could indicate a man-in-the-middle attack or a reinstalled server.",
                        )
                        .text_size(12)
                        .text_color(ChromeColors::STATUS_EXITED);
                    });
            } else {
                ui.text(format_args!(
                    "The authenticity of host '{}:{}' cannot be established.",
                    prompt.host, prompt.port
                ))
                .text_size(13);
            }

            ui.column()
                .w_fill()
                .p(10)
                .gap(4)
                .rounded(6)
                .bg(Color::hex(0x10141c))
                .border(1, ChromeColors::TAB_BORDER)
                .children(|ui| {
                    ui.text(format_args!("Host: {}:{}", prompt.host, prompt.port))
                        .mono()
                        .text_size(12);
                    ui.text(format_args!("Algorithm: {}", prompt.algorithm))
                        .mono()
                        .text_size(12);
                    ui.text(format_args!("Fingerprint: {}", prompt.fingerprint))
                        .mono()
                        .text_size(12);
                    if let Some(expected) = &prompt.expected_fingerprint {
                        ui.text(format_args!("Previous key: {expected}"))
                            .mono()
                            .text_size(11)
                            .muted();
                    }
                });

            ui.row().w_fill().gap(8).justify_end().pt(4).children(|ui| {
                if ui.button("Reject").outline().clicked() {
                    decision = Some(HostKeyModalDecision::Reject);
                    ui.close_dialog(HOST_KEY_DIALOG_KEY);
                }
                let trust_btn = if prompt.is_mismatch {
                    ui.button("Replace & Trust").danger()
                } else {
                    ui.button("Trust & Connect").primary()
                };
                if trust_btn.clicked() {
                    decision = Some(HostKeyModalDecision::Trust);
                    ui.close_dialog(HOST_KEY_DIALOG_KEY);
                }
            });
        });
    });

    if ui.dialog_dismissed(HOST_KEY_DIALOG_KEY) && decision.is_none() {
        decision = Some(HostKeyModalDecision::Reject);
    }

    decision
}

/// Pending state when prompting the user for a password or private-key passphrase.
#[derive(Debug, Clone)]
pub struct SecretPromptState {
    pub profile: SshProfile,
    pub is_passphrase: bool,
    pub reconnect_active_tab: bool,
    pub secret: String,
    pub save_to_keyring: bool,
}

/// Decision returned by the runtime secret prompt modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretPromptDecision {
    Connect,
    Cancel,
}

/// Render the runtime password / passphrase prompt dialog.
pub fn render_secret_prompt_dialog(
    ui: &mut Ui<'_>,
    state: &mut SecretPromptState,
) -> Option<SecretPromptDecision> {
    let mut decision = None;
    let title = if state.is_passphrase {
        format!("Passphrase for {}", state.profile.name)
    } else {
        format!("Password for {}", state.profile.name)
    };

    ui.dialog(SECRET_PROMPT_DIALOG_KEY)
        .title(&title)
        .children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.text(format_args!(
                    "{}@{}:{}",
                    state.profile.username, state.profile.host, state.profile.port
                ))
                .mono()
                .text_size(12)
                .muted();

                let input = ui
                    .text_input(&mut state.secret)
                    .password()
                    .placeholder(if state.is_passphrase {
                        "Enter private key passphrase"
                    } else {
                        "Enter SSH password"
                    })
                    .w_fill()
                    .response();

                ui.checkbox(
                    &mut state.save_to_keyring,
                    "Save in Windows Credential Manager",
                );

                ui.row().w_fill().gap(8).justify_end().pt(4).children(|ui| {
                    if ui.button("Cancel").outline().clicked() {
                        decision = Some(SecretPromptDecision::Cancel);
                        ui.close_dialog(SECRET_PROMPT_DIALOG_KEY);
                    }
                    if ui.button("Connect").primary().clicked() || input.submitted() {
                        decision = Some(SecretPromptDecision::Connect);
                        ui.close_dialog(SECRET_PROMPT_DIALOG_KEY);
                    }
                });
            });
        });

    if ui.dialog_dismissed(SECRET_PROMPT_DIALOG_KEY) && decision.is_none() {
        decision = Some(SecretPromptDecision::Cancel);
    }

    decision
}

fn default_username() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "root".to_string())
}

fn default_key_path() -> String {
    dirs::home_dir()
        .map(|h| {
            h.join(".ssh")
                .join("id_ed25519")
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_default()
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
