//! Pure-Rust SFTP drag-and-drop interaction logic:
//! - Inbound OS file drop hit-testing (sidebar vs terminal, folder row vs `current_dir`)
//! - Multi-file & recursive directory upload queueing helper
//! - Outbound drag-out threshold & click-suppression state machine

use std::path::PathBuf;

use cpui::Rect;

use crate::i18n::t;
use crate::sftp::{SftpEntry, SftpEntryKind, UploadBatchPlan, plan_local_upload_batch};

/// Pointer travel in logical pixels before a press on an SFTP row transitions
/// into an outbound OS drag-and-drop operation.
pub const DRAG_OUT_THRESHOLD_PX: f32 = 5.0;

/// Resolved remote target for an OS file drop over the open SFTP sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadDropTarget {
    /// Dropped onto a specific visible remote directory row.
    Subdir {
        dir_name: String,
        remote_dir: String,
    },
    /// Dropped anywhere else inside the open SFTP sidebar.
    CurrentDir { remote_dir: String },
}

impl UploadDropTarget {
    pub fn remote_dir(&self) -> &str {
        match self {
            UploadDropTarget::Subdir { remote_dir, .. }
            | UploadDropTarget::CurrentDir { remote_dir } => remote_dir,
        }
    }

    pub fn is_subdir(&self) -> bool {
        matches!(self, UploadDropTarget::Subdir { .. })
    }

    pub fn subdir_path(&self) -> Option<&str> {
        match self {
            UploadDropTarget::Subdir { remote_dir, .. } => Some(remote_dir),
            UploadDropTarget::CurrentDir { .. } => None,
        }
    }

    pub fn banner_label(&self) -> String {
        match self {
            UploadDropTarget::Subdir { dir_name, .. } => {
                t!("sftp.drop.into", dir = format!("{dir_name}/")).into_owned()
            }
            UploadDropTarget::CurrentDir { remote_dir } => {
                t!("sftp.drop.into", dir = remote_dir.as_str()).into_owned()
            }
        }
    }
}

/// Recorded geometry of one visible directory row inside the SFTP file list.
#[derive(Debug, Clone, PartialEq)]
pub struct DirRowHitRect {
    pub name: String,
    pub full_path: String,
    pub rect: Rect,
}

/// Half-open rectangle containment `[x, x + w) x [y, y + h)`.
pub fn rect_contains(rect: Rect, x: f32, y: f32) -> bool {
    rect.w > 0.0
        && rect.h > 0.0
        && x >= rect.x
        && x < rect.x + rect.w
        && y >= rect.y
        && y < rect.y + rect.h
}

/// Resolve where an OS file drop (or live file hover) at `pointer` should land.
///
/// * Returns `None` when `pointer` is absent or outside `sidebar_rect` (for
///   example, over the terminal viewport, titlebar, or statusbar) so the SFTP
///   sidebar NEVER hijacks terminal drops.
/// * Returns [`UploadDropTarget::Subdir`] when `pointer` lies inside both
///   `file_list_clip_rect` (if non-empty) and a visible directory row's rect.
/// * Otherwise returns [`UploadDropTarget::CurrentDir`].
pub fn resolve_upload_drop_target(
    pointer: Option<(f32, f32)>,
    sidebar_rect: Option<Rect>,
    file_list_clip_rect: Option<Rect>,
    dir_rows: &[DirRowHitRect],
    current_dir: &str,
) -> Option<UploadDropTarget> {
    let (px, py) = pointer?;
    let sidebar = sidebar_rect?;
    if !rect_contains(sidebar, px, py) {
        return None;
    }

    let in_list = file_list_clip_rect.is_none_or(|clip| rect_contains(clip, px, py));
    if in_list {
        for row in dir_rows {
            if rect_contains(row.rect, px, py) {
                return Some(UploadDropTarget::Subdir {
                    dir_name: row.name.clone(),
                    remote_dir: row.full_path.clone(),
                });
            }
        }
    }

    Some(UploadDropTarget::CurrentDir {
        remote_dir: current_dir.to_string(),
    })
}

