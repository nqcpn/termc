//! Modal dialogs for SFTP mutations (new folder, rename, delete).

use cpui::Ui;

use crate::sftp::{SftpEntry, SftpEntryKind};

use super::PaneSftpState;

const MKDIR_DIALOG_KEY: &str = "sftp-mkdir";
const RENAME_DIALOG_KEY: &str = "sftp-rename";
const DELETE_DIALOG_KEY: &str = "sftp-delete";

pub(super) fn open_mkdir_dialog(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    state.mkdir_name = Some(String::new());
    ui.open_dialog(MKDIR_DIALOG_KEY);
}

pub(super) fn open_rename_dialog(ui: &mut Ui<'_>, state: &mut PaneSftpState, entry: SftpEntry) {
    state.rename_target = Some((entry.full_path, entry.name));
    ui.open_dialog(RENAME_DIALOG_KEY);
}

pub(super) fn open_delete_dialog(ui: &mut Ui<'_>, state: &mut PaneSftpState, entry: SftpEntry) {
    state.delete_target = Some(entry);
    ui.open_dialog(DELETE_DIALOG_KEY);
}

pub(super) fn render_dialogs(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    render_mkdir_dialog(ui, state);
    render_rename_dialog(ui, state);
    render_delete_dialog(ui, state);
}

fn render_mkdir_dialog(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    let Some(mut name) = state.mkdir_name.take() else {
        return;
    };
    let mut keep_open = true;

    ui.dialog(MKDIR_DIALOG_KEY)
        .title("New Remote Folder")
        .children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.text(format_args!("In {}", state.current_dir))
                    .mono()
                    .text_size(11)
                    .muted();
                let input = ui
                    .text_input(&mut name)
                    .placeholder("Folder name")
                    .w_fill()
                    .response();
                ui.row().w_fill().gap(8).justify_end().children(|ui| {
                    if ui.button("Cancel").outline().clicked() {
                        keep_open = false;
                        ui.close_dialog(MKDIR_DIALOG_KEY);
                    }
                    let create = ui.button("Create").primary().clicked() || input.submitted();
                    if create {
                        let trimmed = name.trim().to_string();
                        if !trimmed.is_empty()
                            && let Some(client) = &state.client
                        {
                            client.create_dir(state.current_dir.clone(), trimmed);
                        }
                        keep_open = false;
                        ui.close_dialog(MKDIR_DIALOG_KEY);
                    }
                });
            });
        });

    if ui.dialog_dismissed(MKDIR_DIALOG_KEY) {
        keep_open = false;
    }
    if keep_open {
        state.mkdir_name = Some(name);
    }
}

fn render_rename_dialog(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    let Some((old_path, mut new_name)) = state.rename_target.take() else {
        return;
    };
    let mut keep_open = true;

    ui.dialog(RENAME_DIALOG_KEY)
        .title("Rename Remote Entry")
        .children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.text(&old_path).mono().text_size(11).muted();
                let input = ui
                    .text_input(&mut new_name)
                    .placeholder("New name")
                    .w_fill()
                    .response();
                ui.row().w_fill().gap(8).justify_end().children(|ui| {
                    if ui.button("Cancel").outline().clicked() {
                        keep_open = false;
                        ui.close_dialog(RENAME_DIALOG_KEY);
                    }
                    let confirm = ui.button("Rename").primary().clicked() || input.submitted();
                    if confirm {
                        let trimmed = new_name.trim().to_string();
                        if !trimmed.is_empty()
                            && let Some(client) = &state.client
                        {
                            client.rename(state.current_dir.clone(), old_path.clone(), trimmed);
                        }
                        keep_open = false;
                        ui.close_dialog(RENAME_DIALOG_KEY);
                    }
                });
            });
        });

    if ui.dialog_dismissed(RENAME_DIALOG_KEY) {
        keep_open = false;
    }
    if keep_open {
        state.rename_target = Some((old_path, new_name));
    }
}

fn render_delete_dialog(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    let Some(entry) = state.delete_target.take() else {
        return;
    };
    let mut keep_open = true;
    let kind_str = if entry.kind == SftpEntryKind::Dir {
        "folder"
    } else {
        "file"
    };

    ui.dialog(DELETE_DIALOG_KEY)
        .title(format!("Delete {kind_str}?"))
        .children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.text(format_args!(
                    "Permanently delete '{}' on the remote server?",
                    entry.full_path
                ))
                .text_size(13);
                ui.row().w_fill().gap(8).justify_end().children(|ui| {
                    if ui.button("Cancel").outline().clicked() {
                        keep_open = false;
                        ui.close_dialog(DELETE_DIALOG_KEY);
                    }
                    if ui.button("Delete").danger().clicked() {
                        if let Some(client) = &state.client {
                            client.delete(
                                state.current_dir.clone(),
                                entry.full_path.clone(),
                                entry.kind == SftpEntryKind::Dir,
                            );
                        }
                        keep_open = false;
                        ui.close_dialog(DELETE_DIALOG_KEY);
                    }
                });
            });
        });

    if ui.dialog_dismissed(DELETE_DIALOG_KEY) {
        keep_open = false;
    }
    if keep_open {
        state.delete_target = Some(entry);
    }
}
