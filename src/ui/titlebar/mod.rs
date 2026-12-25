//! Tabby-style frameless titlebar with integrated multi-tab bar, shell picker dropdown,
//! and Windows caption buttons.

pub mod drag;
pub mod launcher_menu;
pub mod rename_dialog;
pub mod tab_pill;

pub use drag::{
    CrossWindowDropTarget, TabDragPayload, TabDropOutcome, WindowDropCandidate,
    compute_detached_window_position, compute_moved_window_position, evaluate_tab_drop,
    hit_test_cross_window_target, should_detach_tab,
};
pub use rename_dialog::{
    RENAME_TAB_DIALOG_KEY, RenameTabDecision, RenameTabState, render_rename_tab_dialog,
};

use cpui::{Color, IconName, Rect, Scrollbar, Sizing, Ui, Window};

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

/// Summary of another open Termc window shown in the tab context menu's
/// "Merge into Window" submenu.
#[derive(Debug, Clone)]
pub struct WindowTargetView {
    pub window: Window,
    pub label: String,
}

/// Visual mode of an active tab drag rendered in the floating preview and titlebar badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragFeedbackMode {
    Reorder,
    DetachNewWindow,
    MergeIntoWindow,
    MoveWindow,
}

/// Multi-window and drag context passed into [`render_titlebar`] each frame.
#[derive(Default)]
pub struct TitlebarDragContext<'a> {
    /// Previous frame's laid-out tab pill rectangles for in-window reorder preview.
    pub prev_tab_rects: &'a [(TabId, Rect)],
    /// Other open Termc windows available for cross-window merging.
    pub other_windows: &'a [WindowTargetView],
    /// Initial pointer position captured when the user pressed down on a tab pill.
    pub pending_tab_grab: Option<(TabId, (f32, f32))>,
    /// If another window is currently dragging a tab over *this* window's
    /// titlebar, the insertion slot (`0..=tab_count`) to highlight.
    pub incoming_drop_slot: Option<usize>,
    /// Whether a tab drag originating in *this* window is currently hovering
    /// over another Termc window's titlebar.
    pub outgoing_merge_target: bool,
}

