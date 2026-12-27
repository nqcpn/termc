//! Edge/Tabby-style frameless titlebar supporting both Horizontal Tabs (with
//! collapsible Tab Groups) and Vertical Tabs (compact titlebar + left vertical rail),
//! shell/SSH launcher dropdown, and Windows caption buttons.

pub mod drag;
pub mod group_dialog;
pub mod group_pill;
pub mod launcher_menu;
pub mod rename_dialog;
pub mod tab_pill;
pub mod vertical_rail;

pub use drag::{
    CrossWindowDropTarget, TabDragPayload, TabDropOutcome, TabStripDropZone, TabStripOrientation,
    WindowDropCandidate, compute_detached_window_position, compute_moved_window_position,
    evaluate_tab_drop_for_mode, hit_test_cross_window_target, should_detach_tab_for_mode,
};
pub use group_dialog::{
    EDIT_GROUP_DIALOG_KEY, EditGroupDecision, EditGroupState, render_edit_group_dialog,
};
pub use rename_dialog::{
    RENAME_TAB_DIALOG_KEY, RenameTabDecision, RenameTabState, render_rename_tab_dialog,
};
pub use vertical_rail::{
    VERTICAL_RAIL_COLLAPSED_WIDTH, VERTICAL_RAIL_EXPANDED_WIDTH, render_vertical_rail,
};

use cpui::{Color, Font, IconName, Rect, Scrollbar, Sizing, Ui, Window};

use crate::i18n::t;
use crate::profile::SshProfile;
use crate::session::ShellProfile;
use crate::tabs::{TabColor, TabGroupId, TabId};
use crate::ui::{ChromeColors, ChromeIconButton, chrome_icon_button};

/// Localized display name for one of the eight tab/group palette colors.
///
/// Falls back to [`TabColor::label`] when a locale is missing a color key.
pub(crate) fn tab_color_label(color: TabColor) -> std::borrow::Cow<'static, str> {
    let key = match color {
        TabColor::Blue => "titlebar.colors.blue",
        TabColor::Cyan => "titlebar.colors.cyan",
        TabColor::Green => "titlebar.colors.green",
        TabColor::Yellow => "titlebar.colors.yellow",
        TabColor::Orange => "titlebar.colors.orange",
        TabColor::Red => "titlebar.colors.red",
        TabColor::Purple => "titlebar.colors.purple",
        TabColor::Pink => "titlebar.colors.pink",
    };
    match t!(key) {
        translated if translated == key => std::borrow::Cow::Borrowed(color.label()),
        translated => translated,
    }
}

pub const TITLEBAR_HEIGHT: f32 = 38.0;

pub(crate) const BRAND_WIDTH: f32 = VERTICAL_RAIL_COLLAPSED_WIDTH;
const LAUNCHER_WIDTH: f32 = 58.0;
const UTILITY_CLUSTER_WIDTH: f32 = SFTP_BUTTON_MIN_WIDTH
    + UTILITY_BUTTON_GAP
    + UTILITY_ICON_BUTTON_WIDTH
    + UTILITY_BUTTON_GAP
    + UTILITY_ICON_BUTTON_WIDTH
    + UTILITY_CLUSTER_PAD_RIGHT;
const SFTP_BUTTON_MIN_WIDTH: f32 = 58.0;
const UTILITY_ICON_BUTTON_WIDTH: f32 = 28.0;
const UTILITY_BUTTON_GAP: f32 = 4.0;
const UTILITY_CLUSTER_PAD_RIGHT: f32 = 6.0;
const MIN_DRAG_SPACE_WIDTH: f32 = 64.0;
const CAPTION_BUTTON_WIDTH: f32 = 44.0;
const CAPTION_GROUP_WIDTH: f32 = CAPTION_BUTTON_WIDTH * 3.0;
const TAB_GAP: f32 = 4.0;
const MIN_TAB_WIDTH: f32 = 72.0;
const MAX_TAB_WIDTH: f32 = 190.0;
const HORIZONTAL_RESERVED_WIDTH: f32 = BRAND_WIDTH
    + TAB_GAP
    + LAUNCHER_WIDTH
    + MIN_DRAG_SPACE_WIDTH
    + UTILITY_CLUSTER_WIDTH
    + CAPTION_GROUP_WIDTH;

/// View model for a single tab rendered in the horizontal titlebar or vertical rail.
pub struct TabItemView {
    pub id: TabId,
    pub title: String,
    pub detail: String,
    pub color: Option<TabColor>,
    pub group_id: Option<TabGroupId>,
    pub is_ssh: bool,
    pub active: bool,
    pub alive: bool,
    pub connecting: bool,
    /// True when hidden because its group is collapsed (Edge behavior hides all members,
    /// including when the active tab belongs to the collapsed group).
    pub hidden: bool,
}

/// View model for an Edge-style tab group rendered in the horizontal bar or vertical rail.
#[derive(Debug, Clone)]
pub struct TabGroupView {
    pub id: TabGroupId,
    pub name: String,
    pub color: TabColor,
    pub collapsed: bool,
    pub tab_count: usize,
    pub contains_active_tab: bool,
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

/// Multi-window and drag context passed into [`render_titlebar`] and [`render_vertical_rail`].
#[derive(Default)]
pub struct TitlebarDragContext<'a> {
    /// Previous frame's laid-out visible tab rectangles for reorder preview.
    pub prev_tab_rects: &'a [(TabId, Rect)],
    /// Previous frame's laid-out group pill/header rectangles for drag-into-group preview.
    pub prev_group_rects: &'a [(TabGroupId, Rect)],
    /// Other open Termc windows available for cross-window merging.
    pub other_windows: &'a [WindowTargetView],
    /// Initial pointer position captured when the user pressed down on a tab.
    pub pending_tab_grab: Option<(TabId, (f32, f32))>,
    /// If another window is currently dragging a tab over *this* window's active
    /// tab strip, the visual insertion slot (`0..=visible_tab_count`) to highlight.
    pub incoming_drop_slot: Option<usize>,
    /// Resolved target group in *this* window for an incoming cross-window drag
    /// (`Some(gid)` when hovering a group pill/header or expanded group span,
    /// `None` when targeting ungrouped space).
    pub incoming_drop_group: Option<TabGroupId>,
    /// Whether a tab drag originating in *this* window is currently hovering
    /// over another Termc window's active tab strip.
    pub outgoing_merge_target: bool,
}

/// User actions emitted by the titlebar or vertical rail in a frame.
#[derive(Debug, Clone)]
pub enum TitlebarAction {
    ToggleVerticalTabs,
    ToggleVerticalRailCollapsed,
    ToggleSftp,
    SelectTab(TabId),
    CloseTab(TabId),
    CloseOtherTabs(TabId),
    CloseAllTabs,
    DetachTab(TabId),
    MergeTabIntoWindow(TabId, Window),
    RequestRenameTab(TabId),
    SetTabColor(TabId, Option<TabColor>),
    ToggleGroupCollapsed(TabGroupId),
    CreateGroupWithTab(TabId),
    AddTabToGroup(TabId, TabGroupId),
    RemoveTabFromGroup(TabId),
    RequestEditGroup(TabGroupId),
    SetGroupColor(TabGroupId, TabColor),
    NewTabInGroup(TabGroupId),
    Ungroup(TabGroupId),
    CloseGroup(TabGroupId),
    NewDefaultTab,
    NewShellTab(ShellProfile),
    ConnectSshProfile(SshProfile),
    OpenProfilesManager,
    ToggleProfiles,
    ToggleSettings,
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
    pub group_rects: Vec<(TabGroupId, Rect)>,
    pub pending_tab_grab: Option<(TabId, (f32, f32))>,
    #[cfg(test)]
    pub sftp_button_rect: Rect,
    #[cfg(test)]
    pub profiles_button_rect: Rect,
    #[cfg(test)]
    pub settings_button_rect: Rect,
    #[cfg(test)]
    pub new_tab_button_rect: Option<Rect>,
    #[cfg(test)]
    pub close_button_rect: Rect,
    /// Screen-space rect of the top-left vertical/horizontal tabs toggle slot.
    #[cfg(test)]
    pub vertical_toggle_slot_rect: Rect,
    /// Screen-space rect of the top-left vertical/horizontal tabs toggle button.
    #[cfg(test)]
    pub vertical_toggle_button_rect: Rect,
}

/// Compute `(tab_width, tab_strip_width)` so tabs shrink gracefully as more are
/// opened and cap at `max_strip_w`, accounting for any horizontal group pills so
/// the `+ ▾` launcher, draggable grab zone, utility cluster, and window caption
/// buttons can never be pushed off-screen.
fn compute_tab_layout_with_reserved(
    window_width: f32,
    visible_tab_count: usize,
    group_pills_extra_w: f32,
    reserved_width: f32,
) -> (f32, f32) {
    if visible_tab_count == 0 && group_pills_extra_w <= 0.0 {
        return (MAX_TAB_WIDTH, 0.0);
    }
    let max_strip_w = (window_width - reserved_width).max(MIN_TAB_WIDTH);
    if visible_tab_count == 0 {
        return (MAX_TAB_WIDTH, group_pills_extra_w.min(max_strip_w));
    }
    let gaps = visible_tab_count.saturating_sub(1) as f32 * TAB_GAP;
    let avail_for_tabs = (max_strip_w - gaps - group_pills_extra_w).max(MIN_TAB_WIDTH);
    let tab_w = (avail_for_tabs / visible_tab_count as f32).clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH);
    let content_w = visible_tab_count as f32 * tab_w + gaps + group_pills_extra_w;
    let strip_w = content_w.min(max_strip_w);
    (tab_w, strip_w)
}

