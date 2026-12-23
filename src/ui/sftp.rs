//! Tabby-style SFTP sidebar panel: breadcrumb/path navigation, sortable directory
//! listing, native Windows upload/download dialogs, concurrent transfer progress
//! queue with cancel, mkdir/rename/delete modals, and one-click terminal `cd`.

use cpui::{Color, FileDialog, IconName, Rect, Sizing, Ui};

use crate::sftp::{
    SftpClient, SftpEntry, SftpEntryKind, SftpEvent, SftpSortKey, TransferDirection, TransferItem,
    TransferStatus, format_bytes, format_mtime, format_permissions, parent_remote_path,
    sort_and_filter_entries,
};
use crate::ui::ChromeColors;

pub const SFTP_SIDEBAR_WIDTH: f32 = 360.0;
const UPLOAD_FILE_DIALOG_KEY: &str = "sftp-upload-file";
const DOWNLOAD_FILE_DIALOG_KEY: &str = "sftp-download-file";
const MKDIR_DIALOG_KEY: &str = "sftp-mkdir";
const RENAME_DIALOG_KEY: &str = "sftp-rename";
const DELETE_DIALOG_KEY: &str = "sftp-delete";

/// Per-SSH-pane SFTP browser and transfer queue state.
pub struct PaneSftpState {
    pub client: Option<SftpClient>,
    pub current_dir: String,
    pub path_input: String,
    pub entries: Vec<SftpEntry>,
    pub loading: bool,
    pub show_hidden: bool,
    pub sort_key: SftpSortKey,
    pub sort_asc: bool,
    pub transfers: Vec<TransferItem>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub pending_download: Option<(String, Option<u64>)>,
    pub mkdir_name: Option<String>,
    pub rename_target: Option<(String, String)>,
    pub delete_target: Option<SftpEntry>,
}

impl Default for PaneSftpState {
    fn default() -> Self {
        Self {
            client: None,
            current_dir: "/".to_string(),
            path_input: "/".to_string(),
            entries: Vec::new(),
            loading: false,
            show_hidden: false,
            sort_key: SftpSortKey::Name,
            sort_asc: true,
            transfers: Vec::new(),
            notice: None,
            error: None,
            pending_download: None,
            mkdir_name: None,
            rename_target: None,
            delete_target: None,
        }
    }
}

impl PaneSftpState {
    /// Drain all pending [`SftpEvent`]s from the background SFTP client.
    pub fn poll_events(&mut self) -> bool {
        let Some(client) = &self.client else {
            return false;
        };
        let mut changed = false;
        while let Some(event) = client.try_recv() {
            changed = true;
            match event {
                SftpEvent::Connected { initial_dir } => {
                    self.current_dir = initial_dir.clone();
                    self.path_input = initial_dir;
                    self.loading = true;
                    self.error = None;
                }
                SftpEvent::DirLoaded { path, entries } => {
                    self.current_dir = path.clone();
                    self.path_input = path;
                    self.entries = entries;
                    self.loading = false;
                    self.error = None;
                }
                SftpEvent::MutationDone { message, .. } => {
                    self.notice = Some(message);
                    self.error = None;
                }
                SftpEvent::TransferUpdated(item) => {
                    if let Some(existing) = self.transfers.iter_mut().find(|t| t.id == item.id) {
                        *existing = item;
                    } else {
                        self.transfers.push(item);
                    }
                }
                SftpEvent::Error(err) => {
                    self.loading = false;
                    self.error = Some(err);
                }
            }
        }
        changed
    }

    pub fn has_open_modal(&self) -> bool {
        self.mkdir_name.is_some() || self.rename_target.is_some() || self.delete_target.is_some()
    }

    pub fn close(&mut self) {
        if let Some(client) = self.client.take() {
            client.close();
        }
    }

