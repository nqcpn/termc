//! Tabby-style SFTP sidebar panel: breadcrumb/path navigation, sortable directory
//! listing, native Windows upload/download dialogs, concurrent transfer progress
//! queue with cancel, mkdir/rename/delete modals, and one-click terminal `cd`.

mod browser;
mod dialogs;
pub(crate) mod drag;
mod transfers;

use std::path::PathBuf;

use cpui::{FileDialog, IconName, Rect, Ui};

use crate::sftp::{
    SftpClient, SftpEntry, SftpEvent, SftpSortKey, TransferDirection, TransferItem, TransferStatus,
};
use crate::ui::ChromeColors;

use self::drag::{
    DirRowHitRect, SftpDragOutState, UploadDropTarget, UploadQueueSink, enqueue_dropped_paths,
    resolve_upload_drop_target,
};

/// One-shot SFTP notice drained by the app into the Notification Center.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SftpNotice {
    Error(String),
    TransferFailed {
        direction: TransferDirection,
        file_name: String,
        reason: String,
    },
    TransferCompleted {
        direction: TransferDirection,
        file_name: String,
    },
}

pub const SFTP_SIDEBAR_WIDTH: f32 = 360.0;
const UPLOAD_FILE_DIALOG_KEY: &str = "sftp-upload-file";
const DOWNLOAD_FILE_DIALOG_KEY: &str = "sftp-download-file";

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
    pub pending_notices: Vec<SftpNotice>,
    pub(crate) last_sidebar_rect: Option<Rect>,
    pub(crate) last_file_list_rect: Option<Rect>,
    pub(crate) last_dir_row_rects: Vec<DirRowHitRect>,
    pub(crate) drag_out: SftpDragOutState,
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
            pending_notices: Vec::new(),
            last_sidebar_rect: None,
            last_file_list_rect: None,
            last_dir_row_rects: Vec::new(),
            drag_out: SftpDragOutState::default(),
        }
    }
}

impl PaneSftpState {
    /// Construct a new SFTP sidebar state initialized with the user's preferred
    /// hidden-file visibility.
    pub fn with_show_hidden(show_hidden: bool) -> Self {
        Self {
            show_hidden,
            ..Self::default()
        }
    }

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
                    let prev_status = self
                        .transfers
                        .iter()
                        .find(|t| t.id == item.id)
                        .map(|t| t.status.clone());
                    let transitioned = prev_status.as_ref() != Some(&item.status);
                    if transitioned {
                        match &item.status {
                            TransferStatus::Failed(reason) => {
                                self.pending_notices.push(SftpNotice::TransferFailed {
                                    direction: item.direction,
                                    file_name: item.file_name.clone(),
                                    reason: reason.clone(),
                                });
                            }
                            TransferStatus::Completed => {
                                self.pending_notices.push(SftpNotice::TransferCompleted {
                                    direction: item.direction,
                                    file_name: item.file_name.clone(),
                                });
                            }
                            TransferStatus::Running | TransferStatus::Cancelled => {}
                        }
                    }
                    if let Some(existing) = self.transfers.iter_mut().find(|t| t.id == item.id) {
                        *existing = item;
                    } else {
                        self.transfers.push(item);
                    }
                }
                SftpEvent::Error(err) => {
                    self.loading = false;
                    self.pending_notices.push(SftpNotice::Error(err.clone()));
                    self.error = Some(err);
                }
            }
        }
        changed
    }

    pub fn drain_notices(&mut self) -> Vec<SftpNotice> {
        std::mem::take(&mut self.pending_notices)
    }

    pub fn has_open_modal(&self) -> bool {
        self.mkdir_name.is_some() || self.rename_target.is_some() || self.delete_target.is_some()
    }

    pub fn clear_cached_hit_rects(&mut self) {
        self.last_sidebar_rect = None;
        self.last_file_list_rect = None;
        self.last_dir_row_rects.clear();
        self.drag_out.reset();
    }

    pub fn close(&mut self) {
        if let Some(client) = self.client.take() {
            client.close();
        }
    }

    pub(super) fn navigate_to(&mut self, path: String) {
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
    StartOutboundDrag(SftpEntry),
}

struct ClientUploadSink<'a>(&'a SftpClient);