#[cfg(test)]
fn compute_tab_layout(
    window_width: f32,
    visible_tab_count: usize,
    group_pills_extra_w: f32,
) -> (f32, f32) {
    compute_tab_layout_with_reserved(
        window_width,
        visible_tab_count,
        group_pills_extra_w,
        HORIZONTAL_RESERVED_WIDTH,
    )
}

/// Render the top titlebar in either Horizontal Tabs mode (full tab strip with
/// Edge-style group pills + [SFTP] [Profiles] [Settings]) or Vertical Tabs mode
/// (compact titlebar with active tab title + [SFTP] [Profiles] [Settings] + window controls).
#[allow(clippy::too_many_arguments)]
pub fn render_titlebar(
    ui: &mut Ui<'_>,
    tabs: &[TabItemView],
    groups: &[TabGroupView],
    vertical_tabs: bool,
    settings_active: bool,
    profiles_active: bool,
    sftp_open: bool,
    active_is_ssh: bool,
    drag_ctx: &TitlebarDragContext<'_>,
    available_shells: &[ShellProfile],
    default_shell: &ShellProfile,
    ssh_profiles: &[SshProfile],
) -> TitlebarOutput {
    let mut actions = Vec::new();
    let mut tab_rects = Vec::new();
    let mut group_rects = Vec::new();
    let mut pending_tab_grab = drag_ctx.pending_tab_grab;
    let mut sftp_button_rect = Rect::default();
    let mut profiles_button_rect = Rect::default();
    let mut settings_button_rect = Rect::default();
    let mut new_tab_button_rect = None;
    let mut close_button_rect = Rect::default();
    let mut popup_trigger_hovered = false;
    let mut vertical_toggle_slot_rect = Rect::default();
    let mut vertical_toggle_button_rect = Rect::default();
    let is_maximized = ui.window_maximized();
    let window_size = ui.window_size();
    let window_w = window_size.0;

    let visible_tabs: Vec<&TabItemView> = tabs.iter().filter(|t| !t.hidden).collect();
    let visible_count = visible_tabs.len();
    let total_tab_count = tabs.len();
    let can_drag_tabs = total_tab_count > 1 || !drag_ctx.other_windows.is_empty();

    let active_drag = ui.drag_payload::<TabDragPayload>().cloned();
    let drag_mode = active_drag.as_ref().map(|_| {
        if drag_ctx.outgoing_merge_target {
            DragFeedbackMode::MergeIntoWindow
        } else if total_tab_count <= 1 {
            DragFeedbackMode::MoveWindow
        } else if drag::should_detach_tab(
            ui.pointer(),
            window_size,
            ui.drag_outside_window(),
            total_tab_count,
        ) {
            DragFeedbackMode::DetachNewWindow
        } else {
            DragFeedbackMode::Reorder
        }
    });

    let in_strip_target = if !vertical_tabs
        && drag_mode == Some(DragFeedbackMode::Reorder)
        && let Some(ref payload) = active_drag
        && let Some(pt) = ui.pointer()
    {
        drag::resolve_in_strip_drag_target(
            payload.tab_id,
            pt,
            drag_ctx.prev_tab_rects,
            drag_ctx.prev_group_rects,
            |id| {
                visible_tabs
                    .iter()
                    .find(|t| t.id == id)
                    .and_then(|t| t.group_id)
            },
            TabStripOrientation::Horizontal,
        )
    } else {
        None
    };

    let incoming_drop = drag_ctx
        .incoming_drop_slot
        .map(|slot| (slot, drag_ctx.incoming_drop_group));
    let (highlighted_group, insert_anchor, insert_color) = drag::compute_live_drag_feedback(
        &visible_tabs,
        groups,
        incoming_drop,
        in_strip_target,
        TabStripOrientation::Horizontal,
    );

    let receiving_drop = !vertical_tabs && drag_ctx.incoming_drop_slot.is_some();
    let drop_accent = insert_color.unwrap_or(ChromeColors::TAB_ACCENT);
    let titlebar_bg = if receiving_drop {
        ChromeColors::TITLEBAR_BG.mix(drop_accent, 0.14)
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
            // Top-left Edge-style Vertical / Horizontal Tabs toggle button.
            // Unified across BOTH horizontal and vertical modes: 40px slot (39px inner + 1px
            // hairline at x=39..40) with a 32x26 ghost button at x=4..36 centered on x=20.0 so
            // switching modes produces zero pixel jump and zero style jump.
            let (_, slot_resp) = ui
                .row()
                .w(VERTICAL_RAIL_COLLAPSED_WIDTH)
                .h_fill()
                .items_center()
                .children_with_response(|ui| {
                    let (tip, aria) = if vertical_tabs {
                        (
                            t!("titlebar.switch_to_horizontal_tooltip"),
                            t!("titlebar.switch_to_horizontal"),
                        )
                    } else {
                        (
                            t!("titlebar.switch_to_vertical_tooltip"),
                            t!("titlebar.switch_to_vertical"),
                        )
                    };
                    ui.row()
                        .w_fill()
                        .h_fill()
                        .pl(vertical_rail::RAIL_HEADER_PADDING_X)
                        .items_center()
                        .children(|ui| {
                            let resp = ui
                                .canvas(vertical_rail::RAIL_TOGGLE_BTN_W as u32, 26)
                                .aria_label(&aria)
                                .paint(|p| {
                                    let (w, h) = p.size();
                                    let active_surface =
                                        p.response().hovered() || p.response().pressed();
                                    if active_surface {
                                        p.rounded(
                                            Rect::new(0.0, 0.0, w, h),
                                            5.0,
                                            ChromeColors::WINDOW_BTN_HOVER,
                                        );
                                    }
                                    let icon_color = if active_surface {
                                        ChromeColors::TEXT_PRIMARY
                                    } else {
                                        ChromeColors::TEXT_MUTED
                                    };
                                    p.icon(
                                        IconName::Sidebar,
                                        Rect::new(
                                            (w - 15.0) * 0.5,
                                            (h - 15.0) * 0.5,
                                            15.0,
                                            15.0,
                                        ),
                                        icon_color,
                                    );
                                });
                            ui.tooltip(&resp, &tip);
                            if resp.clicked() {
                                actions.push(TitlebarAction::ToggleVerticalTabs);
                            }
                            vertical_toggle_button_rect = resp.rect();
                        });
                    ui.row()
                        .w(1)
                        .h(18)
                        .bg(ChromeColors::BORDER.alpha(0.55))
                        .children(|_| {});
                });
            vertical_toggle_slot_rect = slot_resp.rect();

            if vertical_tabs {
                // Compact vertical-mode titlebar: active tab title (draggable) + [SFTP] [Profiles] [Settings].
                // 10px left padding aligns the active tab title text cleanly with the terminal
                // viewport's left text column (`TERMINAL_PADDING_X = 10.0` at x=40+10=50).
                let active_tab = tabs.iter().find(|t| t.active);
                ui.row()
                    .w_fill()
                    .h_fill()
                    .pl(10)
                    .pr(6)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        if let Some(tab) = active_tab {
                            // Design A1: a normally connected/alive tab is silent (no dot at
                            // all); only connecting (amber) and disconnected (red) states
                            // show a status dot here, matching the tab pill / rail badge.
                            let status = tab_pill::TabStatusBadge::from_tab(tab);
                            if let Some(dot_color) = status.dot_color() {
                                ui.canvas(8, 8).pointer_events_none().paint(|p| {
                                    p.rounded(Rect::new(0.5, 0.5, 7.0, 7.0), 3.5, dot_color);
                                });
                            }
                            ui.text(&tab.title).text_size(12.5).text_color(
                                status.style_icon_color(ChromeColors::TEXT_PRIMARY),
                            );
                            if tab.detail != tab.title {
                                ui.text("·")
                                    .text_size(11.5)
                                    .text_color(ChromeColors::TEXT_MUTED);
                                ui.text(&tab.detail)
                                    .text_size(11.5)
                                    .text_color(ChromeColors::TEXT_MUTED)
                                    .truncate();
                            }
                        } else {
                            ui.text("Termc")
                                .text_size(12.5)
                                .text_color(ChromeColors::TEXT_PRIMARY);
                        }
                        ui.spacer();
                    });

                // Compact utility controls: [SFTP] [Profiles] [Settings].
                ui.row()
                    .h(30)
                    .pr(UTILITY_CLUSTER_PAD_RIGHT)
                    .gap(UTILITY_BUTTON_GAP)
                    .items_center()
                    .children(|ui| {
                        let util = render_utility_cluster(
                            ui,
                            sftp_open,
                            active_is_ssh,
                            profiles_active,
                            settings_active,
                            &mut actions,
                        );
                        sftp_button_rect = util.sftp_rect;
                        profiles_button_rect = util.profiles_rect;
                        settings_button_rect = util.settings_rect;
                        popup_trigger_hovered = util.hovered;
                    });
            } else {
                // Horizontal mode: Edge-style tab groups + tab pills + launcher + drag space.
                ui.row().w(TAB_GAP).h_fill().children(|_| {});
                let group_pills_extra_w: f32 = groups
                    .iter()
                    .map(|g| group_pill::group_pill_width(ui, g) + TAB_GAP)
                    .sum();
                let sftp_label = t!("titlebar.sftp");
                let sftp_w = sftp_compact_button_width(ui, &sftp_label) as f32;
                let utility_w = utility_cluster_width_for_sftp(sftp_w).max(UTILITY_CLUSTER_WIDTH);
                let reserved_w = HORIZONTAL_RESERVED_WIDTH + (utility_w - UTILITY_CLUSTER_WIDTH);
                let (tab_w, strip_w) = compute_tab_layout_with_reserved(
                    window_w,
                    visible_count,
                    group_pills_extra_w,
                    reserved_w,
                );

                if strip_w > 0.0 {
                    ui.scroll()
                        .flex_row()
                        .w(strip_w)
                        .h_fill()
                        .gap(TAB_GAP)
                        .items_center()
                        .scrollbar(Scrollbar::Never)
                        .children(|ui| {
                            let mut idx = 0usize;
                            let mut vis_idx = 0usize;
                            while idx < tabs.len() {
                                if let Some(gid) = tabs[idx].group_id {
                                    let start = idx;
                                    while idx < tabs.len() && tabs[idx].group_id == Some(gid) {
                                        idx += 1;
                                    }
                                    let group_slice = &tabs[start..idx];
                                    if let Some(group) = groups.iter().find(|g| g.id == gid) {
                                        let visible_members: Vec<(usize, &TabItemView)> =
                                            group_slice
                                                .iter()
                                                .filter(|t| !t.hidden)
                                                .map(|t| {
                                                    let vi = vis_idx;
                                                    vis_idx += 1;
                                                    (vi, t)
                                                })
                                                .collect();
                                        let group_color = Color::hex(group.color.hex());
                                        let is_drop_hovered = highlighted_group == Some(gid);
                                        let insert_before_color = matches!(
                                            insert_anchor,
                                            Some(drag::InsertionBarAnchor::BeforeGroupHeader { group_id })
                                                if group_id == gid
                                        )
                                        .then(|| insert_color.unwrap_or(ChromeColors::TAB_ACCENT));

                                        ui.key(("hgroup", gid), |ui| {
                                            ui.column()
                                                .h(32)
                                                .justify_end()
                                                .children(|ui| {
                                                    ui.row()
                                                        .h(28)
                                                        .gap(TAB_GAP)
                                                        .items_center()
                                                        .children(|ui| {
                                                            let grect =
                                                                group_pill::render_horizontal_group_pill(
                                                                    ui,
                                                                    group,
                                                                    is_drop_hovered,
                                                                    insert_before_color,
                                                                    &mut actions,
                                                                );
                                                            group_rects.push((gid, grect));

                                                            for (vi, tab) in &visible_members {
                                                                let is_dragged = active_drag
                                                                    .as_ref()
                                                                    .is_some_and(|d| {
                                                                        d.tab_id == tab.id
                                                                    });
                                                                let insert_edge = match insert_anchor
                                                                {
                                                                    Some(
                                                                        drag::InsertionBarAnchor::Tab {
                                                                            vis_idx,
                                                                            edge,
                                                                        },
                                                                    ) if vis_idx == *vi => {
                                                                        Some(edge)
                                                                    }
                                                                    _ => None,
                                                                };
                                                                let visual =
                                                                    tab_pill::TabPillDragVisual {
                                                                        is_dragged,
                                                                        insert_edge,
                                                                        insert_color,
                                                                    };
                                                                ui.key(tab.id, |ui| {
                                                                    let rect =
                                                                        tab_pill::render_tab_pill(
                                                                            ui,
                                                                            tab,
                                                                            tab_w,
                                                                            total_tab_count,
                                                                            can_drag_tabs,
                                                                            groups,
                                                                            Some(group_color),
                                                                            drag_ctx.other_windows,
                                                                            &mut pending_tab_grab,
                                                                            visual,
                                                                            &mut actions,
                                                                        );
                                                                    tab_rects.push((tab.id, rect));
                                                                });
                                                            }
                                                        });

                                                    // Continuous Edge-style group accent line connecting
                                                    // the group pill and all visible member tabs, or an
                                                    // active-accent cue beneath a collapsed active badge.
                                                    let line_bg = if !visible_members.is_empty() {
                                                        group_color
                                                    } else if group.collapsed
                                                        && group.contains_active_tab
                                                    {
                                                        ChromeColors::TAB_ACCENT
                                                    } else {
                                                        ChromeColors::TRANSPARENT
                                                    };
                                                    ui.row()
                                                        .w_fill()
                                                        .h(2)
                                                        .mt(1)
                                                        .rounded(1)
                                                        .bg(line_bg)
                                                        .children(|_| {});
                                                });
                                        });
                                    }
                                } else {
                                    let tab = &tabs[idx];
                                    idx += 1;
                                    if !tab.hidden {
                                        let vi = vis_idx;
                                        vis_idx += 1;
                                        let is_dragged = active_drag
                                            .as_ref()
                                            .is_some_and(|d| d.tab_id == tab.id);
                                        let insert_edge = match insert_anchor {
                                            Some(drag::InsertionBarAnchor::Tab {
                                                vis_idx,
                                                edge,
                                            }) if vis_idx == vi => Some(edge),
                                            _ => None,
                                        };
                                        let visual = tab_pill::TabPillDragVisual {
                                            is_dragged,
                                            insert_edge,
                                            insert_color,
                                        };
                                        ui.key(tab.id, |ui| {
                                            let rect = tab_pill::render_tab_pill(
                                                ui,
                                                tab,
                                                tab_w,
                                                total_tab_count,
                                                can_drag_tabs,
                                                groups,
                                                None,
                                                drag_ctx.other_windows,
                                                &mut pending_tab_grab,
                                                visual,
                                                &mut actions,
                                            );
                                            tab_rects.push((tab.id, rect));
                                        });
                                    }
                                }
                            }
                        });
                }

                // New default tab (+) and Shell picker dropdown (▾), always kept visible.
                let mut picker_hovered = false;
                ui.row()
                    .w(LAUNCHER_WIDTH)
                    .h(30)
                    .pl(6)
                    .gap(2)
                    .items_center()
                    .children(|ui| {
                        let new_tab_label = t!("titlebar.new_tab");
                        let plus_resp =
                            titlebar_icon_button(ui, IconName::Plus, 26, 26, &new_tab_label);
                        new_tab_button_rect = Some(plus_resp.rect());
                        ui.tooltip(
                            &plus_resp,
                            t!(
                                "titlebar.new_shell_tooltip",
                                shell = default_shell.display_name().as_ref()
                            ),
                        );
                        if plus_resp.clicked() {
                            actions.push(TitlebarAction::NewDefaultTab);
                        }

                        let picker_label = t!("titlebar.select_shell");
                        let picker_resp =
                            titlebar_icon_button(ui, IconName::ChevronDown, 22, 26, &picker_label);
                        ui.tooltip(&picker_resp, t!("titlebar.new_tab_with_shell_tooltip"));
                        ui.dropdown_menu(&picker_resp).children(|ui| {
                            launcher_menu::render_launcher_dropdown(
                                ui,
                                available_shells,
                                default_shell,
                                ssh_profiles,
                                &mut actions,
                            );
                        });
                        picker_hovered = picker_resp.hovered();
                    });

                // Center: Flexible draggable empty space (guaranteed >= MIN_DRAG_SPACE_WIDTH),
                // also showing a live drop/detach/merge badge during tab drags.
                let center_badge = if receiving_drop {
                    Some((IconName::Plus, t!("titlebar.drop_tab_here")))
                } else {
                    match drag_mode {
                        Some(DragFeedbackMode::MergeIntoWindow) => Some((
                            IconName::WindowRestore,
                            t!("titlebar.drop_to_merge_into_window"),
                        )),
                        Some(DragFeedbackMode::DetachNewWindow) => Some((
                            IconName::ExternalLink,
                            t!("titlebar.release_to_open_in_new_window"),
                        )),
                        Some(DragFeedbackMode::MoveWindow) => Some((
                            IconName::WindowRestore,
                            t!("titlebar.release_to_move_window"),
                        )),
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
                                    ui.text(&text)
                                        .text_sm()
                                        .text_color(ChromeColors::TEXT_PRIMARY);
                                });
                        }
                    });

                // Right-side utility cluster beside caption controls: [SFTP] [Profiles] [Settings].
                ui.row()
                    .w(utility_w)
                    .h(30)
                    .pr(UTILITY_CLUSTER_PAD_RIGHT)
                    .gap(UTILITY_BUTTON_GAP)
                    .items_center()
                    .children(|ui| {
                        let util = render_utility_cluster(
                            ui,
                            sftp_open,
                            active_is_ssh,
                            profiles_active,
                            settings_active,
                            &mut actions,
                        );
                        sftp_button_rect = util.sftp_rect;
                        profiles_button_rect = util.profiles_rect;
                        settings_button_rect = util.settings_rect;
                        popup_trigger_hovered = picker_hovered || util.hovered;
                    });
            }

            // Right: Windows-style caption buttons (Minimize / Maximize / Close), never pushed off.
            ui.row()
                .w(CAPTION_GROUP_WIDTH)
                .h_fill()
                .items_center()
                .children(|ui| {
                    let minimize_label = t!("titlebar.window.minimize");
                    if caption_button(ui, IconName::Minus, false, &minimize_label) {
                        actions.push(TitlebarAction::Minimize);
                    }
                    let (max_icon, max_label) = if is_maximized {
                        (
                            IconName::WindowRestore,
                            t!("titlebar.window.restore"),
                        )
                    } else {
                        (
                            IconName::WindowMaximize,
                            t!("titlebar.window.maximize"),
                        )
                    };
                    ui.stack()
                        .w(CAPTION_BUTTON_WIDTH)
                        .h(TITLEBAR_HEIGHT)
                        .children(|ui| {
                            if caption_button(ui, max_icon, false, &max_label) {
                                actions.push(TitlebarAction::ToggleMaximize);
                            }
                            ui.custom_area(0, Sizing::FILL, Sizing::FILL)
                                .revision(0)
                                .pointer_events_none()
                                .maximize_button();
                        });
                    let close_label = t!("titlebar.window.close");
                    let close_resp =
                        caption_button_response(ui, IconName::Close, true, &close_label);
                    close_button_rect = close_resp.rect();
                    if close_resp.clicked() {
                        actions.push(TitlebarAction::RequestClose);
                    }
                });
        });

    // Bottom border separating the titlebar from the main area (accented when receiving drop).
    let border_color = if receiving_drop {
        drop_accent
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

    #[cfg(not(test))]
    let _ = (
        sftp_button_rect,
        profiles_button_rect,
        settings_button_rect,
        new_tab_button_rect,
        close_button_rect,
        vertical_toggle_slot_rect,
        vertical_toggle_button_rect,
    );

    TitlebarOutput {
        actions,
        tab_rects,
        group_rects,
        pending_tab_grab,
        #[cfg(test)]
        sftp_button_rect,
        #[cfg(test)]
        profiles_button_rect,
        #[cfg(test)]
        settings_button_rect,
        #[cfg(test)]
        new_tab_button_rect,
        #[cfg(test)]
        close_button_rect,
        #[cfg(test)]
        vertical_toggle_slot_rect,
        #[cfg(test)]
        vertical_toggle_button_rect,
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
        DragFeedbackMode::DetachNewWindow => Some(t!("titlebar.drop_to_open_in_new_window")),
        DragFeedbackMode::MergeIntoWindow => Some(t!("titlebar.drop_to_merge_into_window")),
        DragFeedbackMode::MoveWindow => Some(t!("titlebar.drop_to_move_window_or_merge")),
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
                    ui.text(&hint)
                        .text_sm()
                        .text_color(ChromeColors::TAB_ACCENT);
                }
            });
        });
    });
}