    fn navigate_to(&mut self, path: String) {
        let target = if path.trim().is_empty() {
            "/".to_string()
        } else {
            path.trim().to_string()
        };
        self.path_input = target.clone();
        self.loading = true;
        self.error = None;
        self.notice = None;
        if let Some(client) = &self.client {
            client.list_dir(target);
        }
    }
}

/// High-level actions returned by the SFTP sidebar to `TermcApp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SftpSidebarAction {
    Close,
    TerminalCd(String),
    ReconnectSftp,
}

/// Render the right-docked SFTP sidebar panel and its companion dialogs.
pub fn render_sftp_sidebar(
    ui: &mut Ui<'_>,
    state: &mut PaneSftpState,
    ssh_connected: bool,
) -> Option<SftpSidebarAction> {
    let mut action = None;

    // 1. Handle native Windows upload/download file dialog outcomes.
    if let Some([local_path]) = ui.file_dialog_result(UPLOAD_FILE_DIALOG_KEY) {
        let local_path = local_path.clone();
        let remote_dir = state.current_dir.clone();
        if let Some(client) = &state.client {
            client.upload(local_path, remote_dir);
        }
    }
    if let Some([save_path]) = ui.file_dialog_result(DOWNLOAD_FILE_DIALOG_KEY) {
        let save_path = save_path.clone();
        if let Some((remote_path, total_bytes)) = state.pending_download.take()
            && let Some(client) = &state.client
        {
            client.download(remote_path, save_path, total_bytes);
        }
    }

    // 2. Main docked sidebar container (1px left border + panel body).
    ui.row().w(SFTP_SIDEBAR_WIDTH).h_fill().children(|ui| {
        ui.row()
            .w(1)
            .h_fill()
            .bg(ChromeColors::BORDER)
            .children(|_| {});

        ui.column()
            .fill()
            .bg(ChromeColors::TAB_INACTIVE_BG)
            .children(|ui| {
                render_header(ui, state, ssh_connected, &mut action);

                if !ssh_connected {
                    ui.column()
                        .fill()
                        .p(20)
                        .gap(8)
                        .items_center()
                        .justify_center()
                        .children(|ui| {
                            ui.text("Waiting for SSH connection…").text_size(12).muted();
                        });
                    return;
                }

                if state.client.is_none() {
                    ui.column()
                        .fill()
                        .p(20)
                        .gap(10)
                        .items_center()
                        .justify_center()
                        .children(|ui| {
                            ui.text("SFTP channel is not connected.")
                                .text_size(12)
                                .muted();
                            if ui.button("Connect SFTP").small().primary().clicked() {
                                action = Some(SftpSidebarAction::ReconnectSftp);
                            }
                        });
                    return;
                }

                render_path_bar(ui, state);
                render_breadcrumbs(ui, state);
                render_banners(ui, state, &mut action);
                render_sort_bar(ui, state);
                render_file_list(ui, state);
                render_transfers(ui, state);
            });
    });

    // 3. Companion modals (New Folder / Rename / Delete confirmation).
    render_mkdir_dialog(ui, state);
    render_rename_dialog(ui, state);
    render_delete_dialog(ui, state);

    action
}

