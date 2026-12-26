//! SSH profile create/edit form state, validation, and rendering.

use std::fmt::Display;
use std::path::PathBuf;

use cpui::{FileDialog, Ui};

use crate::i18n::t;
use crate::profile::{SshAuthMethod, SshProfile};
use crate::ui::ChromeColors;
use crate::ui::profiles::ProfilePanelAction;

pub(crate) const KEY_FILE_DIALOG_KEY: &str = "ssh-private-key-file";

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
    #[cfg(test)]
    pub save_btn_rect: Option<cpui::Rect>,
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
            #[cfg(test)]
            save_btn_rect: None,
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
            #[cfg(test)]
            save_btn_rect: None,
        }
    }

    pub fn validate(&self) -> Result<(SshProfile, Option<String>), String> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err(t!("profiles.validation.host_empty").into_owned());
        }
        let username = self.username.trim();
        if username.is_empty() {
            return Err(t!("profiles.validation.username_empty").into_owned());
        }
        let port: u16 = self
            .port
            .trim()
            .parse()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| t!("profiles.validation.port_invalid").into_owned())?;
        let keepalive_secs: u64 = self
            .keepalive_secs
            .trim()
            .parse()
            .map_err(|_| t!("profiles.validation.keepalive_invalid").into_owned())?;

        let auth = if self.use_private_key {
            let kp = self.key_path.trim();
            if kp.is_empty() {
                return Err(t!("profiles.validation.key_path_empty").into_owned());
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

pub(crate) fn render_profile_form(
    ui: &mut Ui<'_>,
    form: &mut ProfileFormState,
    actions: &mut Vec<ProfilePanelAction>,
) -> bool {
    let mut close_form = false;

    ui.scroll().fill().gap(10).children(|ui| {
        labeled_input(
            ui,
            t!("profiles.form.profile_name"),
            &mut form.name,
            &t!("profiles.form.profile_name_placeholder"),
        );
        labeled_input(
            ui,
            t!("profiles.form.group"),
            &mut form.group,
            &t!("profiles.form.group_placeholder"),
        );

        ui.row().w_fill().gap(8).children(|ui| {
            ui.column().w_fill().gap(4).children(|ui| {
                ui.text(t!("profiles.form.host")).text_size(12).muted();
                ui.text_input(&mut form.host)
                    .placeholder(t!("profiles.form.host_placeholder"))
                    .w_fill();
            });
            ui.column().w(96).gap(4).children(|ui| {
                ui.text(t!("profiles.form.port")).text_size(12).muted();
                ui.text_input(&mut form.port).placeholder("22").w_fill();
            });
        });

        labeled_input(ui, t!("profiles.form.username"), &mut form.username, "root");

        // Auth method selector.
        ui.column().w_fill().gap(4).children(|ui| {
            ui.text(t!("profiles.form.authentication"))
                .text_size(12)
                .muted();
            ui.row().w_fill().gap(8).children(|ui| {
                let pw_label = t!("profiles.auth.password");
                let pw_btn = if !form.use_private_key {
                    ui.button(pw_label).small().primary()
                } else {
                    ui.button(pw_label).small().outline()
                };
                if pw_btn.clicked() {
                    form.use_private_key = false;
                }

                let key_label = t!("profiles.auth.private_key");
                let key_btn = if form.use_private_key {
                    ui.button(key_label).small().primary()
                } else {
                    ui.button(key_label).small().outline()
                };
                if key_btn.clicked() {
                    form.use_private_key = true;
                }
            });
        });

        if form.use_private_key {
            ui.column().w_fill().gap(4).children(|ui| {
                ui.text(t!("profiles.form.key_path")).text_size(12).muted();
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.text_input(&mut form.key_path)
                        .placeholder(r"C:\Users\you\.ssh\id_ed25519")
                        .w_fill();
                    if ui
                        .button(t!("profiles.form.browse"))
                        .small()
                        .outline()
                        .clicked()
                    {
                        let mut dlg =
                            FileDialog::open_file().title(t!("profiles.form.select_key_title"));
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
                ui.text(t!("profiles.form.passphrase_label"))
                    .text_size(12)
                    .muted();
                let ph = if form.editing_id.is_some() {
                    t!("profiles.form.passphrase_edit_placeholder")
                } else {
                    t!("profiles.form.passphrase_new_placeholder")
                };
                ui.text_input(&mut form.secret)
                    .password()
                    .placeholder(ph)
                    .w_fill();
            });
        } else {
            ui.column().w_fill().gap(4).children(|ui| {
                ui.text(t!("profiles.form.password_label"))
                    .text_size(12)
                    .muted();
                let ph = if form.editing_id.is_some() {
                    t!("profiles.form.password_edit_placeholder")
                } else {
                    t!("profiles.form.password_new_placeholder")
                };
                ui.text_input(&mut form.secret)
                    .password()
                    .placeholder(ph)
                    .w_fill();
            });
        }

        labeled_input(
            ui,
            t!("profiles.form.keepalive_label"),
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
        if ui.button(t!("common.cancel")).outline().clicked() {
            close_form = true;
        }
        let save_resp = ui
            .button(t!("profiles.form.save_profile"))
            .primary()
            .response();
        #[cfg(test)]
        {
            form.save_btn_rect = Some(save_resp.rect());
        }
        if save_resp.clicked() {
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

fn labeled_input(ui: &mut Ui<'_>, label: impl Display, value: &mut String, placeholder: &str) {
    ui.column().w_fill().gap(4).children(|ui| {
        ui.text(label).text_size(12).muted();
        ui.text_input(value).placeholder(placeholder).w_fill();
    });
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