struct UtilityClusterOutput {
    sftp_rect: Rect,
    profiles_rect: Rect,
    settings_rect: Rect,
    hovered: bool,
}

fn sftp_compact_button_width(ui: &mut Ui<'_>, text: &str) -> u32 {
    let font = Font::ui(11.5);
    let text_w = ui.font_system().measure(font, text);
    (24.0 + text_w + 10.0).ceil().max(SFTP_BUTTON_MIN_WIDTH) as u32
}

fn utility_cluster_width_for_sftp(sftp_w: f32) -> f32 {
    sftp_w
        + UTILITY_BUTTON_GAP
        + UTILITY_ICON_BUTTON_WIDTH
        + UTILITY_BUTTON_GAP
        + UTILITY_ICON_BUTTON_WIDTH
        + UTILITY_CLUSTER_PAD_RIGHT
}

fn render_utility_cluster(
    ui: &mut Ui<'_>,
    sftp_open: bool,
    active_is_ssh: bool,
    profiles_active: bool,
    settings_active: bool,
    actions: &mut Vec<TitlebarAction>,
) -> UtilityClusterOutput {
    let sftp_icon = if sftp_open && active_is_ssh {
        IconName::PanelRight
    } else {
        IconName::PanelRightCollapsed
    };
    let sftp_label = t!("titlebar.sftp");
    let sftp_aria = t!("titlebar.toggle_sftp_sidebar");
    let sftp_btn = titlebar_compact_button(
        ui,
        sftp_icon,
        &sftp_label,
        sftp_open && active_is_ssh,
        active_is_ssh,
        &sftp_aria,
    );
    if active_is_ssh {
        ui.tooltip(&sftp_btn, t!("titlebar.toggle_sftp_sidebar_tooltip"));
        if sftp_btn.clicked() {
            actions.push(TitlebarAction::ToggleSftp);
        }
    } else {
        ui.tooltip(&sftp_btn, t!("titlebar.sftp_browser_ssh_only_tooltip"));
    }

    let profiles_btn = titlebar_toggle_icon_button(
        ui,
        IconName::Server,
        UTILITY_ICON_BUTTON_WIDTH as u32,
        26,
        profiles_active,
        &t!("titlebar.profiles_and_connections"),
    );
    ui.tooltip(
        &profiles_btn,
        t!("titlebar.profiles_and_connections_tooltip"),
    );
    if profiles_btn.clicked() {
        actions.push(TitlebarAction::ToggleProfiles);
    }

    let settings_btn = titlebar_toggle_icon_button(
        ui,
        IconName::Gear,
        UTILITY_ICON_BUTTON_WIDTH as u32,
        26,
        settings_active,
        &t!("titlebar.settings"),
    );
    ui.tooltip(&settings_btn, t!("titlebar.settings_tooltip"));
    if settings_btn.clicked() {
        actions.push(TitlebarAction::ToggleSettings);
    }

    let hovered = sftp_btn.hovered() || profiles_btn.hovered() || settings_btn.hovered();
    UtilityClusterOutput {
        sftp_rect: sftp_btn.rect(),
        profiles_rect: profiles_btn.rect(),
        settings_rect: settings_btn.rect(),
        hovered,
    }
}