fn render_header(
    ui: &mut Ui<'_>,
    state: &mut PaneSftpState,
    ssh_connected: bool,
    action: &mut Option<SftpSidebarAction>,
) {
    ui.row()
        .w_fill()
        .h(34)
        .px(10)
        .gap(4)
        .bg(ChromeColors::TITLEBAR_BG)
        .items_center()
        .children(|ui| {
            ui.icon(IconName::Folder)
                .size(14)
                .text_color(ChromeColors::TAB_ACCENT);
            ui.text("SFTP")
                .text_size(12)
                .font_semibold()
                .text_color(ChromeColors::TEXT_PRIMARY);
            ui.spacer();

            let ready = ssh_connected && state.client.is_some();

            // One-click terminal `cd` into current SFTP directory.
            if sidebar_icon_button(
                ui,
                IconName::Terminal,
                "cd terminal to current SFTP folder",
                !ready,
            ) {
                *action = Some(SftpSidebarAction::TerminalCd(state.current_dir.clone()));
            }

            if sidebar_icon_button(ui, IconName::Upload, "Upload file…", !ready) {
                ui.show_file_dialog(
                    UPLOAD_FILE_DIALOG_KEY,
                    FileDialog::open_file().title("Upload File via SFTP"),
                );
            }

            if sidebar_icon_button(ui, IconName::FolderPlus, "New folder", !ready) {
                state.mkdir_name = Some(String::new());
                ui.open_dialog(MKDIR_DIALOG_KEY);
            }

            if sidebar_icon_button(ui, IconName::Refresh, "Refresh", !ready) {
                let dir = state.current_dir.clone();
                state.navigate_to(dir);
            }

            let hidden_icon = if state.show_hidden {
                IconName::Eye
            } else {
                IconName::EyeOff
            };
            let hidden_tip = if state.show_hidden {
                "Hide dotfiles"
            } else {
                "Show hidden files"
            };
            if sidebar_icon_button(ui, hidden_icon, hidden_tip, false) {
                state.show_hidden = !state.show_hidden;
            }

            if sidebar_icon_button(ui, IconName::Close, "Close SFTP (Ctrl+Shift+E)", false) {
                *action = Some(SftpSidebarAction::Close);
            }
        });

    ui.row()
        .w_fill()
        .h(1)
        .bg(ChromeColors::BORDER)
        .children(|_| {});
}

fn render_path_bar(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    ui.row()
        .w_fill()
        .px(8)
        .pt(8)
        .pb(4)
        .gap(6)
        .items_center()
        .children(|ui| {
            let at_root = state.current_dir == "/";
            if sidebar_icon_button(ui, IconName::ArrowUp, "Parent folder", at_root) {
                let parent = parent_remote_path(&state.current_dir);
                state.navigate_to(parent);
            }

            let input = ui
                .text_input(&mut state.path_input)
                .placeholder("/path/to/dir")
                .w_fill()
                .response();
            if input.submitted() {
                let next = state.path_input.clone();
                state.navigate_to(next);
            }
        });
}

fn render_breadcrumbs(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    let segments = breadcrumb_segments(&state.current_dir);
    let mut jump_to: Option<String> = None;

    ui.flow()
        .w_fill()
        .px(10)
        .pb(6)
        .gap(2)
        .items_center()
        .children(|ui| {
            for (idx, (label, full_path)) in segments.iter().enumerate() {
                if idx > 0 {
                    ui.text("/").text_size(11).muted();
                }
                let is_last = idx + 1 == segments.len();
                let resp = ui.button(label).small().ghost();
                if !is_last && resp.clicked() {
                    jump_to = Some(full_path.clone());
                }
            }
        });

    if let Some(path) = jump_to {
        state.navigate_to(path);
    }
}

fn render_banners(
    ui: &mut Ui<'_>,
    state: &mut PaneSftpState,
    action: &mut Option<SftpSidebarAction>,
) {
    if let Some(err) = state.error.clone() {
        ui.row()
            .w_fill()
            .px(10)
            .py(6)
            .gap(6)
            .bg(Color::hex(0x3a181c))
            .items_center()
            .children(|ui| {
                ui.text(&err)
                    .text_size(11)
                    .text_color(ChromeColors::STATUS_EXITED)
                    .truncate();
                ui.spacer();
                if ui.button("Retry").small().ghost().clicked() {
                    *action = Some(SftpSidebarAction::ReconnectSftp);
                }
            });
    } else if let Some(notice) = state.notice.clone() {
        ui.row()
            .w_fill()
            .px(10)
            .py(5)
            .gap(6)
            .bg(Color::hex(0x162233))
            .items_center()
            .children(|ui| {
                ui.text(&notice)
                    .text_size(11)
                    .text_color(ChromeColors::TEXT_PRIMARY)
                    .truncate();
                ui.spacer();
                if sidebar_icon_button(ui, IconName::Close, "Dismiss", false) {
                    state.notice = None;
                }
            });
    }
}

