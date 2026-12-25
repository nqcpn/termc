//! Tabby-style frameless titlebar with integrated multi-tab bar, shell picker dropdown,
//! and Windows caption buttons.

pub mod drag;
pub mod launcher_menu;
pub mod rename_dialog;
pub mod tab_pill;

pub use drag::{
    TabDragPayload, TabDropOutcome, compute_detached_window_position, evaluate_tab_drop,
    should_detach_tab,
};
pub use rename_dialog::{
    RENAME_TAB_DIALOG_KEY, RenameTabDecision, RenameTabState, render_rename_tab_dialog,
};

use cpui::{Color, IconName, Rect, Scrollbar, Sizing, Ui};

use crate::profile::SshProfile;
use crate::session::ShellProfile;
use crate::tabs::{TabColor, TabId};
use crate::ui::ChromeColors;

pub const TITLEBAR_HEIGHT: f32 = 38.0;

pub(crate) const BRAND_WIDTH: f32 = 36.0;
const LAUNCHER_WIDTH: f32 = 88.0;
const MIN_DRAG_SPACE_WIDTH: f32 = 64.0;
const CAPTION_BUTTON_WIDTH: f32 = 44.0;
const CAPTION_GROUP_WIDTH: f32 = CAPTION_BUTTON_WIDTH * 3.0;
const TAB_GAP: f32 = 4.0;
const MIN_TAB_WIDTH: f32 = 72.0;
const MAX_TAB_WIDTH: f32 = 190.0;

/// View model for a single tab rendered in the titlebar.
pub struct TabItemView {
    pub id: TabId,
    pub title: String,
    pub detail: String,
    pub color: Option<TabColor>,
    pub active: bool,
    pub alive: bool,
    pub connecting: bool,
}

/// User actions emitted by the titlebar in a frame.
#[derive(Debug, Clone)]
pub enum TitlebarAction {
    SelectTab(TabId),
    CloseTab(TabId),
    CloseOtherTabs(TabId),
    CloseAllTabs,
    DetachTab(TabId),
    RequestRenameTab(TabId),
    SetTabColor(TabId, Option<TabColor>),
    NewDefaultTab,
    NewShellTab(ShellProfile),
    ConnectSshProfile(SshProfile),
    OpenProfilesManager,
    Minimize,
    ToggleMaximize,
    RequestClose,
    /// Pointer press landed on a non-popup region of the titlebar; preserve terminal focus.
    KeepTerminalFocus,
}

/// Output produced by [`render_titlebar`] for a single frame.
pub struct TitlebarOutput {
    pub actions: Vec<TitlebarAction>,
    pub tab_rects: Vec<(TabId, Rect)>,
}

/// Compute `(tab_width, tab_strip_width)` so tabs shrink gracefully as more are
/// opened and cap at `max_strip_w`, guaranteeing that the `+ ▾` launcher,
/// draggable grab zone, and window caption buttons can never be pushed off-screen.
fn compute_tab_layout(window_width: f32, tab_count: usize) -> (f32, f32) {
    if tab_count == 0 {
        return (MAX_TAB_WIDTH, 0.0);
    }
    let reserved = BRAND_WIDTH + LAUNCHER_WIDTH + MIN_DRAG_SPACE_WIDTH + CAPTION_GROUP_WIDTH;
    let max_strip_w = (window_width - reserved).max(MIN_TAB_WIDTH);
    let gaps = tab_count.saturating_sub(1) as f32 * TAB_GAP;
    let tab_w = ((max_strip_w - gaps) / tab_count as f32).clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH);
    let content_w = tab_count as f32 * tab_w + gaps;
    let strip_w = content_w.min(max_strip_w);
    (tab_w, strip_w)
}