fn titlebar_icon_button(
    ui: &mut Ui<'_>,
    icon: IconName,
    width: u32,
    height: u32,
    label: impl std::fmt::Display,
) -> cpui::Response {
    titlebar_toggle_icon_button(ui, icon, width, height, false, label)
}

fn titlebar_toggle_icon_button(
    ui: &mut Ui<'_>,
    icon: IconName,
    width: u32,
    height: u32,
    active: bool,
    label: impl std::fmt::Display,
) -> cpui::Response {
    chrome_icon_button(
        ui,
        icon,
        width,
        height,
        label,
        ChromeIconButton {
            icon_size: 13.0,
            radius: 5.0,
            active,
            disabled: false,
        },
    )
}

fn titlebar_compact_button(
    ui: &mut Ui<'_>,
    icon: IconName,
    text: &str,
    active: bool,
    enabled: bool,
    aria: impl std::fmt::Display,
) -> cpui::Response {
    let font = Font::ui(11.5);
    let width = sftp_compact_button_width(ui, text);
    let label = text.to_string();
    ui.canvas(width, 26).aria_label(aria).paint(|p| {
        let (w, h) = p.size();
        let hovered = enabled && p.response().hovered();
        if active {
            let bg = if hovered {
                ChromeColors::TAB_ACCENT.alpha(0.28)
            } else {
                ChromeColors::TAB_ACCENT.alpha(0.18)
            };
            p.rounded(Rect::new(0.0, 0.0, w, h), 5.0, bg);
        } else if hovered {
            p.rounded(
                Rect::new(0.0, 0.0, w, h),
                5.0,
                ChromeColors::WINDOW_BTN_HOVER,
            );
        }
        let fg = if !enabled {
            ChromeColors::TEXT_MUTED.alpha(0.42)
        } else if active {
            ChromeColors::TAB_ACCENT
        } else if hovered {
            ChromeColors::TEXT_PRIMARY
        } else {
            ChromeColors::TEXT_MUTED
        };
        p.icon(icon, Rect::new(8.0, (h - 12.0) * 0.5, 12.0, 12.0), fg);
        p.text(font, (24.0, (h - 14.0) * 0.5), &label, fg);
    })
}

fn caption_button(
    ui: &mut Ui<'_>,
    icon: IconName,
    is_close: bool,
    label: impl std::fmt::Display,
) -> bool {
    caption_button_response(ui, icon, is_close, label).clicked()
}

