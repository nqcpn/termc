//! SFTP sidebar header, path input, breadcrumbs, status banners, sort bar,
//! and directory listing rows.

use cpui::{Color, IconName, Rect, Sizing, Ui};

use crate::sftp::{
    SftpEntry, SftpEntryKind, SftpSortKey, format_bytes, format_mtime, format_permissions,
    parent_remote_path, sort_and_filter_entries,
};
use crate::ui::{ChromeColors, truncate_for_width};

use super::{
    PaneSftpState, SftpSidebarAction, dialogs, horizontal_divider, open_download_dialog,
    open_upload_dialog, sidebar_icon_button,
};

enum RowAction {
    OpenDir(String),
    Download(SftpEntry),
    Rename(SftpEntry),
    Delete(SftpEntry),
}

pub(super) fn render_header(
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
                open_upload_dialog(ui);
            }

            if sidebar_icon_button(ui, IconName::FolderPlus, "New folder", !ready) {
                dialogs::open_mkdir_dialog(ui, state);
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

    horizontal_divider(ui);
}

pub(super) fn render_path_bar(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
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

pub(super) fn render_breadcrumbs(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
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

pub(super) fn render_banners(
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

pub(super) fn render_sort_bar(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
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

    horizontal_divider(ui);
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

pub(super) fn render_file_list(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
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

    let mut row_action: Option<RowAction> = None;

    ui.scroll().fill().py(4).gap(2).children(|ui| {
        for entry in &visible {
            ui.key(&entry.full_path, |ui| {
                if let Some(action) = render_file_row(ui, entry) {
                    row_action = Some(action);
                }
            });
        }
    });

    if let Some(action) = row_action {
        match action {
            RowAction::OpenDir(dir) => state.navigate_to(dir),
            RowAction::Download(entry) => open_download_dialog(ui, state, entry),
            RowAction::Rename(entry) => dialogs::open_rename_dialog(ui, state, entry),
            RowAction::Delete(entry) => dialogs::open_delete_dialog(ui, state, entry),
        }
    }
}

fn render_file_row(ui: &mut Ui<'_>, entry: &SftpEntry) -> Option<RowAction> {
    let mut action = None;
    let (icon, icon_color) = match entry.kind {
        SftpEntryKind::Dir => (IconName::Folder, ChromeColors::TAB_ACCENT),
        SftpEntryKind::Symlink => (IconName::ExternalLink, Color::hex(0xc678dd)),
        SftpEntryKind::File | SftpEntryKind::Other => (IconName::File, ChromeColors::TEXT_MUTED),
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
            let row_resp = ui
                .canvas(Sizing::FILL, 30)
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
                    let name = truncate_for_width(&entry.name, avail, |s| p.measure(name_font, s));
                    p.text(name_font, (20.0, 2.0), &name, ChromeColors::TEXT_PRIMARY);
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
                action = Some(RowAction::OpenDir(entry.full_path.clone()));
            }

            // Inline action buttons: Download (files), Rename, Delete.
            if entry.kind != SftpEntryKind::Dir
                && sidebar_icon_button(ui, IconName::Download, "Download…", false)
            {
                action = Some(RowAction::Download(entry.clone()));
            }
            if sidebar_icon_button(ui, IconName::Edit, "Rename", false) {
                action = Some(RowAction::Rename(entry.clone()));
            }
            if sidebar_icon_button(ui, IconName::Trash, "Delete", false) {
                action = Some(RowAction::Delete(entry.clone()));
            }
        });

    action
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