/// Summary of a queued multi-file / directory upload drop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueuedUploadSummary {
    pub file_count: usize,
    pub dir_count: usize,
    pub skipped_count: usize,
    pub remote_dir: String,
    pub refresh_after: bool,
}

impl QueuedUploadSummary {
    pub fn total_queued(&self) -> usize {
        self.file_count + self.dir_count
    }

    pub fn notice_message(&self) -> Option<String> {
        let dest = if self.remote_dir.is_empty() {
            "/"
        } else {
            self.remote_dir.as_str()
        };
        let msg = match (self.file_count, self.dir_count, self.skipped_count) {
            (0, 0, 0) => return None,
            (0, 0, 1) => t!("sftp.drop.skipped_unreadable_one").into_owned(),
            (0, 0, s) => t!("sftp.drop.skipped_unreadable_other", count = s).into_owned(),
            (1, 0, _) => t!("sftp.drop.uploading_file_one", dir = dest).into_owned(),
            (f, 0, _) => t!("sftp.drop.uploading_file_other", count = f, dir = dest).into_owned(),
            (0, 1, _) => t!("sftp.drop.uploading_dir_one", dir = dest).into_owned(),
            (0, d, _) => t!("sftp.drop.uploading_dir_other", count = d, dir = dest).into_owned(),
            (1, 1, _) => t!("sftp.drop.uploading_mixed_one_one", dir = dest).into_owned(),
            (1, d, _) => {
                t!("sftp.drop.uploading_mixed_one_other", dirs = d, dir = dest).into_owned()
            }
            (f, 1, _) => {
                t!("sftp.drop.uploading_mixed_other_one", files = f, dir = dest).into_owned()
            }
            (f, d, _) => t!(
                "sftp.drop.uploading_mixed_other_other",
                files = f,
                dirs = d,
                dir = dest
            )
            .into_owned(),
        };
        Some(msg)
    }
}

/// Abstract sink for queueing uploads so multi-file / directory drop dispatch
/// can be thoroughly unit-tested without an SSH server.
pub trait UploadQueueSink {
    fn queue_file(&mut self, local_path: PathBuf, remote_dir: String, refresh_after: bool);
    fn queue_dir(&mut self, local_root: PathBuf, remote_dir: String, refresh_after: bool);
}

/// Dispatch a classified [`UploadBatchPlan`] into `sink` for `target`.
pub fn enqueue_upload_batch(
    batch: &UploadBatchPlan,
    target: &UploadDropTarget,
    sink: &mut impl UploadQueueSink,
) -> QueuedUploadSummary {
    let remote_dir = target.remote_dir().to_string();
    // Only auto-reload the remote listing when dropping into `current_dir`
    // (dropping onto a subfolder row should NOT navigate the sidebar away from
    // `current_dir`).
    let refresh_after = !target.is_subdir();

    for file in &batch.files {
        sink.queue_file(file.clone(), remote_dir.clone(), refresh_after);
    }
    for dir in &batch.dirs {
        sink.queue_dir(dir.clone(), remote_dir.clone(), refresh_after);
    }

    QueuedUploadSummary {
        file_count: batch.files.len(),
        dir_count: batch.dirs.len(),
        skipped_count: batch.skipped.len(),
        remote_dir,
        refresh_after,
    }
}

/// Convenience helper that classifies OS-dropped paths on disk and dispatches
/// them into `sink`.
pub fn enqueue_dropped_paths(
    paths: &[PathBuf],
    target: &UploadDropTarget,
    sink: &mut impl UploadQueueSink,
) -> QueuedUploadSummary {
    let batch = plan_local_upload_batch(paths);
    enqueue_upload_batch(&batch, target, sink)
}

/// Whether an [`SftpEntry`] can be dragged out of the SFTP sidebar into
/// Windows Explorer.
pub fn is_entry_draggable(entry: &SftpEntry) -> bool {
    matches!(
        entry.kind,
        SftpEntryKind::File | SftpEntryKind::Dir | SftpEntryKind::Symlink
    )
}