fn render_sort_bar(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    ui.row()
        .w_fill()
        .h(24)
        .px(10)
        .gap(6)
        .bg(Color::hex(0x0f131b))
        .items_center()
        .children(|ui| {
            sort_button(ui, "Name", SftpSortKey::Name, state);
            ui.spacer();
            sort_button(ui, "Size", SftpSortKey::Size, state);
            sort_button(ui, "Modified", SftpSortKey::Modified, state);
        });

    ui.row()
        .w_fill()
        .h(1)
        .bg(ChromeColors::BORDER)
        .children(|_| {});
}

fn sort_button(ui: &mut Ui<'_>, label: &str, key: SftpSortKey, state: &mut PaneSftpState) {
    let active = state.sort_key == key;
    let text = if active {
        if state.sort_asc {
            format!("{label} ↑")
        } else {
            format!("{label} ↓")
        }
    } else {
        label.to_string()
    };
    if ui.button(&text).small().ghost().clicked() {
        if active {
            state.sort_asc = !state.sort_asc;
        } else {
            state.sort_key = key;
            state.sort_asc = true;
        }
    }
}

fn render_file_list(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    if state.loading && state.entries.is_empty() {
        ui.column()
            .fill()
            .p(20)
            .items_center()
            .justify_center()
            .children(|ui| {
                ui.text("Loading directory…").text_size(12).muted();
            });
        return;
    }

    let visible = sort_and_filter_entries(
        &state.entries,
        state.show_hidden,
        state.sort_key,
        state.sort_asc,
    );

    if visible.is_empty() {
        ui.column()
            .fill()
            .p(20)
            .items_center()
            .justify_center()
            .children(|ui| {
                ui.text("Empty directory").text_size(12).muted();
            });
        return;
    }

    let mut open_dir: Option<String> = None;
    let mut start_download: Option<SftpEntry> = None;
    let mut start_rename: Option<SftpEntry> = None;
    let mut start_delete: Option<SftpEntry> = None;

    ui.scroll().fill().py(4).gap(2).children(|ui| {
        for entry in &visible {
            ui.key(&entry.full_path, |ui| {
                let (icon, icon_color) = match entry.kind {
                    SftpEntryKind::Dir => (IconName::Folder, ChromeColors::TAB_ACCENT),
                    SftpEntryKind::Symlink => (IconName::ExternalLink, Color::hex(0xc678dd)),
                    SftpEntryKind::File | SftpEntryKind::Other => {
                        (IconName::File, ChromeColors::TEXT_MUTED)
                    }
                };
                let meta_text = if entry.kind == SftpEntryKind::Dir {
                    format_mtime(entry.mtime)
                } else {
                    format!(
                        "{} · {}",
                        format_bytes(entry.size),
                        format_mtime(entry.mtime)
                    )
                };
                let perms = format_permissions(entry.permissions);

                ui.row()
                    .w_fill()
                    .h(34)
                    .px(8)
                    .gap(6)
                    .hover(|s| s.bg(ChromeColors::TAB_INACTIVE_HOVER))
                    .items_center()
                    .children(|ui| {
                        // Clickable name + metadata region.
                        let row_resp =
                            ui.canvas(Sizing::FILL, 30)
                                .aria_label(&entry.name)
                                .paint(|p| {
                                    let (w, h) = p.size();
                                    p.icon(
                                        icon,
                                        Rect::new(0.0, (h - 14.0) * 0.5, 14.0, 14.0),
                                        icon_color,
                                    );
                                    let name_font = cpui::Font::ui(12.0);
                                    let meta_font = cpui::Font::ui(10.0);
                                    let avail = (w - 20.0).max(16.0);
                                    let name = truncate_label(&entry.name, avail, |s| {
                                        p.measure(name_font, s)
                                    });
                                    p.text(
                                        name_font,
                                        (20.0, 2.0),
                                        &name,
                                        ChromeColors::TEXT_PRIMARY,
                                    );
                                    p.text(
                                        meta_font,
                                        (20.0, 17.0),
                                        &meta_text,
                                        ChromeColors::TEXT_MUTED,
                                    );
                                });

                        ui.tooltip(
                            &row_resp,
                            format_args!("{}\n{} · {}", entry.full_path, perms, meta_text),
                        );

                        if row_resp.clicked() && entry.kind == SftpEntryKind::Dir {
                            open_dir = Some(entry.full_path.clone());
                        }

                        // Inline action buttons: Download (files), Rename, Delete.
                        if entry.kind != SftpEntryKind::Dir
                            && sidebar_icon_button(ui, IconName::Download, "Download…", false)
                        {
                            start_download = Some(entry.clone());
                        }
                        if sidebar_icon_button(ui, IconName::Edit, "Rename", false) {
                            start_rename = Some(entry.clone());
                        }
                        if sidebar_icon_button(ui, IconName::Trash, "Delete", false) {
                            start_delete = Some(entry.clone());
                        }
                    });
            });
        }
    });

    if let Some(dir) = open_dir {
        state.navigate_to(dir);
    }
    if let Some(entry) = start_download {
        let name = entry.name.clone();
        state.pending_download = Some((entry.full_path, Some(entry.size)));
        ui.show_file_dialog(
            DOWNLOAD_FILE_DIALOG_KEY,
            FileDialog::save_file()
                .title("Download File via SFTP")
                .file_name(name),
        );
    }
    if let Some(entry) = start_rename {
        state.rename_target = Some((entry.full_path, entry.name));
        ui.open_dialog(RENAME_DIALOG_KEY);
    }
    if let Some(entry) = start_delete {
        state.delete_target = Some(entry);
        ui.open_dialog(DELETE_DIALOG_KEY);
    }
}

