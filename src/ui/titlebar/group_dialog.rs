//! Edge-style Edit / Rename Tab Group modal dialog (name + 8-color swatch picker).

use cpui::{Color, Rect, Ui};

use crate::i18n::t;
use crate::tabs::{TabColor, TabGroupId};
use crate::ui::ChromeColors;
use crate::ui::titlebar::tab_color_label;

pub const EDIT_GROUP_DIALOG_KEY: &str = "edit-tab-group";

/// Pending state for the Edit / Rename Tab Group modal dialog.
#[derive(Debug, Clone)]
pub struct EditGroupState {
    pub group_id: TabGroupId,
    pub name: String,
    pub color: TabColor,
    pub select_all_pending: bool,
}

/// Decision returned by [`render_edit_group_dialog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditGroupDecision {
    Save { name: String, color: TabColor },
    Cancel,
}

/// Render the Edge-style Edit / Rename Tab Group modal dialog.
pub fn render_edit_group_dialog(
    ui: &mut Ui<'_>,
    state: &mut EditGroupState,
) -> Option<EditGroupDecision> {
    let mut decision = None;

    ui.dialog(EDIT_GROUP_DIALOG_KEY)
        .title(t!("titlebar.edit_group_dialog.title"))
        .children(|ui| {
            ui.column().w_fill().gap(12).children(|ui| {
                let input = ui
                    .text_input(&mut state.name)
                    .placeholder(t!("titlebar.edit_group_dialog.placeholder"))
                    .autofocus()
                    .clearable()
                    .w_fill()
                    .response();
                ui.focus_on_open(&input);

                if state.select_all_pending && input.focused() {
                    if !state.name.is_empty() {
                        ui.select_text(&input, 0..state.name.len());
                    }
                    state.select_all_pending = false;
                }

                ui.column().w_fill().gap(6).children(|ui| {
                    ui.text(t!("titlebar.edit_group_dialog.group_color"))
                        .text_size(12)
                        .muted();
                    ui.row().gap(8).items_center().children(|ui| {
                        for &color in TabColor::ALL {
                            let selected = state.color == color;
                            let hex = Color::hex(color.hex());
                            let color_label = tab_color_label(color);
                            let swatch = ui.canvas(26, 26).aria_label(&color_label).paint(|p| {
                                let hovered = p.response().hovered();
                                if selected {
                                    p.rounded(
                                        Rect::new(1.0, 1.0, 24.0, 24.0),
                                        12.0,
                                        ChromeColors::WHITE.alpha(0.9),
                                    );
                                    p.rounded(
                                        Rect::new(3.0, 3.0, 20.0, 20.0),
                                        10.0,
                                        ChromeColors::TITLEBAR_BG,
                                    );
                                    p.rounded(Rect::new(5.0, 5.0, 16.0, 16.0), 8.0, hex);
                                } else {
                                    if hovered {
                                        p.rounded(
                                            Rect::new(1.0, 1.0, 24.0, 24.0),
                                            12.0,
                                            ChromeColors::WHITE.alpha(0.32),
                                        );
                                    }
                                    p.rounded(Rect::new(4.0, 4.0, 18.0, 18.0), 9.0, hex);
                                }
                            });
                            ui.tooltip(&swatch, &color_label);
                            if swatch.clicked() {
                                state.color = color;
                            }
                        }
                    });
                });

                ui.text(t!("titlebar.edit_group_dialog.hint"))
                    .text_size(12)
                    .muted();

                ui.row()
                    .w_fill()
                    .gap(8)
                    .items_center()
                    .pt(4)
                    .children(|ui| {
                        ui.spacer();
                        if ui.button(t!("common.cancel")).outline().clicked() {
                            decision = Some(EditGroupDecision::Cancel);
                            ui.close_dialog(EDIT_GROUP_DIALOG_KEY);
                        }
                        if ui.button(t!("common.save")).primary().clicked() || input.submitted() {
                            decision = Some(EditGroupDecision::Save {
                                name: state.name.trim().to_string(),
                                color: state.color,
                            });
                            ui.close_dialog(EDIT_GROUP_DIALOG_KEY);
                        }
                    });
            });
        });

    if ui.dialog_dismissed(EDIT_GROUP_DIALOG_KEY) && decision.is_none() {
        decision = Some(EditGroupDecision::Cancel);
    }

    decision
}