impl UploadQueueSink for ClientUploadSink<'_> {
    fn queue_file(&mut self, local_path: PathBuf, remote_dir: String, refresh_after: bool) {
        self.0
            .upload_with_refresh(local_path, remote_dir, refresh_after);
    }

    fn queue_dir(&mut self, local_root: PathBuf, remote_dir: String, refresh_after: bool) {
        self.0.upload_dir(local_root, remote_dir, refresh_after);
    }
}

/// Render the right-docked SFTP sidebar panel and its companion dialogs.
///
/// `overlay_blocked` is true whenever an app-level overlay (Profiles sheet,
/// Host Key / Secret Prompt / Rename / Group dialogs, or the Notifications
/// panel) covers the window so inbound OS file drops and outbound drags are
/// suppressed behind overlays.
pub fn render_sftp_sidebar(
    ui: &mut Ui<'_>,
    state: &mut PaneSftpState,
    ssh_connected: bool,
    overlay_blocked: bool,
) -> Option<SftpSidebarAction> {
    let mut action = None;

    // 1. Handle native Windows upload/download file dialog outcomes.
    handle_file_dialog_results(ui, state);

    let ready =
        ssh_connected && state.client.is_some() && !state.has_open_modal() && !overlay_blocked;
    if !ready {
        state.drag_out.reset();
    }

    // 2. Handle OS file drops onto the open SFTP sidebar (never hijack drops on the terminal!).
    if ready && !ui.dropped_files().is_empty() {
        let dropped: Vec<PathBuf> = ui.dropped_files().to_vec();
        if let Some(target) = resolve_upload_drop_target(
            ui.pointer(),
            state.last_sidebar_rect,
            state.last_file_list_rect,
            &state.last_dir_row_rects,
            &state.current_dir,
        ) && let Some(client) = &state.client
        {
            let mut sink = ClientUploadSink(client);
            let summary = enqueue_dropped_paths(&dropped, &target, &mut sink);
            if let Some(msg) = summary.notice_message() {
                if summary.total_queued() == 0 && summary.skipped_count > 0 {
                    state.error = Some(msg);
                    state.notice = None;
                } else {
                    state.notice = Some(msg);
                    state.error = None;
                }
            }
        }
    }

    let hover_target: Option<UploadDropTarget> = if ready && ui.files_hovering() {
        resolve_upload_drop_target(
            ui.pointer(),
            state.last_sidebar_rect,
            state.last_file_list_rect,
            &state.last_dir_row_rects,
            &state.current_dir,
        )
    } else {
        None
    };

    let border_color = if hover_target.is_some() {
        ChromeColors::TAB_ACCENT
    } else {
        ChromeColors::BORDER
    };

    // 3. Main docked sidebar container (1px left border + panel body).
    let ((), sidebar_resp) = ui
        .row()
        .w(SFTP_SIDEBAR_WIDTH)
        .h_fill()
        .children_with_response(|ui| {
            ui.row()
                .w(if hover_target.is_some() { 2 } else { 1 })
                .h_fill()
                .bg(border_color)
                .children(|_| {});

            ui.column()
                .fill()
                .bg(ChromeColors::TAB_INACTIVE_BG)
                .children(|ui| {
                    browser::render_header(ui, state, ssh_connected, &mut action);

                    if !ssh_connected {
                        state.last_file_list_rect = None;
                        state.last_dir_row_rects.clear();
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
                        state.last_file_list_rect = None;
                        state.last_dir_row_rects.clear();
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

                    browser::render_path_bar(ui, state);
                    browser::render_breadcrumbs(ui, state);
                    browser::render_banners(ui, state, &mut action);
                    browser::render_sort_bar(ui, state);
                    browser::render_file_list(ui, state, hover_target.as_ref(), &mut action);
                    transfers::render_transfers(ui, state);
                });
        });

    state.last_sidebar_rect = Some(sidebar_resp.rect());

    // 4. Companion modals (New Folder / Rename / Delete confirmation).
    dialogs::render_dialogs(ui, state);

    action
}

fn handle_file_dialog_results(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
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
}

pub(super) fn open_upload_dialog(ui: &mut Ui<'_>) {
    ui.show_file_dialog(
        UPLOAD_FILE_DIALOG_KEY,
        FileDialog::open_file().title("Upload File via SFTP"),
    );
}

pub(super) fn open_download_dialog(ui: &mut Ui<'_>, state: &mut PaneSftpState, entry: SftpEntry) {
    let name = entry.name.clone();
    state.pending_download = Some((entry.full_path, Some(entry.size)));
    ui.show_file_dialog(
        DOWNLOAD_FILE_DIALOG_KEY,
        FileDialog::save_file()
            .title("Download File via SFTP")
            .file_name(name),
    );
}

pub(super) fn horizontal_divider(ui: &mut Ui<'_>) {
    ui.row()
        .w_fill()
        .h(1)
        .bg(ChromeColors::BORDER)
        .children(|_| {});
}

pub(super) fn sidebar_icon_button(
    ui: &mut Ui<'_>,
    icon: IconName,
    label: &str,
    disabled: bool,
) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sftp::{SftpEntryKind, TransferDirection, TransferStatus};
    use cpui::{App, Context, Offscreen, Theme};
    use std::path::PathBuf;

    #[test]
    fn offscreen_sftp_sidebar_renders_entries_and_transfers() {
        struct SftpHarness {
            state: PaneSftpState,
        }

        impl App for SftpHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().w(SFTP_SIDEBAR_WIDTH).h_fill().children(|ui| {
                    let mut action = None;
                    browser::render_file_list(ui, &mut self.state, None, &mut action);
                    transfers::render_transfers(ui, &mut self.state);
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

    #[test]
    fn offscreen_sftp_file_list_records_dir_hit_rects_and_renders_drop_highlights() {
        struct HoverHarness {
            state: PaneSftpState,
            hover: Option<UploadDropTarget>,
        }

        impl App for HoverHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().w(SFTP_SIDEBAR_WIDTH).h_fill().children(|ui| {
                    let mut action = None;
                    browser::render_file_list(
                        ui,
                        &mut self.state,
                        self.hover.as_ref(),
                        &mut action,
                    );
                });
            }
        }

        let mut harness = HoverHarness {
            state: PaneSftpState {
                current_dir: "/home/dev".to_string(),
                path_input: "/home/dev".to_string(),
                entries: vec![
                    SftpEntry {
                        name: "src".to_string(),
                        full_path: "/home/dev/src".to_string(),
                        kind: SftpEntryKind::Dir,
                        size: 4096,
                        mtime: Some(1_700_000_000),
                        permissions: Some(0o040755),
                    },
                    SftpEntry {
                        name: "README.md".to_string(),
                        full_path: "/home/dev/README.md".to_string(),
                        kind: SftpEntryKind::File,
                        size: 256,
                        mtime: Some(1_700_000_100),
                        permissions: Some(0o100644),
                    },
                ],
                ..PaneSftpState::default()
            },
            hover: None,
        };

        let mut target = Offscreen::new(360.0, 400.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);

        assert!(harness.state.last_file_list_rect.is_some());
        assert_eq!(harness.state.last_dir_row_rects.len(), 1);
        let dir_rect_before = harness.state.last_dir_row_rects[0].rect;
        assert_eq!(
            harness.state.last_dir_row_rects[0].full_path,
            "/home/dev/src"
        );
        assert!(dir_rect_before.w > 0.0 && dir_rect_before.h > 0.0);

        // Hovering a drop onto the `src` folder row must NOT shift the directory row's Y position.
        harness.hover = Some(UploadDropTarget::Subdir {
            dir_name: "src".to_string(),
            remote_dir: "/home/dev/src".to_string(),
        });
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);
        let dir_rect_during_hover = harness.state.last_dir_row_rects[0].rect;
        assert!(
            (dir_rect_during_hover.y - dir_rect_before.y).abs() < 0.5,
            "directory row shifted vertically on hover: before={}, during={}",
            dir_rect_before.y,
            dir_rect_during_hover.y
        );

        // Clearing cached hit rects (used on tab detach/merge) resets all geometry and drag state.
        harness.state.last_sidebar_rect = Some(Rect::new(0.0, 0.0, 360.0, 400.0));
        harness.state.clear_cached_hit_rects();
        assert!(harness.state.last_sidebar_rect.is_none());
        assert!(harness.state.last_file_list_rect.is_none());
        assert!(harness.state.last_dir_row_rects.is_empty());
        assert!(!harness.state.drag_out.is_started());
    }
}