fn render_transfers(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    if state.transfers.is_empty() {
        return;
    }

    ui.row()
        .w_fill()
        .h(1)
        .bg(ChromeColors::BORDER)
        .children(|_| {});

    let mut cancel_id: Option<u64> = None;
    let mut clear_finished = false;

    // Explicit scroll height so `ui.scroll()` inside this fit-height footer never
    // collapses to 0px (a `Fill`-height scroll inside a `Fit` column gets 0px).
    const ROW_HEIGHT: f32 = 42.0;
    const ROW_GAP: f32 = 6.0;
    const MAX_LIST_HEIGHT: f32 = 144.0;
    let count = state.transfers.len();
    let list_h =
        (count as f32 * ROW_HEIGHT + count.saturating_sub(1) as f32 * ROW_GAP).min(MAX_LIST_HEIGHT);

    ui.column()
        .w_fill()
        .bg(ChromeColors::TITLEBAR_BG)
        .p(8)
        .gap(6)
        .children(|ui| {
            ui.row().w_fill().h(20).items_center().children(|ui| {
                ui.text(format_args!("Transfers ({count})"))
                    .text_size(11)
                    .font_semibold()
                    .text_color(ChromeColors::TEXT_MUTED);
                ui.spacer();
                let has_finished = state
                    .transfers
                    .iter()
                    .any(|t| !matches!(t.status, TransferStatus::Running));
                if has_finished && ui.button("Clear").small().ghost().clicked() {
                    clear_finished = true;
                }
            });

            ui.scroll().w_fill().h(list_h).gap(ROW_GAP).children(|ui| {
                for item in state.transfers.iter().rev() {
                    ui.key(item.id, |ui| {
                        let arrow = match item.direction {
                            TransferDirection::Upload => "↑",
                            TransferDirection::Download => "↓",
                        };
                        let fraction = match (&item.status, item.total_bytes) {
                            (TransferStatus::Completed, _) => 1.0,
                            (_, Some(total)) if total > 0 => {
                                (item.bytes_done as f32 / total as f32).clamp(0.0, 1.0)
                            }
                            _ => 0.0,
                        };
                        let bar_color = match &item.status {
                            TransferStatus::Running => ChromeColors::TAB_ACCENT,
                            TransferStatus::Completed => ChromeColors::STATUS_ONLINE,
                            TransferStatus::Cancelled => ChromeColors::STATUS_CONNECTING,
                            TransferStatus::Failed(_) => ChromeColors::STATUS_EXITED,
                        };
                        let status_text = match &item.status {
                            TransferStatus::Running => match item.total_bytes {
                                Some(total) if total > 0 => format!(
                                    "{} / {} ({:.0}%)",
                                    format_bytes(item.bytes_done),
                                    format_bytes(total),
                                    fraction * 100.0
                                ),
                                _ => format_bytes(item.bytes_done),
                            },
                            TransferStatus::Completed => {
                                format!("Done · {}", format_bytes(item.bytes_done))
                            }
                            TransferStatus::Cancelled => "Cancelled".to_string(),
                            TransferStatus::Failed(err) => format!("Failed: {err}"),
                        };

                        ui.column()
                            .w_fill()
                            .h(ROW_HEIGHT)
                            .px(6)
                            .py(4)
                            .gap(4)
                            .rounded(5)
                            .bg(ChromeColors::TAB_ACTIVE_BG)
                            .children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .h(20)
                                    .gap(6)
                                    .items_center()
                                    .children(|ui| {
                                        ui.text(format_args!("{arrow} {}", item.file_name))
                                            .text_size(11)
                                            .text_color(ChromeColors::TEXT_PRIMARY)
                                            .truncate();
                                        ui.spacer();
                                        ui.text(&status_text).text_size(10).text_color(bar_color);
                                        if item.status == TransferStatus::Running
                                            && sidebar_icon_button(
                                                ui,
                                                IconName::Close,
                                                "Cancel transfer",
                                                false,
                                            )
                                        {
                                            cancel_id = Some(item.id);
                                        }
                                    });
                                ui.canvas(Sizing::FILL, 6).paint(|p| {
                                    let (w, h) = p.size();
                                    p.rounded(
                                        Rect::new(0.0, 0.0, w, h),
                                        3.0,
                                        ChromeColors::TAB_BORDER,
                                    );
                                    if fraction > 0.0 {
                                        p.rounded(
                                            Rect::new(0.0, 0.0, (w * fraction).max(4.0), h),
                                            3.0,
                                            bar_color,
                                        );
                                    }
                                });
                            });
                    });
                }
            });
        });

    if let Some(id) = cancel_id
        && let Some(client) = &state.client
    {
        client.cancel_transfer(id);
    }
    if clear_finished {
        state
            .transfers
            .retain(|t| matches!(t.status, TransferStatus::Running));
    }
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