/// Render the Tabby-style integrated titlebar and return triggered actions plus
/// the laid-out tab pill rectangles for drag reordering and tear-off.
pub fn render_titlebar(
    ui: &mut Ui<'_>,
    tabs: &[TabItemView],
    prev_tab_rects: &[(TabId, Rect)],
    available_shells: &[ShellProfile],
    default_shell: &ShellProfile,
    ssh_profiles: &[SshProfile],
) -> TitlebarOutput {
    let mut actions = Vec::new();
    let mut tab_rects = Vec::with_capacity(tabs.len());
    let mut popup_trigger_hovered = false;
    let is_maximized = ui.window_maximized();
    let window_size = ui.window_size();
    let window_w = window_size.0;
    let (tab_w, strip_w) = compute_tab_layout(window_w, tabs.len());

    let active_drag = ui.drag_payload::<TabDragPayload>().cloned();
    let drag_will_detach = active_drag.is_some()
        && should_detach_tab(
            ui.pointer(),
            window_size,
            ui.drag_outside_window(),
            tabs.len(),
        );
    let reorder_preview = if let Some(ref payload) = active_drag
        && !drag_will_detach
        && let Some((px, _)) = ui.pointer()
        && let Some(from) = tabs.iter().position(|t| t.id == payload.tab_id)
    {
        let slot = drag::compute_insert_slot(px, prev_tab_rects);
        Some((from, slot))
    } else {
        None
    };

    ui.row()
        .w_fill()
        .h(TITLEBAR_HEIGHT)
        .bg(ChromeColors::TITLEBAR_BG)
        .items_center()
        .drag_window()
        .children(|ui| {
            // Left: App brand icon.
            ui.row()
                .w(BRAND_WIDTH)
                .h_fill()
                .justify_center()
                .items_center()
                .children(|ui| {
                    ui.icon(IconName::Terminal)
                        .size(15)
                        .text_color(ChromeColors::TAB_ACCENT);
                });

            // Bounded, horizontally scrollable tab strip (scrolls by wheel when > max_strip_w).
            if strip_w > 0.0 {
                let tab_count = tabs.len();
                ui.scroll()
                    .flex_row()
                    .w(strip_w)
                    .h_fill()
                    .gap(TAB_GAP)
                    .items_center()
                    .scrollbar(Scrollbar::Never)
                    .children(|ui| {
                        for (idx, tab) in tabs.iter().enumerate() {
                            let is_dragged =
                                active_drag.as_ref().is_some_and(|d| d.tab_id == tab.id);
                            let insert_edge = reorder_preview.and_then(|(from, slot)| {
                                drag::pill_insert_edge(idx, from, slot, tab_count)
                            });
                            let visual = tab_pill::TabPillDragVisual {
                                is_dragged,
                                insert_edge,
                            };
                            ui.key(tab.id, |ui| {
                                let rect = tab_pill::render_tab_pill(
                                    ui,
                                    tab,
                                    tab_w,
                                    tab_count,
                                    visual,
                                    &mut actions,
                                );
                                tab_rects.push((tab.id, rect));
                            });
                        }
                    });
            }

            // New default tab (+) and Shell picker dropdown (▾), always kept visible.
            ui.row()
                .w(LAUNCHER_WIDTH)
                .h(30)
                .pl(6)
                .gap(2)
                .items_center()
                .children(|ui| {
                    let plus_resp = titlebar_icon_button(ui, IconName::Plus, 26, 26, "New Tab");
                    ui.tooltip(
                        &plus_resp,
                        format_args!("New {} (Ctrl+Shift+T)", default_shell.name),
                    );
                    if plus_resp.clicked() {
                        actions.push(TitlebarAction::NewDefaultTab);
                    }

                    let picker_resp =
                        titlebar_icon_button(ui, IconName::ChevronDown, 22, 26, "Select Shell");
                    ui.tooltip(&picker_resp, "New Tab with Shell…");
                    ui.dropdown_menu(&picker_resp).children(|ui| {
                        launcher_menu::render_launcher_dropdown(
                            ui,
                            available_shells,
                            default_shell,
                            ssh_profiles,
                            &mut actions,
                        );
                    });

                    let ssh_btn = titlebar_icon_button(ui, IconName::Lock, 26, 26, "SSH Profiles");
                    ui.tooltip(&ssh_btn, "SSH Profiles (Ctrl+Shift+P)");
                    if ssh_btn.clicked() {
                        actions.push(TitlebarAction::OpenProfilesManager);
                    }
                    popup_trigger_hovered = picker_resp.hovered() || ssh_btn.hovered();
                });

            // Center: Flexible draggable empty space (guaranteed >= MIN_DRAG_SPACE_WIDTH),
            // also showing a clear detach badge when a tab is dragged beyond the detach threshold.
            ui.row()
                .w_fill()
                .h_fill()
                .items_center()
                .justify_center()
                .children(|ui| {
                    if drag_will_detach {
                        ui.row()
                            .px(8)
                            .py(3)
                            .gap(5)
                            .items_center()
                            .rounded(5)
                            .bg(ChromeColors::TAB_ACCENT.alpha(0.18))
                            .border(1, ChromeColors::TAB_ACCENT.alpha(0.55))
                            .children(|ui| {
                                ui.icon(IconName::ExternalLink)
                                    .size(12)
                                    .text_color(ChromeColors::TAB_ACCENT);
                                ui.text("Release to open in new window")
                                    .text_sm()
                                    .text_color(ChromeColors::TEXT_PRIMARY);
                            });
                    }
                });

            // Right: Windows-style caption buttons (Minimize / Maximize / Close), never pushed off.
            ui.row()
                .w(CAPTION_GROUP_WIDTH)
                .h_fill()
                .items_center()
                .children(|ui| {
                    if caption_button(ui, IconName::Minus, false, "Minimize") {
                        actions.push(TitlebarAction::Minimize);
                    }
                    let (max_icon, max_label) = if is_maximized {
                        (IconName::WindowRestore, "Restore")
                    } else {
                        (IconName::WindowMaximize, "Maximize")
                    };
                    // Stack an identical flat caption button with a zero-overhead passive overlay
                    // marked `.maximize_button()` so styling matches Minimize/Close while keeping
                    // Windows 11 native Snap Layouts on hover.
                    ui.stack()
                        .w(CAPTION_BUTTON_WIDTH)
                        .h(TITLEBAR_HEIGHT)
                        .children(|ui| {
                            if caption_button(ui, max_icon, false, max_label) {
                                actions.push(TitlebarAction::ToggleMaximize);
                            }
                            ui.custom_area(0, Sizing::FILL, Sizing::FILL)
                                .revision(0)
                                .pointer_events_none()
                                .maximize_button();
                        });
                    if caption_button(ui, IconName::Close, true, "Close") {
                        actions.push(TitlebarAction::RequestClose);
                    }
                });
        });

    // 1px bottom border separating the titlebar from the terminal area.
    ui.row()
        .w_fill()
        .h(1)
        .bg(ChromeColors::BORDER)
        .children(|_| {});

    if ui.input().pressed
        && !popup_trigger_hovered
        && let Some((_, py)) = ui.pointer()
        && py < TITLEBAR_HEIGHT
    {
        actions.push(TitlebarAction::KeepTerminalFocus);
    }

    TitlebarOutput { actions, tab_rects }
}

