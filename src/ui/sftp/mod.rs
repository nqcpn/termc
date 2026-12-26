//! Tabby-style SFTP sidebar panel: breadcrumb/path navigation, sortable directory
//! listing, native Windows upload/download dialogs, concurrent transfer progress
//! queue with cancel, mkdir/rename/delete modals, and one-click terminal `cd`.

mod browser;
mod dialogs;
pub(crate) mod drag;
mod transfers;

use std::path::PathBuf;

use cpui::{FileDialog, IconName, Rect, Ui};

use crate::i18n::t;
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

pub const SFTP_SIDEBAR_WIDTH: f32 = 380.0;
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
                                ui.text(t!("sftp.status.waiting_for_ssh"))
                                    .text_size(12)
                                    .muted();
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
                                ui.text(t!("sftp.status.not_connected"))
                                    .text_size(12)
                                    .muted();
                                if ui
                                    .button(t!("sftp.status.connect"))
                                    .small()
                                    .primary()
                                    .clicked()
                                {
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
        FileDialog::open_file().title(t!("sftp.file_dialog.upload_title")),
    );
}

pub(super) fn open_download_dialog(ui: &mut Ui<'_>, state: &mut PaneSftpState, entry: SftpEntry) {
    let name = entry.name.clone();
    state.pending_download = Some((entry.full_path, Some(entry.size)));
    ui.show_file_dialog(
        DOWNLOAD_FILE_DIALOG_KEY,
        FileDialog::save_file()
            .title(t!("sftp.file_dialog.download_title"))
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
pub(crate) fn render_connected_preview_for_test(
    ui: &mut Ui<'_>,
    state: &mut PaneSftpState,
    action: &mut Option<SftpSidebarAction>,
) {
    browser::render_header(ui, state, true, action);
    browser::render_path_bar(ui, state);
    browser::render_breadcrumbs(ui, state);
    browser::render_banners(ui, state, action);
    browser::render_sort_bar(ui, state);
    browser::render_file_list(ui, state, None, action);
    transfers::render_transfers(ui, state);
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

        let mut target = Offscreen::new(SFTP_SIDEBAR_WIDTH, 600.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        // Two frames so the canvas receives its laid-out width and draws the progress bar.
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);
        let snap = target.snapshot();
        assert_eq!((snap.width, snap.height), (SFTP_SIDEBAR_WIDTH as u32, 600));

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

        let mut target = Offscreen::new(SFTP_SIDEBAR_WIDTH, 400.0, 1.0).expect("offscreen");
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

    struct LocaleGuard;

    impl Drop for LocaleGuard {
        fn drop(&mut self) {
            let _ = crate::i18n::apply_locale(crate::i18n::LanguagePreference::Auto);
        }
    }

    #[test]
    fn sftp_keys_render_in_english_and_simplified_chinese() {
        use crate::i18n::{LanguagePreference, apply_locale, t};
        use std::collections::BTreeSet;

        let _reset = LocaleGuard;

        // Every `sftp.*` key present in the English bundle must render non-empty in both
        // locales, and both locales must supply the identical key set.
        let en_source = include_str!("../../../locales/en.yml");
        let zh_source = include_str!("../../../locales/zh-CN.yml");
        let collect_sftp_keys = |source: &str| -> BTreeSet<String> {
            let mut keys = BTreeSet::new();
            let mut in_sftp = false;
            let mut stack: Vec<(usize, String)> = Vec::new();
            for raw in source.lines() {
                let line = raw.strip_suffix('\r').unwrap_or(raw);
                if line.trim().is_empty() || line.trim_start().starts_with('#') {
                    continue;
                }
                let indent = line.bytes().take_while(|b| *b == b' ').count();
                let level = indent / 2;
                let content = &line[indent..];
                let Some((raw_key, raw_val)) = content.split_once(':') else {
                    continue;
                };
                let key = raw_key.trim();
                if level == 0 {
                    in_sftp = key == "sftp" && raw_val.trim().is_empty();
                    stack.clear();
                    stack.push((0, key.to_string()));
                    continue;
                }
                if !in_sftp {
                    continue;
                }
                stack.truncate(level);
                if raw_val.trim().is_empty() {
                    stack.push((level, key.to_string()));
                } else {
                    let mut full = String::from("sftp");
                    for (_, seg) in stack.iter().skip(1) {
                        full.push('.');
                        full.push_str(seg);
                    }
                    full.push('.');
                    full.push_str(key);
                    keys.insert(full);
                }
            }
            keys
        };

        let en_keys = collect_sftp_keys(en_source);
        let zh_keys = collect_sftp_keys(zh_source);
        assert!(
            !en_keys.is_empty(),
            "expected sftp.* keys in locales/en.yml"
        );
        assert_eq!(
            en_keys, zh_keys,
            "sftp.* key sets must match between en.yml and zh-CN.yml"
        );

        // Spot-check representative strings in English (default test locale).
        apply_locale(LanguagePreference::En);
        assert_eq!(t!("sftp.title"), "SFTP");
        assert_eq!(t!("sftp.status.loading"), "Loading directory…");
        assert_eq!(t!("sftp.status.empty"), "Empty directory");
        assert_eq!(
            t!("sftp.status.empty_hint"),
            "Drop files or folders here to upload"
        );
        assert_eq!(t!("sftp.tools.upload_file"), "Upload file…");
        assert_eq!(t!("sftp.tools.new_folder"), "New folder");
        assert_eq!(t!("sftp.tools.close"), "Close SFTP (Ctrl+Shift+E)");
        assert_eq!(t!("sftp.path.parent"), "Parent folder");
        assert_eq!(t!("sftp.sort.name"), "Name");
        assert_eq!(t!("sftp.row.download"), "Download…");
        assert_eq!(t!("sftp.row.rename"), "Rename");
        assert_eq!(t!("sftp.row.delete"), "Delete");
        assert_eq!(t!("sftp.file_dialog.upload_title"), "Upload File via SFTP");
        assert_eq!(
            t!("sftp.file_dialog.download_title"),
            "Download File via SFTP"
        );
        assert_eq!(t!("sftp.dialogs.mkdir.title"), "New Remote Folder");
        assert_eq!(t!("sftp.dialogs.rename.title"), "Rename Remote Entry");
        assert_eq!(t!("sftp.dialogs.delete.title_file"), "Delete file?");
        assert_eq!(t!("sftp.dialogs.delete.title_folder"), "Delete folder?");
        assert_eq!(t!("sftp.transfers.cancelled"), "Cancelled");
        assert_eq!(t!("sftp.transfers.cancel"), "Cancel transfer");

        // Placeholder substitution in English.
        assert_eq!(
            t!("sftp.drop.into", dir = "/srv/app/"),
            "Drop to upload into /srv/app/"
        );
        assert_eq!(t!("sftp.transfers.header", count = 3), "Transfers (3)");
        assert_eq!(t!("sftp.transfers.done", bytes = "1.5 KB"), "Done · 1.5 KB");
        assert_eq!(
            t!("sftp.transfers.failed", error = "permission denied"),
            "Failed: permission denied"
        );
        assert_eq!(
            t!("sftp.dialogs.mkdir.location", dir = "/home/dev"),
            "In /home/dev"
        );
        assert_eq!(
            t!("sftp.dialogs.delete.confirm_message", path = "/srv/a.txt"),
            "Permanently delete '/srv/a.txt' on the remote server?"
        );

        // Switch live to Simplified Chinese: same keys resolve to non-English text.
        apply_locale(LanguagePreference::ZhCn);
        assert_eq!(t!("sftp.title"), "SFTP");
        assert_eq!(t!("sftp.status.loading"), "正在加载目录…");
        assert_eq!(t!("sftp.status.empty"), "空目录");
        assert_eq!(t!("sftp.tools.upload_file"), "上传文件…");
        assert_eq!(t!("sftp.tools.new_folder"), "新建文件夹");
        assert_eq!(t!("sftp.tools.close"), "关闭 SFTP (Ctrl+Shift+E)");
        assert_eq!(t!("sftp.path.parent"), "上级文件夹");
        assert_eq!(t!("sftp.sort.name"), "名称");
        assert_eq!(t!("sftp.row.download"), "下载…");
        assert_eq!(t!("sftp.row.rename"), "重命名");
        assert_eq!(t!("sftp.row.delete"), "删除");
        assert_eq!(t!("sftp.file_dialog.upload_title"), "通过 SFTP 上传文件");
        assert_eq!(t!("sftp.file_dialog.download_title"), "通过 SFTP 下载文件");
        assert_eq!(t!("sftp.dialogs.mkdir.title"), "新建远程文件夹");
        assert_eq!(t!("sftp.dialogs.rename.title"), "重命名远程条目");
        assert_eq!(t!("sftp.dialogs.delete.title_file"), "删除文件？");
        assert_eq!(t!("sftp.dialogs.delete.title_folder"), "删除文件夹？");
        assert_eq!(t!("sftp.transfers.cancelled"), "已取消");
        assert_eq!(t!("sftp.transfers.cancel"), "取消传输");
        assert_eq!(
            t!("sftp.drop.into", dir = "/srv/app/"),
            "拖放到此处以上传到 /srv/app/"
        );
        assert_eq!(t!("sftp.transfers.header", count = 3), "传输 (3)");
        assert_eq!(t!("sftp.transfers.done", bytes = "1.5 KB"), "完成 · 1.5 KB");
        assert_eq!(
            t!("sftp.transfers.failed", error = "permission denied"),
            "失败：permission denied"
        );
        assert_eq!(
            t!("sftp.dialogs.mkdir.location", dir = "/home/dev"),
            "位于 /home/dev"
        );
        assert_eq!(
            t!("sftp.dialogs.delete.confirm_message", path = "/srv/a.txt"),
            "确定要在远程服务器上永久删除“/srv/a.txt”吗？"
        );

        // Every sftp.* key must resolve (not fall back to the raw "sftp.*" key) in both locales.
        for locale in [LanguagePreference::En, LanguagePreference::ZhCn] {
            apply_locale(locale);
            for key in &en_keys {
                let rendered = t!(key.as_str());
                assert!(
                    !rendered.starts_with("sftp."),
                    "key '{key}' did not resolve in {:?}: {rendered:?}",
                    locale
                );
                assert!(!rendered.trim().is_empty(), "key '{key}' rendered empty");
            }
        }
    }

    #[test]
    fn sftp_drop_and_transfer_helpers_follow_active_locale() {
        use crate::i18n::{LanguagePreference, apply_locale, t};
        use crate::sftp::{TransferDirection, TransferItem, TransferStatus};
        use cpui::{App, Context, Offscreen, Theme};

        let _reset = LocaleGuard;

        // Drag-and-drop banner labels + upload summary notices in English.
        apply_locale(LanguagePreference::En);
        let sub = UploadDropTarget::Subdir {
            dir_name: "deploy".to_string(),
            remote_dir: "/srv/deploy".to_string(),
        };
        assert_eq!(sub.banner_label(), "Drop to upload into deploy/");
        let cur = UploadDropTarget::CurrentDir {
            remote_dir: "/srv".to_string(),
        };
        assert_eq!(cur.banner_label(), "Drop to upload into /srv");
        let summary = drag::QueuedUploadSummary {
            file_count: 2,
            dir_count: 1,
            skipped_count: 0,
            remote_dir: "/home/dev".to_string(),
            refresh_after: true,
        };
        assert_eq!(
            summary.notice_message().as_deref(),
            Some("Uploading 2 files and 1 folder to /home/dev")
        );

        // Same helpers in Simplified Chinese.
        apply_locale(LanguagePreference::ZhCn);
        assert_eq!(sub.banner_label(), "拖放到此处以上传到 deploy/");
        assert_eq!(cur.banner_label(), "拖放到此处以上传到 /srv");
        assert_eq!(
            summary.notice_message().as_deref(),
            Some("正在上传 2 个文件和 1 个文件夹到 /home/dev")
        );
        assert_eq!(
            drag::QueuedUploadSummary {
                skipped_count: 1,
                remote_dir: "/tmp".to_string(),
                ..Default::default()
            }
            .notice_message()
            .as_deref(),
            Some("已跳过 1 个无法读取的项目")
        );

        // The transfer queue panel renders localized header/status labels.
        struct TransferHarness {
            state: PaneSftpState,
        }
        impl App for TransferHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().w(SFTP_SIDEBAR_WIDTH).h_fill().children(|ui| {
                    transfers::render_transfers(ui, &mut self.state);
                });
            }
        }
        let mut harness = TransferHarness {
            state: PaneSftpState {
                transfers: vec![
                    TransferItem {
                        id: 1,
                        direction: TransferDirection::Upload,
                        file_name: "a.bin".to_string(),
                        local_path: PathBuf::from("a.bin"),
                        remote_path: "/tmp/a.bin".to_string(),
                        bytes_done: 10,
                        total_bytes: Some(10),
                        status: TransferStatus::Completed,
                    },
                    TransferItem {
                        id: 2,
                        direction: TransferDirection::Download,
                        file_name: "b.bin".to_string(),
                        local_path: PathBuf::from("b.bin"),
                        remote_path: "/tmp/b.bin".to_string(),
                        bytes_done: 5,
                        total_bytes: Some(10),
                        status: TransferStatus::Cancelled,
                    },
                ],
                ..PaneSftpState::default()
            },
        };
        let mut target = Offscreen::new(SFTP_SIDEBAR_WIDTH, 400.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);
        let tree = ctx.accessibility();
        let text: String = tree
            .nodes
            .iter()
            .flat_map(|(_, node)| [node.label(), node.value()].into_iter().flatten())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains(&t!("sftp.transfers.header", count = 2).to_string()),
            "expected localized transfer header in accessibility tree, got: {text}"
        );
        assert!(
            text.contains(&t!("sftp.transfers.cancelled").to_string()),
            "expected localized Cancelled status, got: {text}"
        );
        assert!(
            text.contains(&t!("sftp.transfers.done", bytes = "10 B").to_string()),
            "expected localized completed status, got: {text}"
        );
    }

    #[test]
    fn sftp_sidebar_and_dialogs_render_localized_text_in_both_locales() {
        use crate::i18n::{LanguagePreference, apply_locale, t};
        use cpui::{App, Context, Offscreen, Theme};

        let _reset = LocaleGuard;

        struct SidebarHarness {
            state: PaneSftpState,
            ssh_connected: bool,
            mode: SidebarMode,
            open_dialog: Option<&'static str>,
        }
        #[derive(Clone, Copy)]
        enum SidebarMode {
            /// Full `render_sftp_sidebar` (used for header and disconnected states).
            Sidebar,
            /// Browser chrome that normally renders only when an SFTP client exists
            /// (path bar, sort bar, banners, transfer panel) plus the dialogs.
            BrowserChrome,
        }
        impl App for SidebarHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                match self.mode {
                    SidebarMode::Sidebar => {
                        let _ = render_sftp_sidebar(ui, &mut self.state, self.ssh_connected, false);
                    }
                    SidebarMode::BrowserChrome => {
                        ui.column().w(SFTP_SIDEBAR_WIDTH).h_fill().children(|ui| {
                            browser::render_path_bar(ui, &mut self.state);
                            browser::render_breadcrumbs(ui, &mut self.state);
                            let mut action = None;
                            browser::render_banners(ui, &mut self.state, &mut action);
                            browser::render_sort_bar(ui, &mut self.state);
                            browser::render_file_list(ui, &mut self.state, None, &mut action);
                            transfers::render_transfers(ui, &mut self.state);
                        });
                        if let Some(key) = self.open_dialog {
                            ui.open_dialog(key);
                        }
                        dialogs::render_dialogs(ui, &mut self.state);
                    }
                }
            }
        }

        let render_text = |mode: SidebarMode,
                           ssh_connected: bool,
                           open_dialog: Option<&'static str>,
                           mutate: &dyn Fn(&mut PaneSftpState)|
         -> String {
            let mut state = PaneSftpState {
                current_dir: "/home/dev".to_string(),
                path_input: "/home/dev".to_string(),
                entries: vec![SftpEntry {
                    name: "src".to_string(),
                    full_path: "/home/dev/src".to_string(),
                    kind: SftpEntryKind::Dir,
                    size: 4096,
                    mtime: Some(1_700_000_000),
                    permissions: Some(0o040755),
                }],
                ..PaneSftpState::default()
            };
            mutate(&mut state);
            let mut harness = SidebarHarness {
                state,
                ssh_connected,
                mode,
                open_dialog,
            };
            let mut target = Offscreen::new(SFTP_SIDEBAR_WIDTH, 640.0, 1.0).expect("offscreen");
            let mut ctx = Context::new(Theme::dark());
            ctx.frame(&mut target, &mut harness);
            ctx.frame(&mut target, &mut harness);
            let tree = ctx.accessibility();
            tree.nodes
                .iter()
                .flat_map(|(_, node)| {
                    [
                        node.label(),
                        node.value(),
                        node.description(),
                        node.placeholder(),
                    ]
                    .into_iter()
                    .flatten()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let no_mutation = |_: &mut PaneSftpState| {};

        for pref in [LanguagePreference::En, LanguagePreference::ZhCn] {
            apply_locale(pref);

            // Header tooltips and title from the full sidebar render (client not connected,
            // but the header is always rendered).
            let header_text = render_text(SidebarMode::Sidebar, true, None, &no_mutation);
            for needle in [
                t!("sftp.title"),
                t!("sftp.tools.cd_terminal"),
                t!("sftp.tools.upload_file"),
                t!("sftp.tools.new_folder"),
                t!("sftp.tools.refresh"),
                t!("sftp.tools.show_hidden"),
                t!("sftp.tools.close"),
                t!("sftp.status.not_connected"),
                t!("sftp.status.connect"),
            ] {
                assert!(
                    header_text.contains(&*needle),
                    "{pref:?}: expected rendered sidebar text {needle:?} in accessibility tree:\n{header_text}"
                );
            }

            // Path bar, sort bar and file list chrome.
            let browser_text = render_text(SidebarMode::BrowserChrome, true, None, &no_mutation);
            for needle in [
                t!("sftp.path.parent"),
                t!("sftp.sort.name"),
                t!("sftp.sort.size"),
                t!("sftp.sort.modified"),
                t!("sftp.row.rename"),
                t!("sftp.row.delete"),
            ] {
                assert!(
                    browser_text.contains(&*needle),
                    "{pref:?}: expected rendered browser text {needle:?} in accessibility tree:\n{browser_text}"
                );
            }

            // Placeholder shows when the path input is empty.
            let empty_input_text = render_text(SidebarMode::BrowserChrome, true, None, &|state| {
                state.path_input.clear();
            });
            let placeholder = t!("sftp.path.placeholder");
            assert!(
                empty_input_text.contains(&*placeholder),
                "{pref:?}: expected localized path placeholder {placeholder:?}, got:\n{empty_input_text}"
            );

            // Waiting-for-SSH notice.
            let waiting = render_text(SidebarMode::Sidebar, false, None, &no_mutation);
            assert!(
                waiting.contains(&*t!("sftp.status.waiting_for_ssh")),
                "{pref:?}: expected waiting-for-SSH notice, got:\n{waiting}"
            );

            // New-folder dialog.
            let mkdir_text = render_text(
                SidebarMode::BrowserChrome,
                true,
                Some("sftp-mkdir"),
                &|state| {
                    state.mkdir_name = Some(String::new());
                },
            );
            for needle in [
                t!("sftp.dialogs.mkdir.title"),
                t!("sftp.dialogs.mkdir.placeholder"),
                t!("sftp.dialogs.mkdir.create"),
                t!("sftp.dialogs.mkdir.location", dir = "/home/dev"),
            ] {
                assert!(
                    mkdir_text.contains(&*needle),
                    "{pref:?}: expected localized mkdir dialog text {needle:?}, got:\n{mkdir_text}"
                );
            }

            // Rename dialog (empty new name so the placeholder renders).
            let rename_text = render_text(
                SidebarMode::BrowserChrome,
                true,
                Some("sftp-rename"),
                &|state| {
                    state.rename_target = Some(("/home/dev/src".to_string(), String::new()));
                },
            );
            for needle in [
                t!("sftp.dialogs.rename.title"),
                t!("sftp.dialogs.rename.placeholder"),
                t!("sftp.dialogs.rename.confirm"),
            ] {
                assert!(
                    rename_text.contains(&*needle),
                    "{pref:?}: expected localized rename dialog text {needle:?}, got:\n{rename_text}"
                );
            }

            // Delete dialog (folder variant).
            let delete_text = render_text(
                SidebarMode::BrowserChrome,
                true,
                Some("sftp-delete"),
                &|state| {
                    state.delete_target = Some(SftpEntry {
                        name: "src".to_string(),
                        full_path: "/home/dev/src".to_string(),
                        kind: SftpEntryKind::Dir,
                        size: 4096,
                        mtime: None,
                        permissions: None,
                    });
                },
            );
            for needle in [
                t!("sftp.dialogs.delete.title_folder"),
                t!(
                    "sftp.dialogs.delete.confirm_message",
                    path = "/home/dev/src"
                ),
            ] {
                assert!(
                    delete_text.contains(&*needle),
                    "{pref:?}: expected localized delete dialog text {needle:?}, got:\n{delete_text}"
                );
            }
        }
    }
}