fn sidebar_icon_button(ui: &mut Ui<'_>, icon: IconName, label: &str, disabled: bool) -> bool {
    let resp = ui.canvas(24, 24).aria_label(label).paint(|p| {
        let hovered = !disabled && p.response().hovered();
        if hovered {
            p.rounded(
                Rect::new(0.0, 0.0, 24.0, 24.0),
                4.0,
                ChromeColors::WINDOW_BTN_HOVER,
            );
        }
        let color = if disabled {
            ChromeColors::TEXT_MUTED.alpha(0.35)
        } else if hovered {
            ChromeColors::TEXT_PRIMARY
        } else {
            ChromeColors::TEXT_MUTED
        };
        p.icon(icon, Rect::new(5.0, 5.0, 14.0, 14.0), color);
    });
    ui.tooltip(&resp, label);
    !disabled && resp.clicked()
}

fn breadcrumb_segments(path: &str) -> Vec<(String, String)> {
    let mut result = vec![("/".to_string(), "/".to_string())];
    let mut acc = String::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        acc.push('/');
        acc.push_str(part);
        result.push((part.to_string(), acc.clone()));
    }
    result
}

fn truncate_label(text: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= max_width {
        return text.to_owned();
    }
    let ellipsis = "…";
    let ellipsis_w = measure(ellipsis);
    if ellipsis_w >= max_width {
        return ellipsis.to_owned();
    }
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next_end = idx + ch.len_utf8();
        if measure(&text[..next_end]) + ellipsis_w > max_width {
            break;
        }
        end = next_end;
    }
    let mut out = String::with_capacity(end + ellipsis.len());
    out.push_str(&text[..end]);
    out.push_str(ellipsis);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{App, Context, Offscreen, Theme};
    use std::path::PathBuf;

    #[test]
    fn breadcrumb_segments_split_posix_paths() {
        assert_eq!(
            breadcrumb_segments("/"),
            vec![("/".to_string(), "/".to_string())]
        );
        assert_eq!(
            breadcrumb_segments("/home/ubuntu/app/"),
            vec![
                ("/".to_string(), "/".to_string()),
                ("home".to_string(), "/home".to_string()),
                ("ubuntu".to_string(), "/home/ubuntu".to_string()),
                ("app".to_string(), "/home/ubuntu/app".to_string()),
            ]
        );
    }

    #[test]
    fn offscreen_sftp_sidebar_renders_entries_and_transfers() {
        struct SftpHarness {
            state: PaneSftpState,
        }

        impl App for SftpHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().w(SFTP_SIDEBAR_WIDTH).h_fill().children(|ui| {
                    render_file_list(ui, &mut self.state);
                    render_transfers(ui, &mut self.state);
                });
            }
        }

        let mut harness = SftpHarness {
            state: PaneSftpState {
                current_dir: "/home/dev/project".to_string(),
                path_input: "/home/dev/project".to_string(),
                entries: vec![
                    SftpEntry {
                        name: "src".to_string(),
                        full_path: "/home/dev/project/src".to_string(),
                        kind: SftpEntryKind::Dir,
                        size: 4096,
                        mtime: Some(1_700_000_000),
                        permissions: Some(0o040755),
                    },
                    SftpEntry {
                        name: "Cargo.toml".to_string(),
                        full_path: "/home/dev/project/Cargo.toml".to_string(),
                        kind: SftpEntryKind::File,
                        size: 1234,
                        mtime: Some(1_700_000_123),
                        permissions: Some(0o100644),
                    },
                ],
                transfers: vec![TransferItem {
                    id: 1,
                    direction: TransferDirection::Download,
                    file_name: "Cargo.toml".to_string(),
                    local_path: PathBuf::from("Cargo.toml"),
                    remote_path: "/home/dev/project/Cargo.toml".to_string(),
                    bytes_done: 600,
                    total_bytes: Some(1234),
                    status: TransferStatus::Running,
                }],
                ..PaneSftpState::default()
            },
        };

        let mut target = Offscreen::new(360.0, 600.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        // Two frames so the canvas receives its laid-out width and draws the progress bar.
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);
        let snap = target.snapshot();
        assert_eq!((snap.width, snap.height), (360, 600));

        // Verify the accent progress bar (#61afef -> R~0x61, G~0xaf, B~0xef) is actually painted
        // in the bottom transfer strip (non-zero height!).
        let bottom_start = (500 * snap.width as usize).min(snap.pixels.len());
        let has_accent_bar = snap.pixels[bottom_start..].iter().any(|&px| {
            let r = ((px >> 16) & 0xff) as i32;
            let g = ((px >> 8) & 0xff) as i32;
            let b = (px & 0xff) as i32;
            (r - 0x61).abs() <= 4 && (g - 0xaf).abs() <= 4 && (b - 0xef).abs() <= 4
        });
        assert!(
            has_accent_bar,
            "transfer progress bar must be visibly rendered in the bottom transfer queue"
        );
    }
}