fn caption_button_response(
    ui: &mut Ui<'_>,
    icon: IconName,
    is_close: bool,
    label: impl std::fmt::Display,
) -> cpui::Response {
    let hover_bg = if is_close {
        ChromeColors::CLOSE_BTN_HOVER
    } else {
        ChromeColors::WINDOW_BTN_HOVER
    };
    ui.canvas(44, TITLEBAR_HEIGHT as u32)
        .aria_label(label)
        .paint(|p| {
            let (w, h) = p.size();
            let hovered = p.response().hovered();
            if hovered {
                p.rect(Rect::new(0.0, 0.0, w, h), hover_bg);
            }
            let icon_color = if hovered && is_close {
                ChromeColors::WHITE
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
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_tab(id: u64, title: &str, active: bool) -> TabItemView {
        TabItemView {
            id: TabId(id),
            title: title.to_string(),
            detail: title.to_string(),
            color: None,
            group_id: None,
            is_ssh: false,
            active,
            alive: true,
            connecting: false,
            hidden: false,
        }
    }

    #[test]
    fn tab_layout_shrinks_and_caps_so_controls_stay_visible() {
        use cpui::{App, Context, Offscreen, Theme};

        assert_eq!(UTILITY_CLUSTER_WIDTH, 128.0);
        let reserved = HORIZONTAL_RESERVED_WIDTH;

        let (tab_w, strip_w) = compute_tab_layout(1100.0, 2, 0.0);
        assert_eq!(tab_w, MAX_TAB_WIDTH);
        assert_eq!(strip_w, MAX_TAB_WIDTH * 2.0 + TAB_GAP);

        let (tab_w, strip_w) = compute_tab_layout(1100.0, 20, 0.0);
        assert_eq!(tab_w, MIN_TAB_WIDTH);
        assert!(strip_w + reserved <= 1100.0 + f32::EPSILON);

        let (tab_w, strip_w) = compute_tab_layout(520.0, 12, 80.0);
        assert_eq!(tab_w, MIN_TAB_WIDTH);
        assert!(strip_w + reserved <= 520.0 + f32::EPSILON);

        struct CrowdedBarHarness {
            tabs: Vec<TabItemView>,
            shell: ShellProfile,
            sftp_rect: Rect,
            profiles_rect: Rect,
            settings_rect: Rect,
            new_tab_rect: Option<Rect>,
        }
        impl App for CrowdedBarHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().children(|ui| {
                    let drag_ctx = TitlebarDragContext::default();
                    let out = render_titlebar(
                        ui,
                        &self.tabs,
                        &[],
                        false,
                        false,
                        false,
                        false,
                        true,
                        &drag_ctx,
                        std::slice::from_ref(&self.shell),
                        &self.shell,
                        &[],
                    );
                    self.sftp_rect = out.sftp_button_rect;
                    self.profiles_rect = out.profiles_button_rect;
                    self.settings_rect = out.settings_button_rect;
                    self.new_tab_rect = out.new_tab_button_rect;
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
        let tabs = (1..=16)
            .map(|i| make_tab(i, &format!("Tab {i}"), i == 1))
            .collect();
        let mut harness = CrowdedBarHarness {
            tabs,
            shell,
            sftp_rect: Rect::default(),
            profiles_rect: Rect::default(),
            settings_rect: Rect::default(),
            new_tab_rect: None,
        };
        let mut target = Offscreen::new(900.0, 120.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut harness);
        let new_tab = harness.new_tab_rect.expect("new tab rect");
        assert!(
            new_tab.right() + MIN_DRAG_SPACE_WIDTH <= harness.sftp_rect.x + 1.0,
            "crowded horizontal tabs launcher {new_tab:?} must leave drag space before SFTP {:?}",
            harness.sftp_rect
        );
        assert!(
            harness.sftp_rect.right() < harness.profiles_rect.x
                && harness.profiles_rect.right() < harness.settings_rect.x
                && harness.settings_rect.right() <= 900.0 - CAPTION_GROUP_WIDTH + 0.01
        );
    }

    #[test]
    fn top_left_button_toggles_vertical_tabs_layout() {
        use cpui::{App, Context, Offscreen, Theme};

        struct ToggleHarness {
            tabs: Vec<TabItemView>,
            vertical_tabs: bool,
            shell: ShellProfile,
            actions: Vec<TitlebarAction>,
            toggle_slot_rect: Rect,
            toggle_button_rect: Rect,
        }

        impl App for ToggleHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().children(|ui| {
                    let drag_ctx = TitlebarDragContext::default();
                    let out = render_titlebar(
                        ui,
                        &self.tabs,
                        &[],
                        self.vertical_tabs,
                        false,
                        false,
                        false,
                        false,
                        &drag_ctx,
                        std::slice::from_ref(&self.shell),
                        &self.shell,
                        &[],
                    );
                    self.toggle_slot_rect = out.vertical_toggle_slot_rect;
                    self.toggle_button_rect = out.vertical_toggle_button_rect;
                    for a in out.actions {
                        if matches!(a, TitlebarAction::ToggleVerticalTabs) {
                            self.vertical_tabs = !self.vertical_tabs;
                        }
                        self.actions.push(a);
                    }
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
        let mut app = ToggleHarness {
            tabs: vec![make_tab(1, "PowerShell", true)],
            vertical_tabs: false,
            shell,
            actions: Vec::new(),
            toggle_slot_rect: Rect::default(),
            toggle_button_rect: Rect::default(),
        };
        let mut target = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());

        let snapshot_toggle_slot = |snap: &cpui::Snapshot| -> Vec<u32> {
            let w = VERTICAL_RAIL_COLLAPSED_WIDTH as usize;
            let h = TITLEBAR_HEIGHT as usize;
            let mut pixels = Vec::with_capacity(w * h);
            for y in 0..h {
                let row = y * snap.width as usize;
                pixels.extend_from_slice(&snap.pixels[row..row + w]);
            }
            pixels
        };

        let assert_unified_geometry = |slot: Rect, btn: Rect, mode: &str| {
            assert!(
                (slot.x - 0.0).abs() < 0.01
                    && (slot.y - 0.0).abs() < 0.01
                    && (slot.w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 0.01
                    && (slot.h - TITLEBAR_HEIGHT).abs() < 0.01,
                "{mode}: toggle slot {slot:?} must be (0, 0, {VERTICAL_RAIL_COLLAPSED_WIDTH}, {TITLEBAR_HEIGHT})"
            );
            assert!(
                (btn.x - 4.0).abs() < 0.01
                    && (btn.y - 6.0).abs() < 0.01
                    && (btn.w - 32.0).abs() < 0.01
                    && (btn.h - 26.0).abs() < 0.01
                    && (btn.right() - 36.0).abs() < 0.01
                    && (btn.x + btn.w * 0.5 - vertical_rail::RAIL_ICON_SPINE_X).abs() < 0.01,
                "{mode}: toggle button {btn:?} must be (4, 6, 32, 26) centered at x=20"
            );
        };

        // 1. Unhovered baseline in horizontal mode.
        ctx.input.pointer = Some((500.0, 200.0));
        ctx.frame(&mut target, &mut app);
        assert!(!app.vertical_tabs);
        let horiz_slot_rect = app.toggle_slot_rect;
        let horiz_btn_rect = app.toggle_button_rect;
        assert_unified_geometry(horiz_slot_rect, horiz_btn_rect, "horizontal idle");
        let horiz_idle_pixels = snapshot_toggle_slot(target.snapshot());

        // 2. Hovered state in horizontal mode (pointer at x=20, y=19).
        ctx.input.pointer = Some((20.0, 19.0));
        ctx.frame(&mut target, &mut app);
        let horiz_hover_pixels = snapshot_toggle_slot(target.snapshot());
        assert_ne!(
            horiz_idle_pixels, horiz_hover_pixels,
            "hovering top-left toggle must show hover surface"
        );

        // 3. Click top-left toggle button to switch to vertical mode.
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(app.vertical_tabs);
        assert_eq!(app.toggle_slot_rect, horiz_slot_rect);
        assert_eq!(app.toggle_button_rect, horiz_btn_rect);
        assert_unified_geometry(
            app.toggle_slot_rect,
            app.toggle_button_rect,
            "vertical hovered",
        );
        let vert_hover_pixels = snapshot_toggle_slot(target.snapshot());
        assert_eq!(
            horiz_hover_pixels, vert_hover_pixels,
            "hovered top-left toggle slot (40x38) must match pixel-for-pixel between horizontal and vertical modes"
        );

        // 4. Unhovered state in vertical mode must match horizontal idle pixel-for-pixel.
        ctx.input.pointer = Some((500.0, 200.0));
        ctx.frame(&mut target, &mut app);
        let vert_idle_pixels = snapshot_toggle_slot(target.snapshot());
        assert_eq!(
            horiz_idle_pixels, vert_idle_pixels,
            "unhovered top-left toggle slot (40x38, including 1px divider at x=39..40) must match pixel-for-pixel between horizontal and vertical modes"
        );

        // 5. Click again at (20.0, 19.0) to switch back to horizontal mode.
        ctx.input.pointer = Some((20.0, 19.0));
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(!app.vertical_tabs);
        assert_eq!(app.toggle_slot_rect, horiz_slot_rect);
        assert_eq!(app.toggle_button_rect, horiz_btn_rect);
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
                        &[],
                        false,
                        false,
                        false,
                        false,
                        false,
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
        let mut t2 = make_tab(2, "Bash", false);
        t2.color = Some(TabColor::Green);
        let mut app = TitlebarHarness {
            tabs: vec![make_tab(1, "PowerShell", true), t2],
            tab_rects: Vec::new(),
            shell,
            actions: Vec::new(),
        };

        let mut target = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

        ctx.frame(&mut target, &mut app);

        ctx.input.pointer = Some((100.0, 19.0));
        ctx.input.secondary = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.secondary = false;
        ctx.frame(&mut target, &mut app);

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
                        &[],
                        false,
                        false,
                        false,
                        false,
                        false,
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

            ctx.frame(&mut target, &mut app);
            ctx.input.pointer = Some((100.0, 19.0));
            ctx.input.secondary = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.secondary = false;
            ctx.frame(&mut target, &mut app);

            // Menu order: Rename, Color, sep, Add Tab to New Group, sep, Move to New Window.
            for &y in &[130.0, 138.0, 146.0, 154.0] {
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

        let multi_actions = run_move_to_new_window(vec![
            make_tab(1, "PowerShell", true),
            make_tab(2, "Bash", false),
        ]);
        assert!(
            multi_actions
                .iter()
                .any(|a| matches!(a, TitlebarAction::DetachTab(TabId(1)))),
            "expected DetachTab(TabId(1)), got {:?}",
            multi_actions
        );

        let single_actions = run_move_to_new_window(vec![make_tab(1, "PowerShell", true)]);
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
                        &[],
                        false,
                        false,
                        false,
                        false,
                        false,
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
            tabs: vec![make_tab(1, "Solo Tab", true)],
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

        ctx.frame(&mut target, &mut app);
        let snap = target.snapshot();
        assert_eq!((snap.width, snap.height), (900, 500));

        app.incoming_drop_slot = None;
        ctx.input.pointer = Some((100.0, 19.0));
        ctx.input.secondary = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.secondary = false;
        ctx.frame(&mut target, &mut app);

        // Hover over "Merge into Window" submenu item (below "Move to New Window").
        for &y in &[162.0, 170.0, 178.0, 186.0] {
            ctx.input.pointer = Some((150.0, y));
            ctx.frame(&mut target, &mut app);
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

    #[test]
    fn horizontal_group_pill_click_toggles_collapse_and_right_click_triggers_group_actions() {
        use cpui::{App, Context, Offscreen, Theme};

        struct GroupBarHarness {
            tabs: Vec<TabItemView>,
            groups: Vec<TabGroupView>,
            group_rects: Vec<(TabGroupId, Rect)>,
            shell: ShellProfile,
            actions: Vec<TitlebarAction>,
        }

        impl App for GroupBarHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().children(|ui| {
                    let drag_ctx = TitlebarDragContext::default();
                    let out = render_titlebar(
                        ui,
                        &self.tabs,
                        &self.groups,
                        false,
                        false,
                        false,
                        false,
                        false,
                        &drag_ctx,
                        std::slice::from_ref(&self.shell),
                        &self.shell,
                        &[],
                    );
                    self.group_rects = out.group_rects;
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
        let gid = TabGroupId(1);
        let mut t1 = make_tab(1, "API", true);
        t1.group_id = Some(gid);
        let mut t2 = make_tab(2, "DB", false);
        t2.group_id = Some(gid);

        let mut app = GroupBarHarness {
            tabs: vec![t1, t2, make_tab(3, "Logs", false)],
            groups: vec![TabGroupView {
                id: gid,
                name: "Prod".to_string(),
                color: TabColor::Green,
                collapsed: false,
                tab_count: 2,
                contains_active_tab: true,
            }],
            group_rects: Vec::new(),
            shell,
            actions: Vec::new(),
        };

        let mut target = Offscreen::new(960.0, 500.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

        ctx.frame(&mut target, &mut app);
        assert_eq!(app.group_rects.len(), 1);
        let pill_rect = app.group_rects[0].1;
        let cx = pill_rect.x + pill_rect.w * 0.5;
        let cy = pill_rect.y + pill_rect.h * 0.5;

        // Left-click expanded pill -> ToggleGroupCollapsed(gid), collapsing it to 24x24 square.
        ctx.input.pointer = Some((cx, cy));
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
                .any(|a| matches!(a, TitlebarAction::ToggleGroupCollapsed(id) if *id == gid)),
            "clicking group pill should emit ToggleGroupCollapsed, got {:?}",
            app.actions
        );

        app.groups[0].collapsed = true;
        app.actions.clear();
        ctx.frame(&mut target, &mut app);
        let collapsed_rect = app.group_rects[0].1;
        assert_eq!(collapsed_rect.w, 24.0);
        assert_eq!(collapsed_rect.h, 24.0);
        let ccx = collapsed_rect.x + collapsed_rect.w * 0.5;
        let ccy = collapsed_rect.y + collapsed_rect.h * 0.5;

        // Left-click collapsed 24x24 square -> ToggleGroupCollapsed(gid) to expand.
        ctx.input.pointer = Some((ccx, ccy));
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
                .any(|a| matches!(a, TitlebarAction::ToggleGroupCollapsed(id) if *id == gid)),
            "clicking collapsed 24x24 group square should emit ToggleGroupCollapsed, got {:?}",
            app.actions
        );

        // Right-click collapsed square -> click first menu item ("Rename Group…") -> RequestEditGroup(gid).
        app.actions.clear();
        ctx.input.pointer = Some((ccx, ccy));
        ctx.input.secondary = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.secondary = false;
        ctx.frame(&mut target, &mut app);

        ctx.input.pointer = Some((ccx + 30.0, ccy + 16.0));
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
                .any(|a| matches!(a, TitlebarAction::RequestEditGroup(id) if *id == gid)),
            "right-clicking group pill and choosing Rename Group… should emit RequestEditGroup, got {:?}",
            app.actions
        );
    }

    #[test]
    fn settings_and_profiles_titlebar_buttons_emit_toggles_and_highlight_in_both_modes() {
        use cpui::{App, Context, Offscreen, Theme};

        struct UtilityBtnsHarness {
            tabs: Vec<TabItemView>,
            vertical_tabs: bool,
            settings_active: bool,
            profiles_active: bool,
            sftp_open: bool,
            active_is_ssh: bool,
            sftp_rect: Rect,
            profiles_rect: Rect,
            settings_rect: Rect,
            shell: ShellProfile,
            actions: Vec<TitlebarAction>,
        }

        impl App for UtilityBtnsHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().children(|ui| {
                    let drag_ctx = TitlebarDragContext::default();
                    let out = render_titlebar(
                        ui,
                        &self.tabs,
                        &[],
                        self.vertical_tabs,
                        self.settings_active,
                        self.profiles_active,
                        self.sftp_open,
                        self.active_is_ssh,
                        &drag_ctx,
                        std::slice::from_ref(&self.shell),
                        &self.shell,
                        &[],
                    );
                    self.sftp_rect = out.sftp_button_rect;
                    self.profiles_rect = out.profiles_button_rect;
                    self.settings_rect = out.settings_button_rect;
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

        let has_accent = |snap: &cpui::Snapshot, rect: Rect| -> bool {
            let x0 = rect.x.max(0.0) as usize;
            let x1 = rect.right().min(snap.width as f32) as usize;
            let y0 = rect.y.max(0.0) as usize;
            let y1 = rect.bottom().min(snap.height as f32) as usize;
            (y0..y1).any(|y| {
                (x0..x1).any(|x| {
                    let px = snap.pixels[y * snap.width as usize + x];
                    let r = ((px >> 16) & 0xff) as i32;
                    let g = ((px >> 8) & 0xff) as i32;
                    let b = (px & 0xff) as i32;
                    (r - 0x61).abs() <= 20 && (g - 0xaf).abs() <= 20 && (b - 0xef).abs() <= 20
                })
            })
        };

        for vertical in [false, true] {
            let mut app = UtilityBtnsHarness {
                tabs: vec![make_tab(1, "SSH", true)],
                vertical_tabs: vertical,
                settings_active: false,
                profiles_active: false,
                sftp_open: false,
                active_is_ssh: true,
                sftp_rect: Rect::default(),
                profiles_rect: Rect::default(),
                settings_rect: Rect::default(),
                shell: shell.clone(),
                actions: Vec::new(),
            };
            let mut target = Offscreen::new(1100.0, 400.0, 1.0).expect("offscreen");
            let mut ctx = Context::new(Theme::dark());
            ctx.frame(&mut target, &mut app);
            let sftp_rect = app.sftp_rect;
            let p_rect = app.profiles_rect;
            let s_rect = app.settings_rect;
            assert!(sftp_rect.w >= SFTP_BUTTON_MIN_WIDTH && sftp_rect.h == 26.0);
            assert_eq!((p_rect.w, p_rect.h), (28.0, 26.0));
            assert_eq!((s_rect.w, s_rect.h), (28.0, 26.0));
            assert!(
                sftp_rect.right() < p_rect.x
                    && p_rect.right() < s_rect.x
                    && (sftp_rect.y - p_rect.y).abs() < 0.01
                    && (p_rect.y - s_rect.y).abs() < 0.01,
                "vertical={vertical}: expected [SFTP] {sftp_rect:?} < [Profiles] {p_rect:?} < [Settings] {s_rect:?}"
            );
            assert!(
                s_rect.right() <= 1100.0 - CAPTION_GROUP_WIDTH + 0.01,
                "vertical={vertical}: Settings {s_rect:?} must sit left of caption buttons"
            );

            assert!(!has_accent(target.snapshot(), sftp_rect));
            assert!(!has_accent(target.snapshot(), p_rect));
            assert!(!has_accent(target.snapshot(), s_rect));

            // Click SFTP button on SSH tab -> emits ToggleSftp.
            ctx.input.pointer = Some((
                sftp_rect.x + sftp_rect.w * 0.5,
                sftp_rect.y + sftp_rect.h * 0.5,
            ));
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
                    .any(|a| matches!(a, TitlebarAction::ToggleSftp)),
                "vertical={vertical}: clicking SFTP button on SSH tab must emit ToggleSftp, got {:?}",
                app.actions
            );

            // Click Profiles button -> emits ToggleProfiles.
            app.actions.clear();
            ctx.input.pointer = Some((p_rect.x + p_rect.w * 0.5, p_rect.y + p_rect.h * 0.5));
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
                    .any(|a| matches!(a, TitlebarAction::ToggleProfiles)),
                "vertical={vertical}: clicking Profiles button must emit ToggleProfiles, got {:?}",
                app.actions
            );

            // Click Settings gear -> emits ToggleSettings.
            app.actions.clear();
            ctx.input.pointer = Some((s_rect.x + s_rect.w * 0.5, s_rect.y + s_rect.h * 0.5));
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
                    .any(|a| matches!(a, TitlebarAction::ToggleSettings)),
                "vertical={vertical}: clicking Settings gear must emit ToggleSettings, got {:?}",
                app.actions
            );

            // Profiles active highlights ONLY Profiles; Settings active highlights ONLY Settings.
            app.profiles_active = true;
            app.settings_active = false;
            ctx.input.pointer = Some((500.0, 200.0));
            ctx.frame(&mut target, &mut app);
            assert!(has_accent(target.snapshot(), p_rect));
            assert!(!has_accent(target.snapshot(), s_rect));

            app.profiles_active = false;
            app.settings_active = true;
            ctx.frame(&mut target, &mut app);
            assert!(!has_accent(target.snapshot(), p_rect));
            assert!(has_accent(target.snapshot(), s_rect));

            // SFTP open on SSH tab highlights ONLY SFTP.
            app.settings_active = false;
            app.sftp_open = true;
            app.active_is_ssh = true;
            ctx.frame(&mut target, &mut app);
            assert!(has_accent(target.snapshot(), sftp_rect));
            assert!(!has_accent(target.snapshot(), p_rect));
            assert!(!has_accent(target.snapshot(), s_rect));

            // On non-SSH (local) tabs, SFTP stays muted (no accent, no hover surface, click is a no-op).
            app.active_is_ssh = false;
            app.sftp_open = true;
            app.actions.clear();
            ctx.input.pointer = Some((500.0, 200.0));
            ctx.frame(&mut target, &mut app);
            assert!(!has_accent(target.snapshot(), sftp_rect));
            let snapshot_rect = |snap: &cpui::Snapshot, r: Rect| -> Vec<u32> {
                let x0 = r.x.max(0.0) as usize;
                let x1 = r.right().min(snap.width as f32) as usize;
                let y0 = r.y.max(0.0) as usize;
                let y1 = r.bottom().min(snap.height as f32) as usize;
                let mut px = Vec::new();
                for y in y0..y1 {
                    let row = y * snap.width as usize;
                    px.extend_from_slice(&snap.pixels[row + x0..row + x1]);
                }
                px
            };
            let local_idle = snapshot_rect(target.snapshot(), sftp_rect);
            ctx.input.pointer = Some((
                sftp_rect.x + sftp_rect.w * 0.5,
                sftp_rect.y + sftp_rect.h * 0.5,
            ));
            ctx.frame(&mut target, &mut app);
            assert_eq!(
                local_idle,
                snapshot_rect(target.snapshot(), sftp_rect),
                "vertical={vertical}: disabled SFTP on non-SSH tab must not show hover highlight"
            );
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.pressed = false;
            ctx.input.released = true;
            ctx.input.down = false;
            ctx.frame(&mut target, &mut app);
            ctx.input.released = false;
            assert!(
                !app.actions
                    .iter()
                    .any(|a| matches!(a, TitlebarAction::ToggleSftp)),
                "vertical={vertical}: clicking disabled SFTP on non-SSH tab must be a no-op, got {:?}",
                app.actions
            );
        }
    }

    #[test]
    fn horizontal_collapsed_group_hides_active_tab_and_renders_active_ring_and_live_drag_bar_colors()
     {
        use cpui::{App, Context, Offscreen, Theme};

        struct DragTitlebarHarness {
            tabs: Vec<TabItemView>,
            groups: Vec<TabGroupView>,
            tab_rects: Vec<(TabId, Rect)>,
            group_rects: Vec<(TabGroupId, Rect)>,
            shell: ShellProfile,
        }

        impl App for DragTitlebarHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().children(|ui| {
                    let drag_ctx = TitlebarDragContext {
                        prev_tab_rects: &self.tab_rects,
                        prev_group_rects: &self.group_rects,
                        ..Default::default()
                    };
                    let out = render_titlebar(
                        ui,
                        &self.tabs,
                        &self.groups,
                        false,
                        false,
                        false,
                        false,
                        false,
                        &drag_ctx,
                        std::slice::from_ref(&self.shell),
                        &self.shell,
                        &[],
                    );
                    self.tab_rects = out.tab_rects;
                    self.group_rects = out.group_rects;
                });
            }
        }

        let count_near = |snap: &cpui::Snapshot, rect: Rect, color: Color, tol: i32| -> usize {
            let tr = (color.r * 255.0).round() as i32;
            let tg = (color.g * 255.0).round() as i32;
            let tb = (color.b * 255.0).round() as i32;
            let x0 = rect.x.floor().max(0.0) as u32;
            let y0 = rect.y.floor().max(0.0) as u32;
            let x1 = (rect.x + rect.w).ceil().min(snap.width as f32) as u32;
            let y1 = (rect.y + rect.h).ceil().min(snap.height as f32) as u32;
            let mut count = 0;
            for y in y0..y1 {
                for x in x0..x1 {
                    let px = snap.pixels[(y * snap.width + x) as usize];
                    let r = ((px >> 16) & 0xff) as i32;
                    let g = ((px >> 8) & 0xff) as i32;
                    let b = (px & 0xff) as i32;
                    if (r - tr).abs() <= tol && (g - tg).abs() <= tol && (b - tb).abs() <= tol {
                        count += 1;
                    }
                }
            }
            count
        };

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let gid = TabGroupId(1);
        let group_color = Color::hex(TabColor::Green.hex());

        // Part 1: Collapsed group hides its active tab and renders crisp active ring + bottom accent cue.
        let mut t1 = make_tab(1, "API", true);
        t1.group_id = Some(gid);
        t1.hidden = true;
        let mut t2 = make_tab(2, "DB", false);
        t2.group_id = Some(gid);
        t2.hidden = true;
        let t3 = make_tab(3, "Logs", false);

        let mut app = DragTitlebarHarness {
            tabs: vec![t1, t2, t3],
            groups: vec![TabGroupView {
                id: gid,
                name: "Prod".to_string(),
                color: TabColor::Green,
                collapsed: true,
                tab_count: 2,
                contains_active_tab: true,
            }],
            tab_rects: Vec::new(),
            group_rects: Vec::new(),
            shell,
        };
        let mut target = Offscreen::new(960.0, 200.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);

        assert_eq!(
            app.tab_rects.len(),
            1,
            "collapsed group must hide ALL members including active tab"
        );
        assert_eq!(app.tab_rects[0].0, TabId(3));
        let sq = app.group_rects[0].1;
        assert_eq!((sq.w, sq.h), (24.0, 24.0));
        let snap = target.snapshot();
        let top_ring = Rect::new(sq.x + 5.0, sq.y, sq.w - 10.0, 2.0);
        let underline = Rect::new(sq.x, sq.bottom(), sq.w, 5.0);
        assert!(
            count_near(snap, top_ring, ChromeColors::TEXT_PRIMARY, 28) >= 12,
            "collapsed active horizontal square must show crisp highlight ring"
        );
        assert!(
            count_near(snap, underline, ChromeColors::TAB_ACCENT, 28) >= 16,
            "collapsed active horizontal square must show active accent underline cue"
        );

        // Part 2: Expanded 1-tab group live drag insertion bar switches from green (inside group)
        // to neutral TAB_ACCENT (outside group into ungrouped space).
        app.groups[0].collapsed = false;
        app.groups[0].tab_count = 1;
        app.groups[0].contains_active_tab = false;
        let u0 = make_tab(10, "Shell", true);
        let mut g0 = make_tab(11, "API", false);
        g0.group_id = Some(gid);
        let u1 = make_tab(12, "Logs", false);
        app.tabs = vec![u0, g0, u1];
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);

        let ru0 = app.tab_rects[0].1;
        let rg0 = app.tab_rects[1].1;
        let ru1 = app.tab_rects[2].1;

        // Start dragging u0.
        ctx.input.pointer = Some((ru0.x + ru0.w * 0.5, ru0.y + ru0.h * 0.5));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;

        // Hover trailing half of 1-tab group's member g0 -> green insertion bar on g0's right edge!
        ctx.input.pointer = Some((rg0.x + rg0.w * 0.75, rg0.y + rg0.h * 0.5));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let g0_right_edge = Rect::new(rg0.right() - 3.0, rg0.y + 2.0, 4.0, rg0.h - 4.0);
        assert!(
            count_near(target.snapshot(), g0_right_edge, group_color, 28) >= 16,
            "dragging into 1-tab group trailing half must paint insertion bar in target group's color"
        );

        // Move outside g0 onto u1's left edge -> neutral TAB_ACCENT bar on u1's left edge!
        ctx.input.pointer = Some((ru1.x + 20.0, ru1.y + ru1.h * 0.5));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let u1_left_edge = Rect::new(ru1.x, ru1.y + 2.0, 4.0, ru1.h - 4.0);
        assert!(
            count_near(
                target.snapshot(),
                u1_left_edge,
                ChromeColors::TAB_ACCENT,
                28
            ) >= 16,
            "moving outside group into ungrouped space must immediately switch insertion bar to neutral TAB_ACCENT"
        );
        assert_eq!(
            count_near(target.snapshot(), u1_left_edge, group_color, 28),
            0,
            "neutral ungrouped insertion bar must not keep group color"
        );

        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut app);
    }

    /// Restores the test thread locale to `Auto` (English) on drop.
    struct TitlebarLocaleGuard;

    impl Drop for TitlebarLocaleGuard {
        fn drop(&mut self) {
            let _ = crate::i18n::apply_locale(crate::i18n::LanguagePreference::Auto);
        }
    }

    /// Collect the accessibility labels of the nodes rendered in the current frame.
    fn rendered_aria_labels(ctx: &cpui::Context) -> Vec<String> {
        ctx.accessibility()
            .nodes
            .into_iter()
            .filter_map(|(_, node)| node.label().map(str::to_string))
            .collect()
    }

    #[test]
    fn titlebar_keys_render_in_english_and_simplified_chinese() {
        use crate::i18n::{LanguagePreference, apply_locale, t};
        use crate::tabs::TabColor;

        let _reset = TitlebarLocaleGuard;

        let _ = apply_locale(LanguagePreference::En);
        assert_eq!(t!("titlebar.new_tab"), "New Tab");
        assert_eq!(t!("titlebar.switch_to_vertical"), "Switch to Vertical Tabs");
        assert_eq!(
            t!("titlebar.switch_to_vertical_tooltip"),
            "Switch to Vertical Tabs (Ctrl+Shift+,)"
        );
        assert_eq!(tab_color_label(TabColor::Blue).as_ref(), "Blue");
        assert_eq!(t!("titlebar.menu.rename"), "Rename…");
        assert_eq!(t!("titlebar.menu.close_all"), "Close All");
        assert_eq!(t!("titlebar.rail.tabs"), "Tabs");
        assert_eq!(t!("titlebar.launcher.local_shells"), "Local Shells");
        assert_eq!(
            t!("titlebar.new_shell_tooltip", shell = "PowerShell"),
            "New PowerShell (Ctrl+Shift+T)"
        );
        assert_eq!(
            t!("titlebar.launcher.more_profiles", count = 3),
            "More… (+3 in SSH Profiles)"
        );
        assert_eq!(t!("titlebar.rename_dialog.title"), "Rename Tab");
        assert_eq!(t!("titlebar.edit_group_dialog.group_color"), "Group Color");

        let _ = apply_locale(LanguagePreference::ZhCn);
        assert_eq!(t!("titlebar.new_tab"), "新建标签页");
        assert_eq!(t!("titlebar.switch_to_vertical"), "切换到垂直标签页");
        assert_eq!(
            t!("titlebar.switch_to_vertical_tooltip"),
            "切换到垂直标签页 (Ctrl+Shift+,)"
        );
        assert_eq!(tab_color_label(TabColor::Blue).as_ref(), "蓝色");
        assert_eq!(t!("titlebar.menu.rename"), "重命名…");
        assert_eq!(t!("titlebar.menu.close_all"), "关闭全部标签页");
        assert_eq!(t!("titlebar.rail.tabs"), "标签页");
        assert_eq!(t!("titlebar.launcher.local_shells"), "本地 Shell");
        assert_eq!(
            t!("titlebar.new_shell_tooltip", shell = "PowerShell"),
            "新建 PowerShell (Ctrl+Shift+T)"
        );
        assert_eq!(
            t!("titlebar.launcher.more_profiles", count = 3),
            "更多…（SSH 配置中还有 3 项）"
        );
        assert_eq!(t!("titlebar.rename_dialog.title"), "重命名标签页");
        assert_eq!(t!("titlebar.edit_group_dialog.group_color"), "分组颜色");
    }

    #[test]
    fn titlebar_group_tooltips_and_menu_labels_localize_in_both_locales() {
        use crate::i18n::{LanguagePreference, apply_locale};
        use crate::ui::titlebar::group_pill::{group_menu_label, group_tooltip};

        let _reset = TitlebarLocaleGuard;

        let named = TabGroupView {
            id: TabGroupId(1),
            name: "Prod".to_string(),
            color: TabColor::Green,
            collapsed: false,
            tab_count: 2,
            contains_active_tab: false,
        };
        let unnamed = TabGroupView {
            id: TabGroupId(2),
            name: "  ".to_string(),
            color: TabColor::Blue,
            collapsed: true,
            tab_count: 1,
            contains_active_tab: false,
        };

        let _ = apply_locale(LanguagePreference::En);
        assert_eq!(group_menu_label(&named), "Prod (2)");
        assert_eq!(group_menu_label(&unnamed), "Blue Group (1)");
        assert_eq!(group_tooltip(&named), "Prod (2 tabs) · Click to collapse");
        assert_eq!(
            group_tooltip(&unnamed),
            "Blue Group (1 tab) · Click to expand"
        );

        let _ = apply_locale(LanguagePreference::ZhCn);
        assert_eq!(group_menu_label(&named), "Prod (2)");
        assert_eq!(group_menu_label(&unnamed), "蓝色分组 (1)");
        assert_eq!(group_tooltip(&named), "Prod（2 个标签页）· 点击折叠");
        assert_eq!(group_tooltip(&unnamed), "蓝色分组（1 个标签页）· 点击展开");
    }

    #[test]
    fn titlebar_renders_localized_english_and_chinese_labels() {
        use cpui::{App, Context, Offscreen, Theme};

        let _reset = TitlebarLocaleGuard;
        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        struct LabelsHarness {
            vertical: bool,
            shell: ShellProfile,
        }

        impl App for LabelsHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().children(|ui| {
                    let drag_ctx = TitlebarDragContext::default();
                    let _ = render_titlebar(
                        ui,
                        &[make_tab(1, "PowerShell", true)],
                        &[],
                        self.vertical,
                        false,
                        false,
                        false,
                        true,
                        &drag_ctx,
                        std::slice::from_ref(&self.shell),
                        &self.shell,
                        &[],
                    );
                });
            }
        }

        let render_labels =
            |pref: crate::i18n::LanguagePreference, vertical: bool| -> Vec<String> {
                let _ = crate::i18n::apply_locale(pref);
                let mut app = LabelsHarness {
                    vertical,
                    shell: shell.clone(),
                };
                let mut target = Offscreen::new(1100.0, 400.0, 1.0).expect("offscreen");
                let mut ctx = Context::new(Theme::dark());
                ctx.frame(&mut target, &mut app);
                rendered_aria_labels(&ctx)
            };

        let en = render_labels(crate::i18n::LanguagePreference::En, true);
        assert!(en.iter().any(|s| s == "Switch to Horizontal Tabs"));
        assert!(en.iter().any(|s| s == "Toggle SFTP Sidebar"));
        assert!(en.iter().any(|s| s == "Profiles & Connections"));
        assert!(en.iter().any(|s| s == "Settings"));
        assert!(en.iter().any(|s| s == "Minimize"));
        assert!(en.iter().any(|s| s == "Maximize"));
        assert!(en.iter().any(|s| s == "Close"));

        let zh = render_labels(crate::i18n::LanguagePreference::ZhCn, true);
        assert!(zh.iter().any(|s| s == "切换到水平标签页"), "labels: {zh:?}");
        assert!(zh.iter().any(|s| s == "切换 SFTP 侧边栏"), "labels: {zh:?}");
        assert!(zh.iter().any(|s| s == "配置与连接"), "labels: {zh:?}");
        assert!(zh.iter().any(|s| s == "设置"), "labels: {zh:?}");
        assert!(zh.iter().any(|s| s == "最小化"), "labels: {zh:?}");
        assert!(zh.iter().any(|s| s == "最大化"), "labels: {zh:?}");
        assert!(zh.iter().any(|s| s == "关闭"), "labels: {zh:?}");

        let zh_horizontal = render_labels(crate::i18n::LanguagePreference::ZhCn, false);
        assert!(
            zh_horizontal.iter().any(|s| s == "切换 SFTP 侧边栏"),
            "labels: {zh_horizontal:?}"
        );
        assert!(
            zh_horizontal.iter().any(|s| s == "新建标签页"),
            "labels: {zh_horizontal:?}"
        );
        assert!(
            zh_horizontal.iter().any(|s| s == "选择 Shell"),
            "labels: {zh_horizontal:?}"
        );
        assert!(
            zh_horizontal.iter().any(|s| s == "关闭标签页"),
            "labels: {zh_horizontal:?}"
        );

        let en_horizontal = render_labels(crate::i18n::LanguagePreference::En, false);
        assert!(
            en_horizontal.iter().any(|s| s == "Toggle SFTP Sidebar"),
            "labels: {en_horizontal:?}"
        );
        assert!(
            en_horizontal.iter().any(|s| s == "Profiles & Connections"),
            "labels: {en_horizontal:?}"
        );
        assert!(
            en_horizontal.iter().any(|s| s == "Settings"),
            "labels: {en_horizontal:?}"
        );
    }
}
