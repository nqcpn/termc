//! Connection-time SSH dialogs (Host Key verification and runtime secret prompt).
//!
//! Separated from the SSH Profiles drawer so future multi-window views can host
//! connection dialogs independently.

use cpui::{Color, Ui};

use crate::i18n::t;
use crate::profile::SshProfile;
use crate::session::HostKeyPrompt;
use crate::ui::ChromeColors;

pub const HOST_KEY_DIALOG_KEY: &str = "ssh-host-key";
pub const SECRET_PROMPT_DIALOG_KEY: &str = "ssh-secret-prompt";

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
        t!("profiles.host_key.changed_title")
    } else {
        t!("profiles.host_key.verify_title")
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
                        ui.text(t!("profiles.host_key.mismatch_warning"))
                            .text_size(12)
                            .text_color(ChromeColors::STATUS_EXITED);
                    });
            } else {
                ui.text(t!(
                    "profiles.host_key.unknown_host",
                    host = prompt.host,
                    port = prompt.port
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
                    ui.text(t!(
                        "profiles.host_key.host",
                        host = prompt.host,
                        port = prompt.port
                    ))
                    .mono()
                    .text_size(12);
                    ui.text(t!(
                        "profiles.host_key.algorithm",
                        algorithm = prompt.algorithm
                    ))
                    .mono()
                    .text_size(12);
                    ui.text(t!(
                        "profiles.host_key.fingerprint",
                        fingerprint = prompt.fingerprint
                    ))
                    .mono()
                    .text_size(12);
                    if let Some(expected) = &prompt.expected_fingerprint {
                        ui.text(t!("profiles.host_key.previous_key", expected = expected))
                            .mono()
                            .text_size(11)
                            .muted();
                    }
                });

            ui.row().w_fill().gap(8).justify_end().pt(4).children(|ui| {
                if ui
                    .button(t!("profiles.host_key.reject"))
                    .outline()
                    .clicked()
                {
                    decision = Some(HostKeyModalDecision::Reject);
                    ui.close_dialog(HOST_KEY_DIALOG_KEY);
                }
                let trust_btn = if prompt.is_mismatch {
                    ui.button(t!("profiles.host_key.replace_and_trust"))
                        .danger()
                } else {
                    ui.button(t!("profiles.host_key.trust_and_connect"))
                        .primary()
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
        t!(
            "profiles.secret_prompt.passphrase_title",
            name = state.profile.name
        )
    } else {
        t!(
            "profiles.secret_prompt.password_title",
            name = state.profile.name
        )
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

                let placeholder = if state.is_passphrase {
                    t!("profiles.secret_prompt.passphrase_placeholder")
                } else {
                    t!("profiles.secret_prompt.password_placeholder")
                };
                let input = ui
                    .text_input(&mut state.secret)
                    .password()
                    .placeholder(placeholder)
                    .w_fill()
                    .response();

                ui.checkbox(
                    &mut state.save_to_keyring,
                    t!("profiles.secret_prompt.save_to_keyring"),
                );

                ui.row().w_fill().gap(8).justify_end().pt(4).children(|ui| {
                    if ui.button(t!("common.cancel")).outline().clicked() {
                        decision = Some(SecretPromptDecision::Cancel);
                        ui.close_dialog(SECRET_PROMPT_DIALOG_KEY);
                    }
                    if ui
                        .button(t!("profiles.secret_prompt.connect"))
                        .primary()
                        .clicked()
                        || input.submitted()
                    {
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