/// Pure-Rust drag-out threshold and click-suppression state machine for SFTP
/// file/folder rows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SftpDragOutState {
    phase: DragOutPhase,
    /// Suppresses the next row click after an outbound drag started so releasing
    /// or cancelling over a directory row never accidentally navigates into it.
    suppress_next_click: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
enum DragOutPhase {
    #[default]
    Idle,
    Armed {
        entry: SftpEntry,
        origin: (f32, f32),
    },
    Started,
}

/// Result of advancing [`SftpDragOutState`] on one UI frame.
#[derive(Debug, Clone, PartialEq)]
pub enum DragOutStep {
    None,
    StartDrag(SftpEntry),
}

impl SftpDragOutState {
    #[cfg(test)]
    pub fn is_armed(&self) -> bool {
        matches!(self.phase, DragOutPhase::Armed { .. })
    }

    pub fn is_started(&self) -> bool {
        matches!(self.phase, DragOutPhase::Started)
    }

    /// Arm a potential drag-out when the primary button is pressed on a
    /// draggable SFTP row at `origin`.
    pub fn on_row_pressed(&mut self, entry: SftpEntry, origin: (f32, f32)) {
        if !is_entry_draggable(&entry) {
            self.phase = DragOutPhase::Idle;
            return;
        }
        self.suppress_next_click = false;
        self.phase = DragOutPhase::Armed { entry, origin };
    }

    /// Advance the drag-out state machine for the current frame's pointer state.
    pub fn update(
        &mut self,
        pointer: Option<(f32, f32)>,
        down: bool,
        released: bool,
        cancelled: bool,
    ) -> DragOutStep {
        if cancelled {
            if matches!(self.phase, DragOutPhase::Started) {
                self.suppress_next_click = true;
            }
            self.phase = DragOutPhase::Idle;
            return DragOutStep::None;
        }

        if released || !down {
            if matches!(self.phase, DragOutPhase::Started) {
                self.suppress_next_click = true;
            }
            self.phase = DragOutPhase::Idle;
            return DragOutStep::None;
        }

        if let DragOutPhase::Armed { entry, origin } = &self.phase
            && let Some((px, py)) = pointer
            && (px - origin.0).hypot(py - origin.1) >= DRAG_OUT_THRESHOLD_PX
        {
            let entry = entry.clone();
            self.phase = DragOutPhase::Started;
            self.suppress_next_click = true;
            return DragOutStep::StartDrag(entry);
        }

        DragOutStep::None
    }

    /// Consume and return whether a row click on this frame should be suppressed
    /// because an outbound drag was initiated from that press.
    pub fn take_suppress_click(&mut self) -> bool {
        std::mem::take(&mut self.suppress_next_click)
    }

