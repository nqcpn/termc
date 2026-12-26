//! Rename Tab modal dialog.

use cpui::Ui;

use crate::i18n::t;
use crate::tabs::TabId;

pub const RENAME_TAB_DIALOG_KEY: &str = "rename-tab";

/// Pending state for the Rename Tab modal dialog.
#[derive(Debug, Clone)]
pub struct RenameTabState {
    pub tab_id: TabId,
    pub title: String,
    pub has_custom_title: bool,
    pub select_all_pending: bool,
}

/// Decision returned by [`render_rename_tab_dialog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameTabDecision {
    Save(Option<String>),
    Cancel,
}

/// Render the Rename Tab modal dialog.
pub fn render_rename_tab_dialog(
    ui: &mut Ui<'_>,
    state: &mut RenameTabState,
) -> Option<RenameTabDecision> {
    let mut decision = None;

    ui.dialog(RENAME_TAB_DIALOG_KEY)
        .title(t!("titlebar.rename_dialog.title"))
        .children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                let input = ui
                    .text_input(&mut state.title)
                    .placeholder(t!("titlebar.rename_dialog.placeholder"))
                    .autofocus()
                    .clearable()
                    .w_fill()
                    .response();
                ui.focus_on_open(&input);

                if state.select_all_pending && input.focused() {
                    if !state.title.is_empty() {
                        ui.select_text(&input, 0..state.title.len());
                    }
                    state.select_all_pending = false;
                }

                ui.text(t!("titlebar.rename_dialog.hint"))
                    .text_size(12)
                    .muted();

                ui.row()
                    .w_fill()
                    .gap(8)
                    .items_center()
                    .pt(4)
                    .children(|ui| {
                        if state.has_custom_title && ui.button(t!("common.reset")).ghost().clicked()
                        {
                            decision = Some(RenameTabDecision::Save(None));
                            ui.close_dialog(RENAME_TAB_DIALOG_KEY);
                        }
                        ui.spacer();
                        if ui.button(t!("common.cancel")).outline().clicked() {
                            decision = Some(RenameTabDecision::Cancel);
                            ui.close_dialog(RENAME_TAB_DIALOG_KEY);
                        }
                        if ui.button(t!("common.save")).primary().clicked() || input.submitted() {
                            decision = Some(RenameTabDecision::Save(Some(state.title.clone())));
                            ui.close_dialog(RENAME_TAB_DIALOG_KEY);
                        }
                    });
            });
        });

    if ui.dialog_dismissed(RENAME_TAB_DIALOG_KEY) && decision.is_none() {
        decision = Some(RenameTabDecision::Cancel);
    }

    decision
}
