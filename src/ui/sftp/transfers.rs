//! Transfer queue panel and per-transfer progress bar rows.

use cpui::{IconName, Rect, Sizing, Ui};

use crate::i18n::t;
use crate::sftp::{TransferDirection, TransferItem, TransferStatus, format_bytes};
use crate::ui::ChromeColors;

use super::{PaneSftpState, horizontal_divider, sidebar_icon_button};

pub(super) fn render_transfers(ui: &mut Ui<'_>, state: &mut PaneSftpState) {
    if state.transfers.is_empty() {
        return;
    }

    horizontal_divider(ui);

    let mut cancel_id: Option<u64> = None;
    let mut clear_finished = false;

    // Explicit scroll height so `ui.scroll()` inside this fit-height footer never
    // collapses to 0px (a `Fill`-height scroll inside a `Fit` column gets 0px).
    const ROW_HEIGHT: f32 = 46.0;
    const ROW_GAP: f32 = 6.0;
    const MAX_LIST_HEIGHT: f32 = 156.0;
    let count = state.transfers.len();
    let list_h =
        (count as f32 * ROW_HEIGHT + count.saturating_sub(1) as f32 * ROW_GAP).min(MAX_LIST_HEIGHT);

    ui.column()
        .w_fill()
        .bg(ChromeColors::TITLEBAR_BG)
        .p(8)
        .gap(6)
        .children(|ui| {
            ui.row().w_fill().h(28).items_center().children(|ui| {
                ui.text(t!("sftp.transfers.header", count = count))
                    .text_size(11)
                    .font_semibold()
                    .text_color(ChromeColors::TEXT_MUTED);
                ui.spacer();
                let has_finished = state
                    .transfers
                    .iter()
                    .any(|t| !matches!(t.status, TransferStatus::Running));
                if has_finished
                    && ui
                        .button(t!("sftp.transfers.clear"))
                        .small()
                        .ghost()
                        .clicked()
                {
                    clear_finished = true;
                }
            });

            ui.scroll().w_fill().h(list_h).gap(ROW_GAP).children(|ui| {
                for item in state.transfers.iter().rev() {
                    ui.key(item.id, |ui| {
                        if render_transfer_row(ui, item, ROW_HEIGHT) {
                            cancel_id = Some(item.id);
                        }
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

fn render_transfer_row(ui: &mut Ui<'_>, item: &TransferItem, row_height: f32) -> bool {
    let mut cancelled = false;
    let arrow = match item.direction {
        TransferDirection::Upload => "↑",
        TransferDirection::Download => "↓",
    };
    let fraction = match (&item.status, item.total_bytes) {
        (TransferStatus::Completed, _) => 1.0,
        (_, Some(total)) if total > 0 => (item.bytes_done as f32 / total as f32).clamp(0.0, 1.0),
        _ => 0.0,
    };
    let bar_color = match &item.status {
        TransferStatus::Running => ChromeColors::TAB_ACCENT,
        TransferStatus::Completed => ChromeColors::STATUS_ONLINE,
        TransferStatus::Cancelled => ChromeColors::STATUS_CONNECTING,
        TransferStatus::Failed(_) => ChromeColors::STATUS_EXITED,
    };
    let status_text: String = match &item.status {
        TransferStatus::Running => match item.total_bytes {
            Some(total) if total > 0 => t!(
                "sftp.transfers.running",
                done = format_bytes(item.bytes_done),
                total = format_bytes(total),
                percent = format!("{:.0}", fraction * 100.0)
            )
            .into_owned(),
            _ => t!(
                "sftp.transfers.running_unknown_total",
                done = format_bytes(item.bytes_done)
            )
            .into_owned(),
        },
        TransferStatus::Completed => {
            t!("sftp.transfers.done", bytes = format_bytes(item.bytes_done)).into_owned()
        }
        TransferStatus::Cancelled => t!("sftp.transfers.cancelled").into_owned(),
        TransferStatus::Failed(err) => {
            t!("sftp.transfers.failed", error = err.as_str()).into_owned()
        }
    };

    ui.column()
        .w_fill()
        .h(row_height)
        .px(6)
        .py(4)
        .gap(4)
        .rounded(5)
        .bg(ChromeColors::TAB_ACTIVE_BG)
        .children(|ui| {
            ui.row()
                .w_fill()
                .h(24)
                .gap(6)
                .items_center()
                .children(|ui| {
                    ui.text(format_args!("{arrow} {}", item.file_name))
                        .text_size(11)
                        .text_color(ChromeColors::TEXT_PRIMARY)
                        .truncate()
                        .w_fill();
                    ui.text(&status_text).text_size(10).text_color(bar_color);
                    let cancel_label = t!("sftp.transfers.cancel");
                    if item.status == TransferStatus::Running
                        && sidebar_icon_button(ui, IconName::Close, &cancel_label, false)
                    {
                        cancelled = true;
                    }
                });
            ui.canvas(Sizing::FILL, 6).paint(|p| {
                let (w, h) = p.size();
                p.rounded(Rect::new(0.0, 0.0, w, h), 3.0, ChromeColors::TAB_BORDER);
                if fraction > 0.0 {
                    p.rounded(
                        Rect::new(0.0, 0.0, (w * fraction).max(4.0), h),
                        3.0,
                        bar_color,
                    );
                }
            });
        });

    cancelled
}
