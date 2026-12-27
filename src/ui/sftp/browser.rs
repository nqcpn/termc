//! SFTP sidebar header, path input, breadcrumbs, status banners, sort bar,
//! and directory listing rows.

use cpui::{CursorIcon, IconName, Rect, Sizing, Ui};

use crate::i18n::t;
use crate::sftp::{
    SftpEntry, SftpEntryKind, SftpSortKey, format_bytes, format_mtime, format_permissions,
    parent_remote_path, sort_and_filter_entries,
};
use crate::ui::{ChromeColors, truncate_for_width};

use super::drag::{DirRowHitRect, DragOutStep, UploadDropTarget};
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
            ui.text(t!("sftp.title"))
                .text_size(12)
                .font_semibold()
                .text_color(ChromeColors::TEXT_PRIMARY);
            ui.spacer();

            let ready = ssh_connected && state.client.is_some();

            // One-click terminal `cd` into current SFTP directory.
            let cd_label = t!("sftp.tools.cd_terminal");
            if sidebar_icon_button(ui, IconName::Terminal, &cd_label, !ready) {
                *action = Some(SftpSidebarAction::TerminalCd(state.current_dir.clone()));
            }

            let upload_label = t!("sftp.tools.upload_file");
            if sidebar_icon_button(ui, IconName::Upload, &upload_label, !ready) {
                open_upload_dialog(ui);
            }

            let new_folder_label = t!("sftp.tools.new_folder");
            if sidebar_icon_button(ui, IconName::FolderPlus, &new_folder_label, !ready) {
                dialogs::open_mkdir_dialog(ui, state);
            }

            let refresh_label = t!("sftp.tools.refresh");
            if sidebar_icon_button(ui, IconName::Refresh, &refresh_label, !ready) {
                let dir = state.current_dir.clone();
                state.navigate_to(dir);
            }

            let hidden_icon = if state.show_hidden {
                IconName::Eye
            } else {
                IconName::EyeOff
            };
            let hidden_tip = if state.show_hidden {
                t!("sftp.tools.hide_hidden")
            } else {
                t!("sftp.tools.show_hidden")
            };
            if sidebar_icon_button(ui, hidden_icon, &hidden_tip, false) {
                state.show_hidden = !state.show_hidden;
            }

            let close_label = t!("sftp.tools.close");
            if sidebar_icon_button(ui, IconName::Close, &close_label, false) {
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
            let parent_label = t!("sftp.path.parent");
            if sidebar_icon_button(ui, IconName::ArrowUp, &parent_label, at_root) {
                let parent = parent_remote_path(&state.current_dir);
                state.navigate_to(parent);
            }

            let input = ui
                .text_input(&mut state.path_input)
                .placeholder(t!("sftp.path.placeholder"))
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
            .bg(ChromeColors::DANGER_BG)
            .items_center()
            .children(|ui| {
                ui.text(&err)
                    .text_size(11)
                    .text_color(ChromeColors::STATUS_EXITED)
                    .truncate()
                    .w_fill();
                if ui.button(t!("sftp.status.retry")).small().ghost().clicked() {
                    *action = Some(SftpSidebarAction::ReconnectSftp);
                }
            });
    } else if let Some(notice) = state.notice.clone() {
        ui.row()
            .w_fill()
            .px(10)
            .py(5)
            .gap(6)
            .bg(ChromeColors::SFTP_NOTICE_BG)
            .items_center()
            .children(|ui| {
                ui.text(&notice)
                    .text_size(11)
                    .text_color(ChromeColors::TEXT_PRIMARY)
                    .truncate()
                    .w_fill();
                let dismiss_label = t!("sftp.status.dismiss");
                if sidebar_icon_button(ui, IconName::Close, &dismiss_label, false) {
                    state.notice = None;
                }
            });
    }
}