/// User actions emitted by the titlebar in a frame.
#[derive(Debug, Clone)]
pub enum TitlebarAction {
    SelectTab(TabId),
    CloseTab(TabId),
    CloseOtherTabs(TabId),
    CloseAllTabs,
    DetachTab(TabId),
    MergeTabIntoWindow(TabId, Window),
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
    pub pending_tab_grab: Option<(TabId, (f32, f32))>,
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
/// the laid-out tab pill rectangles for drag reordering and cross-window merging.
pub fn render_titlebar(
    ui: &mut Ui<'_>,
    tabs: &[TabItemView],
    drag_ctx: &TitlebarDragContext<'_>,
    available_shells: &[ShellProfile],
    default_shell: &ShellProfile,
    ssh_profiles: &[SshProfile],
) -> TitlebarOutput {
    let mut actions = Vec::new();
    let mut tab_rects = Vec::with_capacity(tabs.len());
    let mut pending_tab_grab = drag_ctx.pending_tab_grab;
    let mut popup_trigger_hovered = false;
    let is_maximized = ui.window_maximized();
    let window_size = ui.window_size();
    let window_w = window_size.0;
    let (tab_w, strip_w) = compute_tab_layout(window_w, tabs.len());
    let can_drag_tabs = tabs.len() > 1 || !drag_ctx.other_windows.is_empty();

    let active_drag = ui.drag_payload::<TabDragPayload>().cloned();
    let drag_mode = active_drag.as_ref().map(|_| {
        if drag_ctx.outgoing_merge_target {
            DragFeedbackMode::MergeIntoWindow
        } else if tabs.len() <= 1 {
            DragFeedbackMode::MoveWindow
        } else if should_detach_tab(
            ui.pointer(),
            window_size,
            ui.drag_outside_window(),
            tabs.len(),
        ) {
            DragFeedbackMode::DetachNewWindow
        } else {
            DragFeedbackMode::Reorder
        }
    });
    let reorder_preview = if drag_mode == Some(DragFeedbackMode::Reorder)
        && let Some(ref payload) = active_drag
        && let Some((px, _)) = ui.pointer()
        && let Some(from) = tabs.iter().position(|t| t.id == payload.tab_id)
    {
        let slot = drag::compute_insert_slot(px, drag_ctx.prev_tab_rects);
        Some((from, slot))
    } else {
        None
    };

    let receiving_drop = drag_ctx.incoming_drop_slot.is_some();
    let titlebar_bg = if receiving_drop {
        ChromeColors::TITLEBAR_BG.mix(ChromeColors::TAB_ACCENT, 0.14)
    } else {
        ChromeColors::TITLEBAR_BG
    };

    ui.row()
        .w_fill()
        .h(TITLEBAR_HEIGHT)
        .bg(titlebar_bg)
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
                            let insert_edge = drag_ctx
                                .incoming_drop_slot
                                .and_then(|slot| {
                                    drag::incoming_pill_insert_edge(idx, slot, tab_count)
                                })
                                .or_else(|| {
                                    reorder_preview.and_then(|(from, slot)| {
                                        drag::pill_insert_edge(idx, from, slot, tab_count)
                                    })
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
                                    can_drag_tabs,
                                    drag_ctx.other_windows,
                                    &mut pending_tab_grab,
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
            // also showing a live drop/detach/merge badge during tab drags.
            let center_badge = if receiving_drop {
                Some((IconName::Plus, "Drop tab here"))
            } else {
                match drag_mode {
                    Some(DragFeedbackMode::MergeIntoWindow) => {
                        Some((IconName::WindowRestore, "Drop to merge into window"))
                    }
                    Some(DragFeedbackMode::DetachNewWindow) => {
                        Some((IconName::ExternalLink, "Release to open in new window"))
                    }
                    Some(DragFeedbackMode::MoveWindow) => {
                        Some((IconName::WindowRestore, "Release to move window"))
                    }
                    Some(DragFeedbackMode::Reorder) | None => None,
                }
            };
            ui.row()
                .w_fill()
                .h_fill()
                .items_center()
                .justify_center()
                .children(|ui| {
                    if let Some((icon, text)) = center_badge {
                        ui.row()
                            .px(8)
                            .py(3)
                            .gap(5)
                            .items_center()
                            .rounded(5)
                            .bg(ChromeColors::TAB_ACCENT.alpha(0.18))
                            .border(1, ChromeColors::TAB_ACCENT.alpha(0.55))
                            .children(|ui| {
                                ui.icon(icon).size(12).text_color(ChromeColors::TAB_ACCENT);
                                ui.text(text)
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

    // Bottom border separating the titlebar from the terminal area (accented when receiving drop).
    let border_color = if receiving_drop {
        ChromeColors::TAB_ACCENT
    } else {
        ChromeColors::BORDER
    };
    ui.row()
        .w_fill()
        .h(if receiving_drop { 2 } else { 1 })
        .bg(border_color)
        .children(|_| {});

    if ui.input().pressed
        && !popup_trigger_hovered
        && let Some((_, py)) = ui.pointer()
        && py < TITLEBAR_HEIGHT
    {
        actions.push(TitlebarAction::KeepTerminalFocus);
    }

    TitlebarOutput {
        actions,
        tab_rects,
        pending_tab_grab,
    }
}

/// Render the floating drag preview beside the pointer while a tab is being
/// dragged inside the window, clearly differentiating reorder, detach, merge,
/// and single-tab window move modes.
pub fn render_tab_drag_preview(ui: &mut Ui<'_>, payload: &TabDragPayload, mode: DragFeedbackMode) {
    let title = payload.title.clone();
    let tag_color = payload.color.map(|c| Color::hex(c.hex()));
    let subtitle = match mode {
        DragFeedbackMode::Reorder => None,
        DragFeedbackMode::DetachNewWindow => Some("Drop to open in new window"),
        DragFeedbackMode::MergeIntoWindow => Some("Drop to merge into window"),
        DragFeedbackMode::MoveWindow => Some("Drop to move window or merge on a tab bar"),
    };
    ui.drag_preview(move |ui| {
        ui.row().px(8).py(4).gap(6).items_center().children(|ui| {
            match mode {
                DragFeedbackMode::DetachNewWindow => {
                    ui.icon(IconName::ExternalLink)
                        .size(13)
                        .text_color(ChromeColors::TAB_ACCENT);
                }
                DragFeedbackMode::MergeIntoWindow | DragFeedbackMode::MoveWindow => {
                    ui.icon(IconName::WindowRestore)
                        .size(13)
                        .text_color(ChromeColors::TAB_ACCENT);
                }
                DragFeedbackMode::Reorder => {
                    let dot_color = tag_color.unwrap_or(ChromeColors::TAB_ACCENT);
                    ui.canvas(8, 8).paint(move |p| {
                        p.rounded(Rect::new(0.5, 0.5, 7.0, 7.0), 3.5, dot_color);
                    });
                }
            }
            ui.column().gap(1).children(|ui| {
                ui.text(&title)
                    .text_sm()
                    .text_color(ChromeColors::TEXT_PRIMARY);
                if let Some(hint) = subtitle {
                    ui.text(hint).text_sm().text_color(ChromeColors::TAB_ACCENT);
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
                    let drag_ctx = TitlebarDragContext {
                        prev_tab_rects: &self.tab_rects,
                        ..Default::default()
                    };
                    let out = render_titlebar(
                        ui,
                        &self.tabs,
                        &drag_ctx,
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
                    let drag_ctx = TitlebarDragContext {
                        prev_tab_rects: &self.tab_rects,
                        ..Default::default()
                    };
                    let out = render_titlebar(
                        ui,
                        &self.tabs,
                        &drag_ctx,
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

    #[test]
    fn incoming_drop_highlight_and_merge_submenu_render_cleanly() {
        use cpui::{App, Context, Offscreen, Theme};

        let target_win = Window::named(("termc-window", 2u64));
        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        struct MergeHarness {
            tabs: Vec<TabItemView>,
            tab_rects: Vec<(TabId, Rect)>,
            other_windows: Vec<WindowTargetView>,
            incoming_drop_slot: Option<usize>,
            shell: ShellProfile,
            actions: Vec<TitlebarAction>,
        }

        impl App for MergeHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().children(|ui| {
                    let drag_ctx = TitlebarDragContext {
                        prev_tab_rects: &self.tab_rects,
                        other_windows: &self.other_windows,
                        incoming_drop_slot: self.incoming_drop_slot,
                        outgoing_merge_target: false,
                        ..Default::default()
                    };
                    let out = render_titlebar(
                        ui,
                        &self.tabs,
                        &drag_ctx,
                        std::slice::from_ref(&self.shell),
                        &self.shell,
                        &[],
                    );
                    self.tab_rects = out.tab_rects;
                    self.actions.extend(out.actions);
                });
            }
        }

        let mut app = MergeHarness {
            tabs: vec![TabItemView {
                id: TabId(1),
                title: "Solo Tab".to_string(),
                detail: "PowerShell".to_string(),
                color: None,
                active: true,
                alive: true,
                connecting: false,
            }],
            tab_rects: Vec::new(),
            other_windows: vec![WindowTargetView {
                window: target_win,
                label: "Window 2 — Prod (2 tabs)".to_string(),
            }],
            incoming_drop_slot: Some(1),
            shell,
            actions: Vec::new(),
        };

        let mut target = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

        // Frame 1: render with incoming_drop_slot highlight and single tab.
        ctx.frame(&mut target, &mut app);
        let snap = target.snapshot();
        assert_eq!((snap.width, snap.height), (900, 500));

        // Frame 2: open right-click context menu on the solo tab to verify the
        // "Merge into Window" submenu renders and dispatches MergeTabIntoWindow.
        app.incoming_drop_slot = None;
        ctx.input.pointer = Some((100.0, 19.0));
        ctx.input.secondary = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.secondary = false;
        ctx.frame(&mut target, &mut app);

        // Hover over "Merge into Window" submenu item (below "Move to New Window").
        for &y in &[126.0, 134.0, 142.0] {
            ctx.input.pointer = Some((150.0, y));
            ctx.frame(&mut target, &mut app);
            // Click inside the opened submenu panel to the right of the main menu.
            for &sx in &[310.0, 340.0] {
                ctx.input.pointer = Some((sx, y + 6.0));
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
                    .any(|a| matches!(a, TitlebarAction::MergeTabIntoWindow(TabId(1), w) if *w == target_win))
                {
                    return;
                }
            }
        }
        panic!(
            "expected MergeTabIntoWindow(TabId(1), target_win), got {:?}",
            app.actions
        );
    }
}