/// Render the floating drag preview beside the pointer while a tab is being
/// dragged inside the window, clearly differentiating reorder vs detach mode.
pub fn render_tab_drag_preview(ui: &mut Ui<'_>, payload: &TabDragPayload, will_detach: bool) {
    let title = payload.title.clone();
    let tag_color = payload.color.map(|c| Color::hex(c.hex()));
    ui.drag_preview(move |ui| {
        ui.row().px(8).py(4).gap(6).items_center().children(|ui| {
            if will_detach {
                ui.icon(IconName::ExternalLink)
                    .size(13)
                    .text_color(ChromeColors::TAB_ACCENT);
            } else {
                let dot_color = tag_color.unwrap_or(ChromeColors::TAB_ACCENT);
                ui.canvas(8, 8).paint(move |p| {
                    p.rounded(Rect::new(0.5, 0.5, 7.0, 7.0), 3.5, dot_color);
                });
            }
            ui.column().gap(1).children(|ui| {
                ui.text(&title)
                    .text_sm()
                    .text_color(ChromeColors::TEXT_PRIMARY);
                if will_detach {
                    ui.text("Drop to open in new window")
                        .text_sm()
                        .text_color(ChromeColors::TAB_ACCENT);
                }
            });
        });
    });
}

fn titlebar_icon_button(
    ui: &mut Ui<'_>,
    icon: IconName,
    width: u32,
    height: u32,
    label: &str,
) -> cpui::Response {
    ui.canvas(width, height).aria_label(label).paint(|p| {
        let (w, h) = p.size();
        let hovered = p.response().hovered();
        if hovered {
            p.rounded(
                Rect::new(0.0, 0.0, w, h),
                5.0,
                ChromeColors::WINDOW_BTN_HOVER,
            );
        }
        let icon_color = if hovered {
            ChromeColors::TEXT_PRIMARY
        } else {
            ChromeColors::TEXT_MUTED
        };
        let icon_size = 13.0;
        p.icon(
            icon,
            Rect::new(
                (w - icon_size) * 0.5,
                (h - icon_size) * 0.5,
                icon_size,
                icon_size,
            ),
            icon_color,
        );
    })
}