pub(super) fn render_sort_bar(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    ui.row()
        .w_fill()
        .h(30)
        .px(10)
        .gap(6)
        .bg(ChromeColors::SFTP_SUBHEADER_BG)
        .items_center()
        .children(|ui| {
            let name = t!("sftp.sort.name");
            sort_button(ui, &name, SftpSortKey::Name, state);
            ui.spacer();
            let size = t!("sftp.sort.size");
            sort_button(ui, &size, SftpSortKey::Size, state);
            let modified = t!("sftp.sort.modified");
            sort_button(ui, &modified, SftpSortKey::Modified, state);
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

pub(super) fn render_file_list(
    ui: &mut Ui<'_>,
    state: &mut PaneSftpState,
    hover_target: Option<&UploadDropTarget>,
    sidebar_action: &mut Option<SftpSidebarAction>,
) {
    state.last_dir_row_rects.clear();

    // Advance outbound drag-out gesture state machine before handling row clicks.
    let (pointer, down, released, cancel, touch) = {
        let input = ui.input();
        (
            input.pointer,
            input.down,
            input.released,
            input.cancel,
            input.touch,
        )
    };
    if let DragOutStep::StartDrag(entry) = state.drag_out.update(pointer, down, released, cancel) {
        *sidebar_action = Some(SftpSidebarAction::StartOutboundDrag(entry));
    }
    if state.drag_out.is_started() {
        ui.set_cursor(CursorIcon::Grabbing);
    }
    let suppress_click = state.drag_out.take_suppress_click();

    if state.loading && state.entries.is_empty() {
        let ((), resp) = ui
            .column()
            .fill()
            .p(20)
            .items_center()
            .justify_center()
            .children_with_response(|ui| {
                ui.text(t!("sftp.status.loading")).text_size(12).muted();
            });
        state.last_file_list_rect = Some(resp.rect());
        if let Some(target) = hover_target {
            render_drop_zone_banner(ui, target);
        }
        return;
    }

    let visible = sort_and_filter_entries(
        &state.entries,
        state.show_hidden,
        state.sort_key,
        state.sort_asc,
    );

    if visible.is_empty() {
        let mut container = ui
            .column()
            .fill()
            .p(20)
            .gap(6)
            .items_center()
            .justify_center();
        if hover_target.is_some() {
            container = container
                .bg(ChromeColors::TAB_ACCENT.alpha(0.08))
                .border(1, ChromeColors::TAB_ACCENT);
        }
        let ((), resp) = container.children_with_response(|ui| {
            ui.text(t!("sftp.status.empty")).text_size(12).muted();
            ui.text(t!("sftp.status.empty_hint")).text_size(11).muted();
        });
        state.last_file_list_rect = Some(resp.rect());
        if let Some(target) = hover_target {
            render_drop_zone_banner(ui, target);
        }
        return;
    }

    let mut row_action: Option<RowAction> = None;
    let mut pressed_row: Option<SftpEntry> = None;
    let mut dir_row_rects: Vec<DirRowHitRect> = Vec::new();
    let highlight_list_bg = matches!(hover_target, Some(UploadDropTarget::CurrentDir { .. }));
    let hovered_subdir = hover_target.and_then(UploadDropTarget::subdir_path);

    let mut scroll = ui.scroll().fill().py(4).gap(2);
    if highlight_list_bg {
        scroll = scroll
            .bg(ChromeColors::TAB_ACCENT.alpha(0.06))
            .border(1, ChromeColors::TAB_ACCENT.alpha(0.65));
    }

    let ((), list_resp) = scroll.children_with_response(|ui| {
        for entry in &visible {
            let is_drop_folder = entry.kind == SftpEntryKind::Dir
                && hovered_subdir == Some(entry.full_path.as_str());
            ui.key(&entry.full_path, |ui| {
                let (act, row_rect, row_pressed) =
                    render_file_row(ui, entry, is_drop_folder, suppress_click);
                if entry.kind == SftpEntryKind::Dir {
                    dir_row_rects.push(DirRowHitRect {
                        name: entry.name.clone(),
                        full_path: entry.full_path.clone(),
                        rect: row_rect,
                    });
                }
                if row_pressed {
                    pressed_row = Some(entry.clone());
                }
                if let Some(action) = act {
                    row_action = Some(action);
                }
            });
        }
    });

    state.last_file_list_rect = Some(list_resp.rect());
    state.last_dir_row_rects = dir_row_rects;

    // Render drop-zone banner below the scroll area so hovering a file over the
    // sidebar never shifts visible directory rows vertically under the pointer.
    if let Some(target) = hover_target {
        render_drop_zone_banner(ui, target);
    }

    if let Some(entry) = pressed_row
        && !touch
        && !state.has_open_modal()
        && let Some(origin) = pointer
    {
        state.drag_out.on_row_pressed(entry, origin);
    }

    if let Some(action) = row_action {
        match action {
            RowAction::OpenDir(dir) => state.navigate_to(dir),
            RowAction::Download(entry) => open_download_dialog(ui, state, entry),
            RowAction::Rename(entry) => dialogs::open_rename_dialog(ui, state, entry),
            RowAction::Delete(entry) => dialogs::open_delete_dialog(ui, state, entry),
        }
    }
}

fn render_drop_zone_banner(ui: &mut Ui<'_>, target: &UploadDropTarget) {
    let label = target.banner_label();
    ui.row()
        .w_fill()
        .px(10)
        .py(6)
        .gap(6)
        .bg(ChromeColors::TAB_ACCENT.alpha(0.16))
        .border(1, ChromeColors::TAB_ACCENT)
        .items_center()
        .children(|ui| {
            ui.icon(IconName::Upload)
                .size(13)
                .text_color(ChromeColors::TAB_ACCENT);
            ui.text(&label)
                .text_size(11)
                .font_semibold()
                .text_color(ChromeColors::TEXT_PRIMARY)
                .truncate();
        });
}

fn render_file_row(
    ui: &mut Ui<'_>,
    entry: &SftpEntry,
    is_drop_folder: bool,
    suppress_click: bool,
) -> (Option<RowAction>, Rect, bool) {
    let mut action = None;
    let mut row_pressed = false;
    let (icon, icon_color) = match entry.kind {
        SftpEntryKind::Dir => (IconName::Folder, ChromeColors::TAB_ACCENT),
        SftpEntryKind::Symlink => (IconName::ExternalLink, ChromeColors::SYMLINK_ACCENT),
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

    let mut row = ui
        .row()
        .w_fill()
        .h(34)
        .px(8)
        .gap(6)
        .hover(|s| s.bg(ChromeColors::TAB_INACTIVE_HOVER))
        .items_center();

    if is_drop_folder {
        row = row
            .bg(ChromeColors::TAB_ACCENT.alpha(0.22))
            .border(1, ChromeColors::TAB_ACCENT)
            .rounded(4);
    }

    let ((), row_container_resp) = row.children_with_response(|ui| {
        // Clickable / draggable name + metadata region.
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

        if row_resp.pressed() && ui.input().pressed {
            row_pressed = true;
        }

        if !suppress_click && row_resp.clicked() && entry.kind == SftpEntryKind::Dir {
            action = Some(RowAction::OpenDir(entry.full_path.clone()));
        }

        if is_drop_folder {
            ui.text(t!("sftp.row.drop_here"))
                .text_size(10)
                .font_semibold()
                .text_color(ChromeColors::TAB_ACCENT);
        } else {
            // Inline action buttons: Download (files), Rename, Delete.
            let download_label = t!("sftp.row.download");
            if entry.kind != SftpEntryKind::Dir
                && sidebar_icon_button(ui, IconName::Download, &download_label, false)
            {
                action = Some(RowAction::Download(entry.clone()));
            }
            let rename_label = t!("sftp.row.rename");
            if sidebar_icon_button(ui, IconName::Edit, &rename_label, false) {
                action = Some(RowAction::Rename(entry.clone()));
            }
            let delete_label = t!("sftp.row.delete");
            if sidebar_icon_button(ui, IconName::Trash, &delete_label, false) {
                action = Some(RowAction::Delete(entry.clone()));
            }
        }
    });

    (action, row_container_resp.rect(), row_pressed)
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