    /// Reset transient drag state (e.g., when the SFTP session disconnects or a
    /// modal opens).
    pub fn reset(&mut self) {
        self.phase = DragOutPhase::Idle;
        self.suppress_next_click = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(name: &str, kind: SftpEntryKind) -> SftpEntry {
        SftpEntry {
            name: name.to_string(),
            full_path: format!("/home/dev/{name}"),
            kind,
            size: if kind == SftpEntryKind::Dir { 0 } else { 1024 },
            mtime: Some(1_700_000_000),
            permissions: Some(0o644),
        }
    }

    #[test]
    fn resolve_upload_drop_target_distinguishes_terminal_sidebar_and_folder_rows() {
        let sidebar = Rect::new(740.0, 36.0, 360.0, 640.0);
        let list_clip = Rect::new(741.0, 150.0, 359.0, 480.0);
        let dir_rows = vec![
            DirRowHitRect {
                name: "src".to_string(),
                full_path: "/home/dev/src".to_string(),
                rect: Rect::new(748.0, 154.0, 344.0, 34.0),
            },
            DirRowHitRect {
                name: "assets".to_string(),
                full_path: "/home/dev/assets".to_string(),
                rect: Rect::new(748.0, 190.0, 344.0, 34.0),
            },
            // Simulated offscreen/scrolled-above-clip directory row that must NOT match.
            DirRowHitRect {
                name: "scrolled_out".to_string(),
                full_path: "/home/dev/scrolled_out".to_string(),
                rect: Rect::new(748.0, 110.0, 344.0, 34.0),
            },
        ];

        // 1. Terminal viewport (left of sidebar) -> None (never hijack terminal drops).
        assert_eq!(
            resolve_upload_drop_target(
                Some((400.0, 300.0)),
                Some(sidebar),
                Some(list_clip),
                &dir_rows,
                "/home/dev"
            ),
            None
        );

        // 2. Titlebar above sidebar -> None.
        assert_eq!(
            resolve_upload_drop_target(
                Some((900.0, 18.0)),
                Some(sidebar),
                Some(list_clip),
                &dir_rows,
                "/home/dev"
            ),
            None
        );

        // 3. Missing pointer or missing sidebar rect -> None.
        assert_eq!(
            resolve_upload_drop_target(None, Some(sidebar), Some(list_clip), &dir_rows, "/"),
            None
        );
        assert_eq!(
            resolve_upload_drop_target(Some((900.0, 200.0)), None, Some(list_clip), &dir_rows, "/"),
            None
        );

        // 4. Directly on visible folder row "src" -> Subdir "/home/dev/src".
        assert_eq!(
            resolve_upload_drop_target(
                Some((850.0, 170.0)),
                Some(sidebar),
                Some(list_clip),
                &dir_rows,
                "/home/dev"
            ),
            Some(UploadDropTarget::Subdir {
                dir_name: "src".to_string(),
                remote_dir: "/home/dev/src".to_string(),
            })
        );

        // 5. Directly on visible folder row "assets" -> Subdir "/home/dev/assets".
        assert_eq!(
            resolve_upload_drop_target(
                Some((850.0, 205.0)),
                Some(sidebar),
                Some(list_clip),
                &dir_rows,
                "/home/dev"
            ),
            Some(UploadDropTarget::Subdir {
                dir_name: "assets".to_string(),
                remote_dir: "/home/dev/assets".to_string(),
            })
        );

        // 6. Pointer over scrolled-out dir row above list_clip -> falls back to CurrentDir!
        assert_eq!(
            resolve_upload_drop_target(
                Some((850.0, 125.0)),
                Some(sidebar),
                Some(list_clip),
                &dir_rows,
                "/home/dev"
            ),
            Some(UploadDropTarget::CurrentDir {
                remote_dir: "/home/dev".to_string(),
            })
        );

        // 7. Pointer on empty file list space / file row inside sidebar -> CurrentDir.
        assert_eq!(
            resolve_upload_drop_target(
                Some((850.0, 350.0)),
                Some(sidebar),
                Some(list_clip),
                &dir_rows,
                "/home/dev"
            ),
            Some(UploadDropTarget::CurrentDir {
                remote_dir: "/home/dev".to_string(),
            })
        );
    }

    #[test]
    fn enqueue_upload_batch_queues_multiple_files_and_dirs_with_correct_refresh_flag() {
        #[derive(Default)]
        struct RecordingSink {
            files: Vec<(PathBuf, String, bool)>,
            dirs: Vec<(PathBuf, String, bool)>,
        }
        impl UploadQueueSink for RecordingSink {
            fn queue_file(&mut self, local_path: PathBuf, remote_dir: String, refresh_after: bool) {
                self.files.push((local_path, remote_dir, refresh_after));
            }
            fn queue_dir(&mut self, local_root: PathBuf, remote_dir: String, refresh_after: bool) {
                self.dirs.push((local_root, remote_dir, refresh_after));
            }
        }

        let batch = UploadBatchPlan {
            files: vec![PathBuf::from("C:\\a.txt"), PathBuf::from("C:\\b.bin")],
            dirs: vec![PathBuf::from("C:\\folder")],
            skipped: vec![PathBuf::from("C:\\missing")],
        };

        // Drop onto current_dir -> refresh_after = true.
        let mut sink_cur = RecordingSink::default();
        let target_cur = UploadDropTarget::CurrentDir {
            remote_dir: "/home/dev".to_string(),
        };
        let summary_cur = enqueue_upload_batch(&batch, &target_cur, &mut sink_cur);
        assert_eq!(summary_cur.file_count, 2);
        assert_eq!(summary_cur.dir_count, 1);
        assert_eq!(summary_cur.skipped_count, 1);
        assert_eq!(summary_cur.total_queued(), 3);
        assert!(summary_cur.refresh_after);
        assert_eq!(
            summary_cur.notice_message().as_deref(),
            Some("Uploading 2 files and 1 folder to /home/dev")
        );
        assert_eq!(sink_cur.files.len(), 2);
        assert!(
            sink_cur
                .files
                .iter()
                .all(|(_, d, r)| d == "/home/dev" && *r)
        );
        assert_eq!(sink_cur.dirs.len(), 1);
        assert_eq!(sink_cur.dirs[0].1, "/home/dev");
        assert!(sink_cur.dirs[0].2);

        // Drop onto subfolder row -> refresh_after = false (do not navigate away from current_dir).
        let mut sink_sub = RecordingSink::default();
        let target_sub = UploadDropTarget::Subdir {
            dir_name: "sub".to_string(),
            remote_dir: "/home/dev/sub".to_string(),
        };
        let summary_sub = enqueue_upload_batch(&batch, &target_sub, &mut sink_sub);
        assert!(!summary_sub.refresh_after);
        assert!(
            sink_sub
                .files
                .iter()
                .all(|(_, d, r)| d == "/home/dev/sub" && !*r)
        );
        assert!(!sink_sub.dirs[0].2);
    }

    #[test]
    fn drag_out_state_machine_enforces_threshold_and_suppresses_click_after_drag() {
        let mut state = SftpDragOutState::default();
        let file = sample_entry("report.pdf", SftpEntryKind::File);

        // 1. Small jitter (< DRAG_OUT_THRESHOLD_PX) and release -> normal click, no drag.
        state.on_row_pressed(file.clone(), (100.0, 200.0));
        assert!(state.is_armed());
        assert_eq!(
            state.update(Some((102.0, 202.0)), true, false, false),
            DragOutStep::None
        );
        assert!(state.is_armed());
        assert_eq!(
            state.update(Some((102.0, 202.0)), false, true, false),
            DragOutStep::None
        );
        assert!(!state.is_armed());
        assert!(!state.take_suppress_click());

        // 2. Move >= DRAG_OUT_THRESHOLD_PX while held -> starts drag once and suppresses click!
        let dir = sample_entry("src", SftpEntryKind::Dir);
        state.on_row_pressed(dir.clone(), (100.0, 200.0));
        assert_eq!(
            state.update(Some((105.0, 200.0)), true, false, false),
            DragOutStep::StartDrag(dir)
        );
        assert!(state.is_started());
        // Subsequent frames while still down do not re-emit StartDrag.
        assert_eq!(
            state.update(Some((140.0, 200.0)), true, false, false),
            DragOutStep::None
        );
        // Release ends drag and suppresses click.
        assert_eq!(
            state.update(Some((140.0, 200.0)), false, true, false),
            DragOutStep::None
        );
        assert!(state.take_suppress_click());
        // Suppress flag is one-shot.
        assert!(!state.take_suppress_click());

        // 3. Non-draggable `Other` entry is ignored cleanly.
        let other = sample_entry("socket", SftpEntryKind::Other);
        state.on_row_pressed(other, (50.0, 50.0));
        assert!(!state.is_armed());

        // 4. Symlink entry is draggable; cancel while armed clears without suppressing clicks.
        let link = sample_entry("latest", SftpEntryKind::Symlink);
        state.on_row_pressed(link.clone(), (10.0, 10.0));
        assert!(state.is_armed());
        assert_eq!(
            state.update(Some((11.0, 10.0)), true, false, true),
            DragOutStep::None
        );
        assert!(!state.is_armed());
        assert!(!state.is_started());
        assert!(!state.take_suppress_click());

        // 5. Cancel while started suppresses click; `reset()` clears pending state completely.
        state.on_row_pressed(link.clone(), (10.0, 10.0));
        assert_eq!(
            state.update(Some((10.0, 16.0)), true, false, false),
            DragOutStep::StartDrag(link)
        );
        assert!(state.is_started());
        assert_eq!(
            state.update(Some((10.0, 20.0)), true, false, true),
            DragOutStep::None
        );
        assert!(state.take_suppress_click());
        state.reset();
        assert!(!state.is_armed());
        assert!(!state.is_started());
        assert!(!state.take_suppress_click());
    }

    #[test]
    fn rect_contains_uses_half_open_bounds_and_drop_target_labels_are_clear() {
        let r = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert!(rect_contains(r, 10.0, 20.0));
        assert!(rect_contains(r, 109.9, 69.9));
        assert!(!rect_contains(r, 110.0, 20.0));
        assert!(!rect_contains(r, 10.0, 70.0));
        assert!(!rect_contains(Rect::new(0.0, 0.0, 0.0, 10.0), 0.0, 5.0));

        let sub = UploadDropTarget::Subdir {
            dir_name: "deploy".to_string(),
            remote_dir: "/srv/deploy".to_string(),
        };
        assert_eq!(sub.subdir_path(), Some("/srv/deploy"));
        assert_eq!(sub.banner_label(), "Drop to upload into deploy/");

        let cur = UploadDropTarget::CurrentDir {
            remote_dir: "/srv".to_string(),
        };
        assert_eq!(cur.subdir_path(), None);
        assert_eq!(cur.banner_label(), "Drop to upload into /srv");
    }

    #[test]
    fn queued_upload_summary_notice_messages_cover_all_combinations() {
        let empty = QueuedUploadSummary::default();
        assert_eq!(empty.notice_message(), None);

        let skipped_only = QueuedUploadSummary {
            skipped_count: 1,
            remote_dir: "/tmp".into(),
            ..Default::default()
        };
        assert_eq!(
            skipped_only.notice_message().as_deref(),
            Some("Skipped 1 unreadable item")
        );

        let one_file_root = QueuedUploadSummary {
            file_count: 1,
            remote_dir: String::new(),
            ..Default::default()
        };
        assert_eq!(
            one_file_root.notice_message().as_deref(),
            Some("Uploading 1 file to /")
        );

        let two_dirs = QueuedUploadSummary {
            dir_count: 2,
            remote_dir: "/opt".into(),
            ..Default::default()
        };
        assert_eq!(
            two_dirs.notice_message().as_deref(),
            Some("Uploading 2 folders to /opt")
        );
    }

    #[test]
    fn enqueue_dropped_paths_classifies_real_disk_items() {
        #[derive(Default)]
        struct RecordingSink {
            files: Vec<PathBuf>,
            dirs: Vec<PathBuf>,
        }
        impl UploadQueueSink for RecordingSink {
            fn queue_file(&mut self, local_path: PathBuf, _remote_dir: String, _refresh: bool) {
                self.files.push(local_path);
            }
            fn queue_dir(&mut self, local_root: PathBuf, _remote_dir: String, _refresh: bool) {
                self.dirs.push(local_root);
            }
        }

        let base = std::env::temp_dir().join(format!(
            "termc-sftp-ui-drop-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let dir = base.join("folder");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let file = base.join("notes.txt");
        std::fs::write(&file, b"hi").expect("write");
        let missing = base.join("nope");

        let mut sink = RecordingSink::default();
        let target = UploadDropTarget::CurrentDir {
            remote_dir: "/home/dev".into(),
        };
        let summary =
            enqueue_dropped_paths(&[file.clone(), dir.clone(), missing], &target, &mut sink);
        assert_eq!(summary.file_count, 1);
        assert_eq!(summary.dir_count, 1);
        assert_eq!(summary.skipped_count, 1);
        assert_eq!(summary.total_queued(), 2);
        assert_eq!(sink.files, vec![file]);
        assert_eq!(sink.dirs, vec![dir]);

        let _ = std::fs::remove_dir_all(&base);
    }
}