fn caption_button(ui: &mut Ui<'_>, icon: IconName, is_close: bool, label: &str) -> bool {
    let hover_bg = if is_close {
        ChromeColors::CLOSE_BTN_HOVER
    } else {
        ChromeColors::WINDOW_BTN_HOVER
    };
    let resp = ui
        .canvas(44, TITLEBAR_HEIGHT as u32)
        .aria_label(label)
        .paint(|p| {
            let (w, h) = p.size();
            let hovered = p.response().hovered();
            if hovered {
                p.rect(Rect::new(0.0, 0.0, w, h), hover_bg);
            }
            let icon_color = if hovered && is_close {
                Color::hex(0xffffff)
            } else {
                ChromeColors::TEXT_PRIMARY
            };
            let icon_size = 14.0;
            p.icon(
                icon,
                Rect::new(
                    (w - icon_size) * 0.5,
                    (h - icon_size) * 0.5,
                    icon_size,
                    icon_size,
                ),
                icon_color,
            );
        });
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_layout_shrinks_and_caps_so_controls_stay_visible() {
        let reserved = BRAND_WIDTH + LAUNCHER_WIDTH + MIN_DRAG_SPACE_WIDTH + CAPTION_GROUP_WIDTH;

        // With 2 tabs on an 1100px window, each tab gets MAX_TAB_WIDTH.
        let (tab_w, strip_w) = compute_tab_layout(1100.0, 2);
        assert_eq!(tab_w, MAX_TAB_WIDTH);
        assert_eq!(strip_w, MAX_TAB_WIDTH * 2.0 + TAB_GAP);

        // With 20 tabs on an 1100px window, tabs clamp at MIN_TAB_WIDTH and
        // strip_w stays within window_width - reserved so caption buttons never overflow.
        let (tab_w, strip_w) = compute_tab_layout(1100.0, 20);
        assert_eq!(tab_w, MIN_TAB_WIDTH);
        assert!(strip_w + reserved <= 1100.0 + f32::EPSILON);

        // Even at minimum window width (520px) with 12 tabs, controls remain in bounds.
        let (tab_w, strip_w) = compute_tab_layout(520.0, 12);
        assert_eq!(tab_w, MIN_TAB_WIDTH);
        assert!(strip_w + reserved <= 520.0 + f32::EPSILON);
    }

    #[test]
    fn tab_right_click_opens_context_menu_and_triggers_rename() {
        use cpui::{App, Context, Offscreen, Theme};

        struct TitlebarHarness {
            tabs: Vec<TabItemView>,
            tab_rects: Vec<(TabId, Rect)>,
            shell: ShellProfile,
            actions: Vec<TitlebarAction>,
        }

        impl App for TitlebarHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().children(|ui| {
                    let out = render_titlebar(
                        ui,
                        &self.tabs,
                        &self.tab_rects,
                        std::slice::from_ref(&self.shell),
                        &self.shell,
                        &[],
                    );
                    self.tab_rects = out.tab_rects;
                    self.actions.extend(out.actions);
                });
            }
        }

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let mut app = TitlebarHarness {
            tabs: vec![
                TabItemView {
                    id: TabId(1),
                    title: "PowerShell".to_string(),
                    detail: "PowerShell".to_string(),
                    color: None,
                    active: true,
                    alive: true,
                    connecting: false,
                },
                TabItemView {
                    id: TabId(2),
                    title: "Bash".to_string(),
                    detail: "Bash".to_string(),
                    color: Some(TabColor::Green),
                    active: false,
                    alive: true,
                    connecting: false,
                },
            ],
            tab_rects: Vec::new(),
            shell,
            actions: Vec::new(),
        };

        let mut target = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

        // Frame 1: initial layout so hit-testing rects exist.
        ctx.frame(&mut target, &mut app);

        // Frame 2: right-click inside tab 1's body (BRAND_WIDTH = 36, tab 1 spans ~36..226).
        ctx.input.pointer = Some((100.0, 19.0));
        ctx.input.secondary = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.secondary = false;

        // Frame 3: context menu is now open anchored at (100, 19); first item ("Rename…")
        // sits just below (100, 19) around (140, 36).
        ctx.frame(&mut target, &mut app);

        // Click the first menu item ("Rename…").
        ctx.input.pointer = Some((140.0, 36.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;

        assert!(
            app.actions
                .iter()
                .any(|a| matches!(a, TitlebarAction::RequestRenameTab(TabId(1)))),
            "right-clicking tab 1 and clicking Rename… should emit RequestRenameTab(TabId(1)), got {:?}",
            app.actions
        );
    }

    #[test]
    fn tab_context_menu_move_to_new_window_emits_detach_only_when_multiple_tabs() {
        use cpui::{App, Context, Offscreen, Theme};

        struct TitlebarHarness {
            tabs: Vec<TabItemView>,
            tab_rects: Vec<(TabId, Rect)>,
            shell: ShellProfile,
            actions: Vec<TitlebarAction>,
        }

        impl App for TitlebarHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().children(|ui| {
                    let out = render_titlebar(
                        ui,
                        &self.tabs,
                        &self.tab_rects,
                        std::slice::from_ref(&self.shell),
                        &self.shell,
                        &[],
                    );
                    self.tab_rects = out.tab_rects;
                    self.actions.extend(out.actions);
                });
            }
        }

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        let run_move_to_new_window = |tabs: Vec<TabItemView>| -> Vec<TitlebarAction> {
            let mut app = TitlebarHarness {
                tabs,
                tab_rects: Vec::new(),
                shell: shell.clone(),
                actions: Vec::new(),
            };
            let mut target = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
            let mut ctx =
                Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

            // Frame 1: initial layout.
            ctx.frame(&mut target, &mut app);
            // Frame 2: right-click inside tab 1.
            ctx.input.pointer = Some((100.0, 19.0));
            ctx.input.secondary = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.secondary = false;
            ctx.frame(&mut target, &mut app);

            // Click the 3rd menu item ("Move to New Window": Rename, Color, separator, Move to New Window).
            // Scan y offsets inside the menu below the separator to click the Move to New Window item.
            for &y in &[96.0, 104.0, 112.0] {
                ctx.input.pointer = Some((150.0, y));
                ctx.input.pressed = true;
                ctx.input.down = true;
                ctx.frame(&mut target, &mut app);
                ctx.input.pressed = false;
                ctx.input.released = true;
                ctx.input.down = false;
                ctx.frame(&mut target, &mut app);
                ctx.input.released = false;
                if app
                    .actions
                    .iter()
                    .any(|a| matches!(a, TitlebarAction::DetachTab(_)))
                {
                    break;
                }
            }
            app.actions
        };

        // Two tabs: "Move to New Window" is enabled and emits DetachTab(TabId(1)).
        let multi_actions = run_move_to_new_window(vec![
            TabItemView {
                id: TabId(1),
                title: "PowerShell".to_string(),
                detail: "PowerShell".to_string(),
                color: None,
                active: true,
                alive: true,
                connecting: false,
            },
            TabItemView {
                id: TabId(2),
                title: "Bash".to_string(),
                detail: "Bash".to_string(),
                color: None,
                active: false,
                alive: true,
                connecting: false,
            },
        ]);
        assert!(
            multi_actions
                .iter()
                .any(|a| matches!(a, TitlebarAction::DetachTab(TabId(1)))),
            "expected DetachTab(TabId(1)), got {:?}",
            multi_actions
        );

        // Single tab: "Move to New Window" is disabled and emits no DetachTab.
        let single_actions = run_move_to_new_window(vec![TabItemView {
            id: TabId(1),
            title: "PowerShell".to_string(),
            detail: "PowerShell".to_string(),
            color: None,
            active: true,
            alive: true,
            connecting: false,
        }]);
        assert!(
            !single_actions
                .iter()
                .any(|a| matches!(a, TitlebarAction::DetachTab(_))),
            "single tab must not emit DetachTab, got {:?}",
            single_actions
        );
    }
}
