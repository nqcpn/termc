//! Tab and pane model for Termc.
//!
//! A [`TabManager`] owns the list of [`Tab`]s and the map of live [`Pane`]s,
//! tracking which tab is currently selected. Each [`Tab`] owns a [`PaneNode`]
//! layout tree describing how its panes are arranged — today always a single
//! leaf, but the split variants are already modelled so multi-pane layouts
//! can be added without changing the public surface.
//!
//! Layout invariants relied on by callers:
//! - `tabs` is never empty while `active_index` is meaningful: an index is
//!   only kept in range, and when the last tab is closed `active_index`
//!   becomes `0` on an empty list.
//! - Every [`PaneId`] referenced by a tab's [`PaneNode`] has a matching entry
//!   in `panes`.
//! - Each tab's `active_pane` is one of the leaves of its own `root` tree.
//! - Tabs that belong to the same [`TabGroup`] always occupy one contiguous
//!   run of `tabs` (Microsoft Edge / Chrome style), and every `group_id` on a
//!   tab refers to an existing group; groups never outlive their last member.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::profile::SshProfile;
use crate::session::ShellProfile;
use crate::terminal::state::{TerminalNotice, TerminalState};

/// What kind of session backs a [`Pane`], used for display labels and reconnection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTarget {
    Local(ShellProfile),
    Ssh(SshProfile),
}

impl SessionTarget {
    pub fn display_name(&self) -> String {
        match self {
            Self::Local(shell) => shell.display_name().into_owned(),
            Self::Ssh(profile) => profile.name.clone(),
        }
    }

    pub fn detail_label(&self) -> String {
        match self {
            Self::Local(shell) => shell.display_name().into_owned(),
            Self::Ssh(profile) => {
                format!(
                    "SSH · {}@{}:{}",
                    profile.username, profile.host, profile.port
                )
            }
        }
    }

    pub fn is_ssh(&self) -> bool {
        matches!(self, Self::Ssh(_))
    }
}

/// Stable identifier for a tab, unique within a [`TabManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabId(pub u64);

/// Stable identifier for a pane, unique within a [`TabManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PaneId(pub u64);

/// Stable identifier for a tab group, unique within a [`TabManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabGroupId(pub u64);

/// Axis along which a split divides its parent rectangle.
// Reserved for upcoming multi-pane split-tree layouts.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAxis {
    /// Panes are laid out left and right.
    Horizontal,
    /// Panes are laid out top and bottom.
    Vertical,
}

/// Binary layout tree describing how a tab's panes are arranged.
#[derive(Debug, Clone)]
pub enum PaneNode {
    /// A single pane occupying the whole region.
    Leaf(PaneId),
    /// A region split into two sub-regions, `first` taking `ratio` of the
    /// available extent and `second` taking the remainder.
    // Reserved for upcoming multi-pane split-tree layouts.
    #[allow(dead_code)]
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<PaneNode>,
        second: Box<PaneNode>,
    },
}

impl PaneNode {
    /// Collect every leaf [`PaneId`] in this layout tree, in-order.
    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut ids = Vec::new();
        self.collect_pane_ids(&mut ids);
        ids
    }

    fn collect_pane_ids(&self, out: &mut Vec<PaneId>) {
        match self {
            PaneNode::Leaf(id) => out.push(*id),
            PaneNode::Split { first, second, .. } => {
                first.collect_pane_ids(out);
                second.collect_pane_ids(out);
            }
        }
    }

    fn remap_pane_ids(&mut self, id_map: &HashMap<PaneId, PaneId>) {
        match self {
            PaneNode::Leaf(id) => {
                if let Some(&new_id) = id_map.get(id) {
                    *id = new_id;
                }
            }
            PaneNode::Split { first, second, .. } => {
                first.remap_pane_ids(id_map);
                second.remap_pane_ids(id_map);
            }
        }
    }
}

/// One-shot pane notice enriched with tab/target source metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneNotice {
    #[allow(dead_code)]
    pub pane_id: PaneId,
    pub source: String,
    pub is_ssh: bool,
    pub notice: TerminalNotice,
}

/// A single terminal pane: its layout identity, launch target, and live
/// terminal state attached to it.
pub struct Pane {
    pub id: PaneId,
    pub target: SessionTarget,
    pub terminal: TerminalState,
}

/// Preset Tabby-style color tags that can be assigned to a tab for visual grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabColor {
    Blue,
    Cyan,
    Green,
    Yellow,
    Orange,
    Red,
    Purple,
    Pink,
}

impl TabColor {
    /// All preset color tags in menu display order.
    pub const ALL: &'static [TabColor] = &[
        TabColor::Blue,
        TabColor::Cyan,
        TabColor::Green,
        TabColor::Yellow,
        TabColor::Orange,
        TabColor::Red,
        TabColor::Purple,
        TabColor::Pink,
    ];

    /// Human-readable color name shown in the context menu.
    pub const fn label(self) -> &'static str {
        match self {
            TabColor::Blue => "Blue",
            TabColor::Cyan => "Cyan",
            TabColor::Green => "Green",
            TabColor::Yellow => "Yellow",
            TabColor::Orange => "Orange",
            TabColor::Red => "Red",
            TabColor::Purple => "Purple",
            TabColor::Pink => "Pink",
        }
    }

    /// 24-bit RGB hex value tuned for dark terminal chrome.
    pub const fn hex(self) -> u32 {
        match self {
            TabColor::Blue => 0x3b82f6,
            TabColor::Cyan => 0x06b6d4,
            TabColor::Green => 0x22c55e,
            TabColor::Yellow => 0xeab308,
            TabColor::Orange => 0xf97316,
            TabColor::Red => 0xef4444,
            TabColor::Purple => 0xa855f7,
            TabColor::Pink => 0xec4899,
        }
    }
}

/// A tab: one layout tree of panes plus the pane that currently has focus.
pub struct Tab {
    pub id: TabId,
    pub root: PaneNode,
    pub active_pane: PaneId,
    /// User-assigned title that overrides the pane's terminal title when set
    /// and non-empty.
    pub custom_title: Option<String>,
    /// Optional Tabby-style color tag assigned via the tab context menu.
    pub color: Option<TabColor>,
    /// Tab group this tab belongs to in the vertical-tab strip, if any.
    pub group_id: Option<TabGroupId>,
    /// Whether the right-docked SFTP sidebar is open for this tab (SSH tabs only).
    pub sftp_open: bool,
}

/// An Edge-style group of tabs that occupy a contiguous run in the tab order
/// and share a name, accent color, and collapsed state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabGroup {
    pub id: TabGroupId,
    pub name: String,
    pub color: TabColor,
    pub collapsed: bool,
}

/// A live tab and all of its owned panes detached from one [`TabManager`] so it
/// can be adopted by another window's [`TabManager`] without closing sessions.
pub struct DetachedTab {
    pub tab: Tab,
    pub panes: Vec<Pane>,
}

/// Owns every tab and pane in the window and tracks the active selection.
pub struct TabManager {
    tabs: Vec<Tab>,
    panes: HashMap<PaneId, Pane>,
    active_index: usize,
    next_tab_id: u64,
    next_pane_id: u64,
    groups: Vec<TabGroup>,
    next_group_id: u64,
}

impl Default for TabManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TabManager {
    /// Create an empty manager with no tabs.
    pub fn new() -> Self {
        Self {
            tabs: Vec::new(),
            panes: HashMap::new(),
            active_index: 0,
            next_tab_id: 0,
            next_pane_id: 0,
            groups: Vec::new(),
            next_group_id: 0,
        }
    }

    /// Number of open tabs.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Whether there are no open tabs.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// All open tabs, in display order.
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    /// Index of the active tab. Always within `0..self.len()` while at least
    /// one tab exists, and `0` when empty.
    pub fn active_index(&self) -> usize {
        if self.tabs.is_empty() {
            0
        } else {
            self.active_index.min(self.tabs.len() - 1)
        }
    }

    /// Register a new tab containing a single local shell pane.
    pub fn add_tab(&mut self, shell: ShellProfile, terminal: TerminalState) -> TabId {
        self.add_tab_with_target(SessionTarget::Local(shell), terminal)
    }

    /// Register a new tab containing a single SSH pane.
    pub fn add_ssh_tab(&mut self, profile: SshProfile, terminal: TerminalState) -> TabId {
        self.add_tab_with_target(SessionTarget::Ssh(profile), terminal)
    }

    /// Register a new tab containing a single pane backed by `target`.
    pub fn add_tab_with_target(&mut self, target: SessionTarget, terminal: TerminalState) -> TabId {
        let tab_id = TabId(self.next_tab_id);
        self.next_tab_id += 1;
        let pane_id = PaneId(self.next_pane_id);
        self.next_pane_id += 1;

        self.panes.insert(
            pane_id,
            Pane {
                id: pane_id,
                target,
                terminal,
            },
        );
        self.tabs.push(Tab {
            id: tab_id,
            root: PaneNode::Leaf(pane_id),
            active_pane: pane_id,
            custom_title: None,
            color: None,
            group_id: None,
            sftp_open: false,
        });
        self.active_index = self.tabs.len() - 1;
        tab_id
    }

    /// Close the tab with `id`, closing every pane it contains.
    ///
    /// Returns `false` if no tab with that id exists. Closing an earlier tab
    /// than the active one keeps the same tab active by shifting
    /// `active_index` down; closing the active or a later tab clamps
    /// `active_index` to the new last tab.
    pub fn close_tab(&mut self, id: TabId) -> bool {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return false;
        };
        let tab = self.tabs.remove(index);
        for pane_id in tab.root.pane_ids() {
            if let Some(mut pane) = self.panes.remove(&pane_id) {
                pane.terminal.close();
            }
        }
        self.prune_empty_group(tab.group_id);
        if self.tabs.is_empty() {
            self.active_index = 0;
        } else if index < self.active_index {
            self.active_index -= 1;
        } else {
            self.active_index = self.active_index.min(self.tabs.len() - 1);
        }
        true
    }

    /// Close the currently active tab. Returns `false` when there is no tab.
    // Public convenience API retained for future shortcut/tab-management flows and tests.
    #[allow(dead_code)]
    pub fn close_active_tab(&mut self) -> bool {
        if self.tabs.is_empty() {
            return false;
        }
        let index = self.active_index();
        self.close_tab(self.tabs[index].id)
    }

    /// Select the tab with `id`. Returns `false` if it is not open.
    pub fn select_tab(&mut self, id: TabId) -> bool {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return false;
        };
        self.active_index = index;
        true
    }

    /// Select the tab at `index`. Returns `false` if out of range.
    pub fn select_index(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() {
            return false;
        }
        self.active_index = index;
        true
    }

    /// Move to the next tab, wrapping from the last back to the first.
    /// No-op when there are no tabs.
    pub fn select_next(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        self.active_index = (self.active_index() + 1) % self.tabs.len();
    }

    /// Move to the previous tab, wrapping from the first back to the last.
    /// No-op when there are no tabs.
    pub fn select_prev(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let len = self.tabs.len();
        self.active_index = (self.active_index() + len - 1) % len;
    }

    /// The currently active tab, if any.
    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active_index())
    }

    /// Look up a pane by id.
    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.panes.get(&id)
    }

    /// Look up a pane by id for mutation.
    pub fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.panes.get_mut(&id)
    }

    /// The active tab's active pane, if any.
    pub fn active_pane(&self) -> Option<&Pane> {
        self.active_tab()
            .and_then(|tab| self.panes.get(&tab.active_pane))
    }

    /// The active tab's active pane for mutation, if any.
    pub fn active_pane_mut(&mut self) -> Option<&mut Pane> {
        let pane_id = self.active_tab()?.active_pane;
        self.panes.get_mut(&pane_id)
    }

    /// Display title for `tab`: the custom title when set and non-empty,
    /// otherwise the active pane's terminal title (OSC-updated), falling back
    /// to `"Terminal"` when that is empty too.
    pub fn tab_title(&self, tab: &Tab) -> String {
        if let Some(custom) = &tab.custom_title
            && !custom.is_empty()
        {
            return custom.clone();
        }
        match self
            .panes
            .get(&tab.active_pane)
            .map(|pane| pane.terminal.title().to_string())
        {
            Some(title) if !title.is_empty() => title,
            _ => crate::i18n::t!("app.window.default_title").into_owned(),
        }
    }

    /// Whether any pane of `tab` still has a live terminal.
    pub fn tab_is_alive(&self, tab: &Tab) -> bool {
        tab.root.pane_ids().into_iter().any(|pane_id| {
            self.panes
                .get(&pane_id)
                .is_some_and(|pane| pane.terminal.is_alive())
        })
    }

    /// Whether the active pane of `tab` is currently establishing a connection.
    pub fn tab_is_connecting(&self, tab: &Tab) -> bool {
        self.panes
            .get(&tab.active_pane)
            .is_some_and(|pane| pane.terminal.is_alive() && !pane.terminal.is_connected())
    }

    /// Find the first pane that has a pending SSH host-key verification prompt.
    pub fn find_pending_host_key_pane(&self) -> Option<PaneId> {
        for tab in &self.tabs {
            for pane_id in tab.root.pane_ids() {
                if self
                    .panes
                    .get(&pane_id)
                    .is_some_and(|pane| pane.terminal.pending_host_key().is_some())
                {
                    return Some(pane_id);
                }
            }
        }
        None
    }

    /// Replace the local shell and terminal backing the active pane.
    pub fn replace_active_pane_terminal(
        &mut self,
        shell: ShellProfile,
        terminal: TerminalState,
    ) -> bool {
        self.replace_active_pane_target(SessionTarget::Local(shell), terminal)
    }

    /// Replace the target and terminal backing the active pane with a fresh
    /// session, closing the previous terminal first.
    pub fn replace_active_pane_target(
        &mut self,
        target: SessionTarget,
        terminal: TerminalState,
    ) -> bool {
        let Some(tab) = self.active_tab() else {
            return false;
        };
        let pane_id = tab.active_pane;
        let is_ssh = target.is_ssh();
        let Some(pane) = self.panes.get_mut(&pane_id) else {
            return false;
        };
        pane.terminal.close();
        pane.target = target;
        pane.terminal = terminal;
        if !is_ssh {
            let index = self.active_index();
            self.tabs[index].sftp_open = false;
        }
        true
    }

    /// Whether `id` exists, is backed by an SSH active pane, and has its SFTP sidebar open.
    pub fn tab_sftp_open(&self, id: TabId) -> bool {
        self.tab(id).is_some_and(|tab| {
            tab.sftp_open
                && self
                    .panes
                    .get(&tab.active_pane)
                    .is_some_and(|pane| pane.target.is_ssh())
        })
    }

    /// Whether the currently active tab is an SSH tab with its SFTP sidebar open.
    pub fn active_tab_sftp_open(&self) -> bool {
        self.active_tab()
            .is_some_and(|tab| self.tab_sftp_open(tab.id))
    }

    /// Explicitly set whether `id`'s SFTP sidebar is open.
    ///
    /// Opening SFTP on a non-SSH tab is a no-op and returns `false`.
    pub fn set_tab_sftp_open(&mut self, id: TabId, open: bool) -> bool {
        let Some(index) = self.tab_index(id) else {
            return false;
        };
        let is_ssh = self
            .panes
            .get(&self.tabs[index].active_pane)
            .is_some_and(|pane| pane.target.is_ssh());
        if open && !is_ssh {
            return false;
        }
        self.tabs[index].sftp_open = open;
        true
    }

    /// Toggle the active tab's SFTP sidebar state when its active pane is SSH.
    ///
    /// Returns `Some(new_state)` when toggled, or `None` when no tab is active
    /// or the active tab is not an SSH session.
    pub fn toggle_active_tab_sftp(&mut self) -> Option<bool> {
        let tab = self.active_tab()?;
        let is_ssh = self
            .panes
            .get(&tab.active_pane)
            .is_some_and(|pane| pane.target.is_ssh());
        if !is_ssh {
            return None;
        }
        let index = self.active_index();
        let next = !self.tabs[index].sftp_open;
        self.tabs[index].sftp_open = next;
        Some(next)
    }

    /// Close the active tab's SFTP sidebar if open. Returns `true` if it was open.
    pub fn close_active_tab_sftp(&mut self) -> bool {
        let Some(tab) = self.active_tab() else {
            return false;
        };
        if !tab.sftp_open {
            return false;
        }
        let index = self.active_index();
        self.tabs[index].sftp_open = false;
        true
    }

    /// Poll every pane's session exactly once, draining pending backend
    /// events. Returns `true` if any pane reported a state change.
    pub fn poll_all_sessions(&mut self) -> bool {
        let mut changed = false;
        for pane in self.panes.values_mut() {
            if pane.terminal.poll_session() {
                changed = true;
            }
        }
        changed
    }

    /// Drain queued lifecycle/error notices from all panes in tab order.
    pub fn drain_pane_notices(&mut self) -> Vec<PaneNotice> {
        let mut out = Vec::new();
        for tab in &self.tabs {
            let custom_title = tab
                .custom_title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            for pane_id in tab.root.pane_ids() {
                if let Some(pane) = self.panes.get_mut(&pane_id) {
                    let notices = pane.terminal.drain_notices();
                    if notices.is_empty() {
                        continue;
                    }
                    let source = custom_title
                        .clone()
                        .unwrap_or_else(|| pane.target.display_name());
                    let is_ssh = pane.target.is_ssh();
                    for notice in notices {
                        out.push(PaneNotice {
                            pane_id,
                            source: source.clone(),
                            is_ssh,
                            notice,
                        });
                    }
                }
            }
        }
        out
    }

    /// Whether any pane stopped polling early at the per-frame byte budget and
    /// needs another wake to continue draining queued output.
    pub fn has_pending_output(&self) -> bool {
        self.panes
            .values()
            .any(|pane| pane.terminal.has_pending_output())
    }

    /// Close every tab except `keep_id`, returning the closed [`PaneId`]s.
    ///
    /// Returns an empty list if `keep_id` does not exist or is already the only tab.
    pub fn close_other_tabs(&mut self, keep_id: TabId) -> Vec<PaneId> {
        if !self.tabs.iter().any(|tab| tab.id == keep_id) || self.tabs.len() <= 1 {
            return Vec::new();
        }
        let mut closed_panes = Vec::new();
        let mut kept_tab = None;
        for tab in self.tabs.drain(..) {
            if tab.id == keep_id {
                kept_tab = Some(tab);
            } else {
                for pane_id in tab.root.pane_ids() {
                    closed_panes.push(pane_id);
                    if let Some(mut pane) = self.panes.remove(&pane_id) {
                        pane.terminal.close();
                    }
                }
            }
        }
        if let Some(tab) = kept_tab {
            self.tabs.push(tab);
        }
        self.active_index = 0;
        self.retain_live_groups();
        closed_panes
    }

    /// Set or clear a tab's user-assigned custom title.
    ///
    /// Whitespace-only titles are normalized to `None` so the tab reverts to
    /// its automatic terminal title. Returns `false` if no tab with `id` exists.
    pub fn set_tab_title(&mut self, id: TabId, title: Option<String>) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return false;
        };
        tab.custom_title = title.and_then(|t| {
            let trimmed = t.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });
        true
    }

    /// Assign or clear a Tabby-style color tag on the tab with `id`.
    /// Returns `false` if no tab with `id` exists.
    pub fn set_tab_color(&mut self, id: TabId, color: Option<TabColor>) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return false;
        };
        tab.color = color;
        true
    }

    /// Move the tab at `from` to index `to`, keeping the currently active tab
    /// selected. Returns `false` if either index is out of range or `from == to`.
    ///
    /// Group spans are never split: if the moved tab is grouped and the target
    /// lies outside its own span the whole group slides there; if an ungrouped
    /// tab is dropped inside another group's span, contiguity is restored by
    /// pulling the group members back together. Use [`Self::move_tab_to_slot`]
    /// for index-based control or [`Self::drag_tab`] for Edge-style drag
    /// into/out of a group.
    // Index-based reorder API retained for tests; UI drag-and-drop uses move_tab_to_slot and drag_tab.
    #[allow(dead_code)]
    pub fn move_tab(&mut self, from: usize, to: usize) -> bool {
        let len = self.tabs.len();
        if from >= len || to >= len || from == to {
            return false;
        }
        let active_id = self.active_tab().map(|t| t.id);
        match self.tabs[from].group_id {
            Some(group_id) => {
                let Some((start, end)) = self.group_span(group_id) else {
                    return self.reorder_slice(from, to, active_id);
                };
                if (start..=end).contains(&to) {
                    return self.reorder_slice(from, to, active_id);
                }
                self.move_group_span(start, end, to);
                self.restore_active(active_id);
                true
            }
            None => self.reorder_slice(from, to, active_id),
        }
    }

    /// Move the single tab at `from` to final index `to`, keeping `active_id`
    /// selected. Does not look at group membership; if the move lands inside
    /// another group's span, [`Self::normalize_groups`] restores contiguity.
    #[allow(dead_code)]
    fn reorder_slice(&mut self, from: usize, to: usize, active_id: Option<TabId>) -> bool {
        if from < to {
            self.tabs[from..=to].rotate_left(1);
        } else {
            self.tabs[to..=from].rotate_right(1);
        }
        self.restore_active(active_id);
        self.normalize_groups();
        true
    }

    /// Restore contiguity for every group after an arbitrary reorder: any
    /// member that ended up separated from its first member is pulled back
    /// next to it, preserving the order of the other tabs and the active tab.
    fn normalize_groups(&mut self) {
        let active_id = self.active_tab().map(|tab| tab.id);
        let mut changed = false;
        // Each group's members must form a run starting at the first member's
        // current index. Iterating until stable handles groups that overlap.
        for _ in 0..self.tabs.len() {
            let Some((group_id, start)) = self.groups.iter().find_map(|group| {
                let start = self
                    .tabs
                    .iter()
                    .position(|tab| tab.group_id == Some(group.id))?;
                let contiguous = self.tabs[start..]
                    .iter()
                    .take_while(|tab| tab.group_id == Some(group.id))
                    .count();
                let total = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.group_id == Some(group.id))
                    .count();
                (contiguous != total).then_some((group.id, start))
            }) else {
                break;
            };
            // Pull every straggler member next to the run's end.
            let mut insert_at = start + 1;
            let mut cursor = insert_at;
            while cursor < self.tabs.len() {
                if self.tabs[cursor].group_id == Some(group_id) {
                    let tab = self.tabs.remove(cursor);
                    let at = insert_at.min(self.tabs.len());
                    self.tabs.insert(at, tab);
                    insert_at += 1;
                    cursor = insert_at;
                } else {
                    cursor += 1;
                }
            }
            changed = true;
        }
        if changed {
            self.restore_active(active_id);
        }
    }

    /// Detach the tab with `id` and all of its live panes without closing any
    /// underlying terminal sessions, so it can be moved into another window.
    ///
    /// Returns `None` if `id` does not exist or if this manager has at most one
    /// tab (preventing the source window from becoming empty on tear-off).
    pub fn detach_tab(&mut self, id: TabId) -> Option<DetachedTab> {
        if self.tabs.len() <= 1 {
            return None;
        }
        self.detach_tab_allow_empty(id)
    }

    /// Detach the tab with `id` and all of its live panes without closing any
    /// terminal sessions, even if it is the manager's last remaining tab.
    ///
    /// Used when merging a tab into another existing window; the caller should
    /// close the source window when [`Self::is_empty`] becomes `true`.
    pub fn detach_tab_allow_empty(&mut self, id: TabId) -> Option<DetachedTab> {
        let index = self.tabs.iter().position(|tab| tab.id == id)?;
        let mut tab = self.tabs.remove(index);
        // A tab lands in the target window as an ungrouped tab; groups are
        // window-local in the Edge/Chrome model.
        let former_group = tab.group_id.take();
        self.prune_empty_group(former_group);
        let mut panes = Vec::new();
        for pane_id in tab.root.pane_ids() {
            if let Some(pane) = self.panes.remove(&pane_id) {
                panes.push(pane);
            }
        }
        if self.tabs.is_empty() {
            self.active_index = 0;
        } else if index < self.active_index {
            self.active_index -= 1;
        } else {
            self.active_index = self.active_index.min(self.tabs.len() - 1);
        }
        Some(DetachedTab { tab, panes })
    }

    /// Adopt a [`DetachedTab`] transferred from another [`TabManager`],
    /// appending it at the end while assigning fresh local [`TabId`] and
    /// [`PaneId`]s and preserving live terminal state, layout tree, custom
    /// title, and color tag.
    ///
    /// Returns `(new_tab_id, pane_id_remapping)` where each `(old, new)` pair
    /// lets callers migrate per-pane sidecar state such as SFTP sessions.
    pub fn attach_tab(&mut self, detached: DetachedTab) -> (TabId, Vec<(PaneId, PaneId)>) {
        self.attach_tab_at(detached, self.tabs.len())
    }

    /// Adopt a [`DetachedTab`] at `insert_index` (clamped to `0..=self.len()`),
    /// inferring group membership only when `insert_index` lies strictly between
    /// two existing members of the same group, and making the newly attached tab
    /// active in this manager.
    pub fn attach_tab_at(
        &mut self,
        detached: DetachedTab,
        insert_index: usize,
    ) -> (TabId, Vec<(PaneId, PaneId)>) {
        let idx = insert_index.min(self.tabs.len());
        let inferred_group = (idx > 0 && idx < self.tabs.len())
            .then(|| {
                let prev = self.tabs[idx - 1].group_id;
                let next = self.tabs[idx].group_id;
                prev.filter(|&g| Some(g) == next)
            })
            .flatten();
        self.attach_tab_at_group(detached, idx, inferred_group)
    }

    /// Adopt a [`DetachedTab`] at `insert_index` with explicit `target_group`
    /// membership (`Some(gid)` to join `gid` at the clamped position inside
    /// `gid`'s contiguous span and expand `gid`; `None` to remain ungrouped
    /// without splitting any existing group), making the newly attached tab
    /// active in this manager.
    pub fn attach_tab_at_group(
        &mut self,
        mut detached: DetachedTab,
        insert_index: usize,
        target_group: Option<TabGroupId>,
    ) -> (TabId, Vec<(PaneId, PaneId)>) {
        let new_tab_id = TabId(self.next_tab_id);
        self.next_tab_id += 1;

        let mut id_map = HashMap::with_capacity(detached.panes.len());
        let mut remapping = Vec::with_capacity(detached.panes.len());
        for mut pane in detached.panes {
            let old_id = pane.id;
            let new_id = PaneId(self.next_pane_id);
            self.next_pane_id += 1;
            pane.id = new_id;
            id_map.insert(old_id, new_id);
            remapping.push((old_id, new_id));
            self.panes.insert(new_id, pane);
        }

        detached.tab.id = new_tab_id;
        detached.tab.root.remap_pane_ids(&id_map);
        if let Some(&new_active) = id_map.get(&detached.tab.active_pane) {
            detached.tab.active_pane = new_active;
        }

        let (idx, resolved_group) = match target_group {
            Some(gid) => match self.group_span(gid) {
                Some((start, end)) => (insert_index.clamp(start, end + 1), Some(gid)),
                // Target group no longer exists (e.g. pruned mid-drag): attach ungrouped.
                None => (insert_index.min(self.tabs.len()), None),
            },
            None => {
                let raw = insert_index.min(self.tabs.len());
                // Explicitly ungrouped inserts never split a multi-tab group span.
                let safe_idx = match self.groups.iter().find_map(|group| {
                    let (s, e) = self.group_span(group.id)?;
                    ((s + 1)..=e).contains(&raw).then_some((s, e))
                }) {
                    Some((start, end)) => {
                        if raw < start + (end + 1 - start) / 2 {
                            start
                        } else {
                            end + 1
                        }
                    }
                    None => raw,
                };
                (safe_idx.min(self.tabs.len()), None)
            }
        };

        detached.tab.group_id = resolved_group;
        self.tabs.insert(idx, detached.tab);
        self.active_index = idx;
        if let Some(gid) = resolved_group
            && let Some(group) = self.group_mut(gid)
        {
            group.collapsed = false;
        }
        self.normalize_groups();
        self.restore_active(Some(new_tab_id));
        (new_tab_id, remapping)
    }

    /// Close every pane's terminal and clear all tabs.
    pub fn close_all(&mut self) {
        for pane in self.panes.values_mut() {
            pane.terminal.close();
        }
        self.panes.clear();
        self.tabs.clear();
        self.groups.clear();
        self.active_index = 0;
    }

    /// Bump every pane's render revision so viewport changes (such as live font
    /// size or cursor blink updates) repaint immediately across all tabs.
    pub fn bump_all_revisions(&mut self) {
        for pane in self.panes.values_mut() {
            pane.terminal.bump_revision();
        }
    }

    /// Apply a new scrollback history limit across every live terminal pane.
    pub fn set_scrollback_lines(&mut self, scrollback_lines: usize) {
        for pane in self.panes.values_mut() {
            pane.terminal.set_scrollback_lines(scrollback_lines);
        }
    }

    // -----------------------------------------------------------------------
    // Tab groups (Edge-style vertical tabs)
    // -----------------------------------------------------------------------

    /// All open tab groups, in the order they were created.
    pub fn groups(&self) -> &[TabGroup] {
        &self.groups
    }

    /// Look up a tab group by id.
    pub fn group(&self, id: TabGroupId) -> Option<&TabGroup> {
        self.groups.iter().find(|group| group.id == id)
    }

    /// Number of tabs currently in the group with `id` (0 if it does not exist).
    pub fn group_tab_count(&self, id: TabGroupId) -> usize {
        self.group_span(id)
            .map_or(0, |(start, end)| end - start + 1)
    }

    /// The tabs of the group with `id`, in display order.
    pub fn group_tabs(&self, id: TabGroupId) -> Vec<&Tab> {
        match self.group_span(id) {
            Some((start, end)) => self.tabs[start..=end].iter().collect(),
            None => Vec::new(),
        }
    }

    /// Look up a tab by id.
    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    /// The group id of the tab with `tab_id`, if the tab exists and is grouped.
    pub fn tab_group_id(&self, tab_id: TabId) -> Option<TabGroupId> {
        self.tab(tab_id).and_then(|tab| tab.group_id)
    }

    /// Whether `tab` is hidden because its group is collapsed.
    ///
    /// Edge behavior: collapsing a group hides every member tab from both the
    /// horizontal tab strip and vertical tab rail, including when the active
    /// tab belongs to that group. The active terminal viewport keeps rendering
    /// the active tab normally while the collapsed group badge highlights itself.
    pub fn tab_is_hidden(&self, tab: &Tab) -> bool {
        let Some(group_id) = tab.group_id else {
            return false;
        };
        self.group(group_id).is_some_and(|group| group.collapsed)
    }

    /// Group `tab_id` under a new group named `name`.
    ///
    /// If `color` is `None`, a palette color not currently used by any other
    /// group is picked (cycling once all eight are taken). A tab that already
    /// belonged to a group leaves it first (deleting that group if empty); if
    /// it sat in the middle of its old group it slides to that group's nearer
    /// edge so the remaining members stay contiguous. The tab becomes the
    /// active tab. Returns `None` if `tab_id` does not exist.
    pub fn create_group_with_tab(
        &mut self,
        tab_id: TabId,
        name: impl Into<String>,
        color: Option<TabColor>,
    ) -> Option<TabGroupId> {
        let index = self.tab_index(tab_id)?;
        let previous_group = self.tabs[index].group_id;
        let new_id = TabGroupId(self.next_group_id);
        let mut tab = self.tabs.remove(index);
        tab.group_id = Some(new_id);
        // Leaving the middle of an existing group must not split it: the tab
        // (now the lone member of the new group) slides to the nearer edge of
        // its old group, so the old members stay contiguous.
        let insert_at = match previous_group {
            Some(old_group) => match self.group_span(old_group) {
                Some((start, end)) => {
                    let before = index <= start + (end - start) / 2;
                    if before { start } else { end + 1 }
                }
                None => index.min(self.tabs.len()),
            },
            None => index.min(self.tabs.len()),
        };
        self.tabs.insert(insert_at, tab);
        self.next_group_id += 1;
        let name = name.into();
        let color = color.unwrap_or_else(|| self.next_group_color());
        self.groups.push(TabGroup {
            id: new_id,
            name,
            color,
            collapsed: false,
        });
        self.prune_empty_group(previous_group);
        self.active_index = insert_at.min(self.tabs.len().saturating_sub(1));
        Some(new_id)
    }

    /// Rename the group with `group_id`. Returns `false` if it does not exist.
    pub fn rename_group(&mut self, group_id: TabGroupId, name: impl Into<String>) -> bool {
        let Some(group) = self.group_mut(group_id) else {
            return false;
        };
        group.name = name.into();
        true
    }

    /// Change the accent color of the group with `group_id`. Returns `false`
    /// if it does not exist.
    pub fn set_group_color(&mut self, group_id: TabGroupId, color: TabColor) -> bool {
        let Some(group) = self.group_mut(group_id) else {
            return false;
        };
        group.color = color;
        true
    }

    /// Toggle the collapsed state of the group with `group_id`, returning the
    /// new state, or `None` if the group does not exist.
    pub fn toggle_group_collapsed(&mut self, group_id: TabGroupId) -> Option<bool> {
        let group = self.group_mut(group_id)?;
        group.collapsed = !group.collapsed;
        Some(group.collapsed)
    }

    /// Collapse or expand the group with `group_id`. Returns `false` if it
    /// does not exist.
    ///
    /// Collapsing never invalidates or switches away from the active tab: if
    /// the active tab belongs to the group it stays selected (and its terminal
    /// viewport keeps rendering normally), while all member tabs — including
    /// the active tab — are hidden from the tab strip/rail (Edge behavior);
    /// see [`Self::tab_is_hidden`].
    pub fn set_group_collapsed(&mut self, group_id: TabGroupId, collapsed: bool) -> bool {
        let Some(group) = self.group_mut(group_id) else {
            return false;
        };
        group.collapsed = collapsed;
        true
    }

    /// Move the tab with `tab_id` into the group with `group_id`.
    ///
    /// The tab is appended to the group's contiguous span and the group is
    /// expanded so the tab is visible. A tab coming from another group leaves
    /// that group first (which is deleted if it becomes empty). Returns
    /// `false` if an id is unknown or the tab is already in that group.
    pub fn add_tab_to_group(&mut self, tab_id: TabId, group_id: TabGroupId) -> bool {
        let Some(from) = self.tab_index(tab_id) else {
            return false;
        };
        if self.tabs[from].group_id == Some(group_id) {
            return false;
        }
        let Some((start, end)) = self.group_span(group_id) else {
            return false;
        };
        // The destination is measured on the list with the tab removed; a tab
        // sitting before the target span shifts every member down by one.
        let destination = if from < start { end } else { end + 1 };
        let previous_group = self.tabs[from].group_id;
        self.regroup_tab(from, Some(group_id), destination);
        // Leaving the old group may have emptied it.
        self.prune_empty_group(previous_group);
        if let Some(group) = self.group_mut(group_id) {
            group.collapsed = false;
        }
        true
    }

    /// Remove the tab with `tab_id` from its group.
    ///
    /// The tab is placed immediately before the remaining group if it sat in
    /// its first half, otherwise immediately after it, so the remaining members
    /// stay contiguous. An emptied group is deleted. Returns `false` if the tab
    /// does not exist or is not grouped.
    pub fn remove_tab_from_group(&mut self, tab_id: TabId) -> bool {
        let Some(index) = self.tab_index(tab_id) else {
            return false;
        };
        let Some(group_id) = self.tabs[index].group_id else {
            return false;
        };
        let Some((start, end)) = self.group_span(group_id) else {
            return false;
        };
        let to = if index < start + (end - start) / 2 {
            start
        } else {
            end
        };
        self.regroup_tab(index, None, to);
        self.prune_empty_group(Some(group_id));
        true
    }

    /// Dissolve the group with `group_id`: every member stays open in place,
    /// only its group membership is cleared. Returns `false` if the group does
    /// not exist.
    pub fn ungroup(&mut self, group_id: TabGroupId) -> bool {
        let Some((start, end)) = self.group_span(group_id) else {
            return false;
        };
        for tab in &mut self.tabs[start..=end] {
            tab.group_id = None;
        }
        self.groups.retain(|group| group.id != group_id);
        true
    }

    /// Close every tab in the group with `group_id`, returning the closed tabs
    /// in display order for session cleanup. The group is deleted and each
    /// closed tab's terminals are closed.
    ///
    /// The active tab stays the same tab when it was outside the group; when
    /// it was inside, the tab now occupying the group's old start index (or
    /// the new last tab) becomes active. Returns an empty list if the group
    /// does not exist.
    pub fn close_group(&mut self, group_id: TabGroupId) -> Vec<Tab> {
        let Some((start, end)) = self.group_span(group_id) else {
            return Vec::new();
        };
        let active_index = self.active_index();
        let closed: Vec<Tab> = self.tabs.drain(start..=end).collect();
        for tab in &closed {
            for pane_id in tab.root.pane_ids() {
                if let Some(mut pane) = self.panes.remove(&pane_id) {
                    pane.terminal.close();
                }
            }
        }
        self.groups.retain(|group| group.id != group_id);
        self.active_index = if self.tabs.is_empty() {
            0
        } else if active_index < start {
            active_index
        } else if active_index > end {
            active_index - closed.len()
        } else {
            start.min(self.tabs.len() - 1)
        };
        closed
    }

    /// Move the tab with `tab_id` to final index `slot` (clamped to
    /// `0..self.len()`), keeping the currently active tab selected.
    ///
    /// Returns `false` if `tab_id` is unknown or the tab does not move. Group
    /// spans are never split:
    /// - A grouped tab dropped inside its own span reorders within the group.
    /// - A grouped tab dropped outside its span moves the whole group so the
    ///   group's last member ends at `slot`.
    /// - An ungrouped tab dropped inside another group's span is inserted at
    ///   the span's start or end, whichever side of the midpoint the drop
    ///   lands on.
    pub fn move_tab_to_slot(&mut self, tab_id: TabId, slot: usize) -> bool {
        let Some(from) = self.tab_index(tab_id) else {
            return false;
        };
        let to = slot.min(self.tabs.len() - 1);
        if from == to {
            return false;
        }
        if let Some(group_id) = self.tabs[from].group_id {
            let Some((start, end)) = self.group_span(group_id) else {
                return self.reorder_tab_in_place(from, to);
            };
            if (start..=end).contains(&to) {
                return self.reorder_tab_in_place(from, to);
            }
            self.move_group_span(start, end, to);
            return true;
        }
        // Ungrouped: remove first, then decide the insertion position on the
        // remaining list so all span indices are unambiguous.
        let active_id = self.active_tab().map(|tab| tab.id);
        let tab = self.tabs.remove(from);
        let to = to.min(self.tabs.len());
        let insert_at = match self.groups.iter().find_map(|group| {
            let (s, e) = self.group_span(group.id)?;
            // Inserting at `to == s` places the tab cleanly before the group without
            // splitting it (including 1-tab groups where `s == e`); only strictly
            // interior positions `(s + 1)..=e` would split a multi-tab group.
            ((s + 1)..=e).contains(&to).then_some((s, e))
        }) {
            Some((start, end)) => {
                let before = to < start + (end + 1 - start) / 2;
                if before { start } else { end + 1 }
            }
            None => to,
        };
        let insert_at = insert_at.min(self.tabs.len());
        self.tabs.insert(insert_at, tab);
        self.restore_active(active_id);
        true
    }

    /// Drag the tab with `tab_id` onto the drop slot at `slot`, where
    /// `target_group` is the group of the drop target (`None` for an ungrouped
    /// tab or the empty strip). This is the single entry point for Stage-2 UI
    /// drag-and-drop:
    ///
    /// - `target_group == None`: the tab leaves any group it was in and is
    ///   moved to `slot`.
    /// - `target_group == Some(g)`: the tab joins group `g` at `slot` (clamped
    ///   to `g`'s span in post-removal coordinates so dropping between two
    ///   members inserts at that exact interior position, and `0` prepends).
    ///   The group is expanded so the tab is visible.
    ///
    /// Returns `false` if an id is unknown or nothing changed.
    pub fn drag_tab(
        &mut self,
        tab_id: TabId,
        slot: usize,
        target_group: Option<TabGroupId>,
    ) -> bool {
        let Some(from) = self.tab_index(tab_id) else {
            return false;
        };
        let to = slot.min(self.tabs.len() - 1);
        match target_group {
            Some(group_id) => {
                let Some((start, end)) = self.group_span(group_id) else {
                    return false;
                };
                if self.tabs[from].group_id == Some(group_id) {
                    let target = to.clamp(start, end);
                    if target == from {
                        return false;
                    }
                    return self.reorder_tab_in_place(from, target);
                }
                let (g_start, g_end) = if from < start {
                    (start - 1, end - 1)
                } else {
                    (start, end)
                };
                let destination = to.clamp(g_start, g_end + 1);
                let previous_group = self.tabs[from].group_id;
                self.regroup_tab(from, Some(group_id), destination);
                // Leaving the old group may have emptied it.
                self.prune_empty_group(previous_group);
                if let Some(group) = self.group_mut(group_id) {
                    group.collapsed = false;
                }
                true
            }
            None => {
                let Some(group_id) = self.tabs[from].group_id else {
                    return self.reorder_tab_in_place(from, to);
                };
                if self.group_span(group_id).is_none() {
                    return self.reorder_tab_in_place(from, to);
                }
                // Leaving the group is a plain reorder to the requested slot; even when
                // `from == to`, restore contiguity so an interior member never leaves
                // its former group split into two non-contiguous halves.
                self.tabs[from].group_id = None;
                if !self.reorder_tab_in_place(from, to) {
                    self.normalize_groups();
                }
                self.prune_empty_group(Some(group_id));
                true
            }
        }
    }

    // --- internal helpers --------------------------------------------------

    fn tab_index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn group_mut(&mut self, id: TabGroupId) -> Option<&mut TabGroup> {
        self.groups.iter_mut().find(|group| group.id == id)
    }

    /// Contiguous inclusive `(start, end)` index range of the group with `id`,
    /// or `None` if the group does not exist or has no members.
    pub fn group_span(&self, id: TabGroupId) -> Option<(usize, usize)> {
        if !self.groups.iter().any(|group| group.id == id) {
            return None;
        }
        let start = self.tabs.iter().position(|tab| tab.group_id == Some(id))?;
        let count = self.tabs[start..]
            .iter()
            .take_while(|tab| tab.group_id == Some(id))
            .count();
        Some((start, start + count.saturating_sub(1)))
    }

    /// Delete the group with `group_id` when no tab belongs to it any more.
    fn prune_empty_group(&mut self, group_id: Option<TabGroupId>) {
        if let Some(group_id) = group_id
            && !self.tabs.iter().any(|tab| tab.group_id == Some(group_id))
        {
            self.groups.retain(|group| group.id != group_id);
        }
    }

    /// Drop every group that no longer has any member tabs (used after bulk
    /// removals such as `close_other_tabs`).
    fn retain_live_groups(&mut self) {
        let tabs = &self.tabs;
        self.groups
            .retain(|group| tabs.iter().any(|tab| tab.group_id == Some(group.id)));
    }

    /// Pick a palette color not used by any live group, cycling through the
    /// palette once all colors are taken.
    fn next_group_color(&self) -> TabColor {
        TabColor::ALL
            .iter()
            .copied()
            .find(|color| !self.groups.iter().any(|group| group.color == *color))
            .unwrap_or_else(|| TabColor::ALL[self.groups.len() % TabColor::ALL.len()])
    }

    /// Simple in-place list reorder that keeps the same tab active and
    /// restores group contiguity if the move split any span.
    fn reorder_tab_in_place(&mut self, from: usize, to: usize) -> bool {
        if from == to {
            return false;
        }
        let active_id = self.active_tab().map(|tab| tab.id);
        if from < to {
            self.tabs[from..=to].rotate_left(1);
        } else {
            self.tabs[to..=from].rotate_right(1);
        }
        self.restore_active(active_id);
        self.normalize_groups();
        true
    }

    /// Re-select `active_id` after `tabs` changed order.
    fn restore_active(&mut self, active_id: Option<TabId>) {
        if let Some(active_id) = active_id
            && let Some(index) = self.tab_index(active_id)
        {
            self.active_index = index;
        }
    }

    /// Take the tab at `from`, assign it `new_group`, and re-insert it so it
    /// lands at final index `destination` — an index in the tab list *as it
    /// would be if the tab were already gone*, which is how the target group's
    /// span is measured once the tab leaves its current position. The
    /// currently active tab stays selected.
    fn regroup_tab(&mut self, from: usize, new_group: Option<TabGroupId>, destination: usize) {
        let active_id = self.active_tab().map(|tab| tab.id);
        let mut tab = self.tabs.remove(from);
        tab.group_id = new_group;
        let insert_at = destination.min(self.tabs.len());
        self.tabs.insert(insert_at, tab);
        self.restore_active(active_id);
        self.normalize_groups();
    }

    /// Slide a whole contiguous group span `start..=end` so that its last
    /// member ends up at final index `to`, preserving internal order and the
    /// currently active tab.
    fn move_group_span(&mut self, start: usize, end: usize, to: usize) {
        let active_id = self.active_tab().map(|tab| tab.id);
        let members: Vec<Tab> = self.tabs.drain(start..=end).collect();
        let len = members.len();
        let insert_at = if to < start {
            to.min(self.tabs.len())
        } else {
            // `to` is the final index of the span's last tab.
            (to + 1 - len).min(self.tabs.len())
        };
        for (offset, tab) in members.into_iter().enumerate() {
            self.tabs.insert(insert_at + offset, tab);
        }
        self.restore_active(active_id);
        self.normalize_groups();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{PtySize, SessionBackend, SessionEvent};
    use crate::terminal::state::GridSize;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    /// Shared hooks used by [`MockSession`] so tests can observe backend
    /// calls without spawning any PTY.
    #[derive(Default)]
    struct MockControl {
        close_calls: AtomicUsize,
        alive: AtomicBool,
        incoming: Mutex<VecDeque<SessionEvent>>,
    }

    impl MockControl {
        fn new() -> Arc<Self> {
            let ctrl = Arc::new(Self::default());
            ctrl.alive.store(true, Ordering::SeqCst);
            ctrl
        }

        fn push_event(&self, event: SessionEvent) {
            self.incoming.lock().unwrap().push_back(event);
        }

        fn close_calls(&self) -> usize {
            self.close_calls.load(Ordering::SeqCst)
        }
    }

    struct MockSession {
        control: Arc<MockControl>,
    }

    impl SessionBackend for MockSession {
        fn write(&self, _data: &[u8]) -> std::io::Result<()> {
            Ok(())
        }

        fn resize(&self, _size: PtySize) -> std::io::Result<()> {
            Ok(())
        }

        fn try_recv(&self) -> Option<SessionEvent> {
            self.control.incoming.lock().unwrap().pop_front()
        }

        fn is_alive(&self) -> bool {
            self.control.alive.load(Ordering::SeqCst)
        }

        fn close(&self) {
            self.control.alive.store(false, Ordering::SeqCst);
            self.control.close_calls.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn shell(id: &str) -> ShellProfile {
        ShellProfile {
            id: id.to_string(),
            name: format!("Shell {id}"),
            program: "mock-shell".to_string(),
            args: Vec::new(),
            cwd: None,
        }
    }

    fn mock_terminal(default_title: &str) -> (TerminalState, Arc<MockControl>) {
        let control = MockControl::new();
        let session = MockSession {
            control: Arc::clone(&control),
        };
        let state = TerminalState::new(default_title, GridSize::new(80, 24), Box::new(session));
        (state, control)
    }

    fn add_plain_tab(mgr: &mut TabManager, shell_id: &str) -> (TabId, Arc<MockControl>) {
        let (terminal, control) = mock_terminal(&format!("Title {shell_id}"));
        let id = mgr.add_tab(shell(shell_id), terminal);
        (id, control)
    }

    #[test]
    fn new_is_empty() {
        let mgr = TabManager::new();
        assert_eq!(mgr.len(), 0);
        assert!(mgr.is_empty());
        assert_eq!(mgr.active_index(), 0);
        assert!(mgr.tabs().is_empty());
        assert!(mgr.active_tab().is_none());
        assert!(mgr.active_pane().is_none());
    }

    #[test]
    fn default_matches_new() {
        let from_default = TabManager::default();
        assert!(from_default.is_empty());
        assert_eq!(from_default.active_index(), 0);
    }

    #[test]
    fn add_tab_assigns_unique_ids_and_selects_new_tab() {
        let mut mgr = TabManager::new();
        let (t1, _c1) = add_plain_tab(&mut mgr, "a");
        assert_eq!(mgr.len(), 1);
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(mgr.active_tab().unwrap().id, t1);

        let (t2, _c2) = add_plain_tab(&mut mgr, "b");
        let (t3, _c3) = add_plain_tab(&mut mgr, "c");

        assert_eq!(mgr.len(), 3);
        assert_eq!(mgr.active_index(), 2);
        assert_eq!(mgr.active_tab().unwrap().id, t3);

        let tab_ids: Vec<TabId> = mgr.tabs().iter().map(|t| t.id).collect();
        assert_eq!(tab_ids, vec![t1, t2, t3]);

        // Pane ids are unique and every tab's root is a leaf for that pane.
        let mut pane_ids: Vec<PaneId> = mgr.tabs().iter().map(|t| t.active_pane).collect();
        pane_ids.sort_by_key(|p| p.0);
        pane_ids.dedup();
        assert_eq!(pane_ids.len(), 3);
        for tab in mgr.tabs() {
            assert!(matches!(tab.root, PaneNode::Leaf(p) if p == tab.active_pane));
            assert_eq!(tab.root.pane_ids(), vec![tab.active_pane]);
            assert!(mgr.pane(tab.active_pane).is_some());
        }
    }

    #[test]
    fn select_tab_by_id_index_and_unknown() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");

        assert!(mgr.select_tab(t1));
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(mgr.active_tab().unwrap().id, t1);

        assert!(mgr.select_tab(t2));
        assert_eq!(mgr.active_index(), 1);
        assert_eq!(mgr.active_tab().unwrap().id, t2);
        assert_eq!(mgr.active_pane().unwrap().id, mgr.tabs()[1].active_pane);

        assert!(mgr.select_index(2));
        assert_eq!(mgr.active_index(), 2);
        assert_eq!(mgr.active_tab().unwrap().id, t3);

        // Out-of-range index and unknown id are rejected without changing state.
        assert!(!mgr.select_index(3));
        assert_eq!(mgr.active_index(), 2);
        assert!(!mgr.select_tab(TabId(999)));
        assert_eq!(mgr.active_index(), 2);
    }

    #[test]
    fn select_next_and_prev_wrap_around() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        // add_tab leaves the newest tab (index 2) selected.
        assert_eq!(mgr.active_index(), 2);

        mgr.select_next();
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(mgr.active_tab().unwrap().id, t1);

        mgr.select_next();
        assert_eq!(mgr.active_index(), 1);
        mgr.select_next();
        assert_eq!(mgr.active_index(), 2);
        assert_eq!(mgr.active_tab().unwrap().id, t3);

        mgr.select_prev();
        assert_eq!(mgr.active_index(), 1);
        assert_eq!(mgr.active_tab().unwrap().id, t2);

        // Two prevs from index 1 wraps through 0 to the last tab.
        mgr.select_prev();
        assert_eq!(mgr.active_index(), 0);
        mgr.select_prev();
        assert_eq!(mgr.active_index(), 2);
        assert_eq!(mgr.active_tab().unwrap().id, t3);
    }

    #[test]
    fn select_next_and_prev_are_noops_when_empty() {
        let mut mgr = TabManager::new();
        mgr.select_next();
        mgr.select_prev();
        assert_eq!(mgr.active_index(), 0);
        assert!(mgr.is_empty());
    }

    #[test]
    fn select_next_and_prev_on_single_tab_stay_put() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        mgr.select_next();
        assert_eq!(mgr.active_index(), 0);
        mgr.select_prev();
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(mgr.active_tab().unwrap().id, t1);
    }

    #[test]
    fn close_tab_unknown_returns_false() {
        let mut mgr = TabManager::new();
        assert!(!mgr.close_tab(TabId(0)));
        add_plain_tab(&mut mgr, "a");
        assert!(!mgr.close_tab(TabId(42)));
        assert_eq!(mgr.len(), 1);
    }

    #[test]
    fn close_tab_closes_panes_and_updates_active_index() {
        let mut mgr = TabManager::new();
        let (t1, c1) = add_plain_tab(&mut mgr, "a");
        let (t2, c2) = add_plain_tab(&mut mgr, "b");
        let (t3, c3) = add_plain_tab(&mut mgr, "c");
        let (t4, c4) = add_plain_tab(&mut mgr, "d");
        // t4 is active (index 3).

        // Close first tab: an earlier tab than active, so active shifts down
        // and the same tab (t4) stays selected.
        assert!(mgr.close_tab(t1));
        assert_eq!(mgr.len(), 3);
        assert_eq!(mgr.active_index(), 2);
        assert_eq!(mgr.active_tab().unwrap().id, t4);
        assert_eq!(c1.close_calls(), 1);
        assert_eq!(c2.close_calls(), 0);

        // Close middle tab: earlier than active, still keeps t4 selected.
        assert!(mgr.close_tab(t2));
        assert_eq!(mgr.len(), 2);
        assert_eq!(mgr.active_index(), 1);
        assert_eq!(mgr.active_tab().unwrap().id, t4);
        assert_eq!(c2.close_calls(), 1);
        assert_eq!(c3.close_calls(), 0);
        assert_eq!(c4.close_calls(), 0);

        // Close the active (last) tab: clamps active to the new last tab.
        assert!(mgr.close_tab(t4));
        assert_eq!(mgr.len(), 1);
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(mgr.active_tab().unwrap().id, t3);
        assert_eq!(c4.close_calls(), 1);
        assert_eq!(c3.close_calls(), 0);

        // Closing the final tab leaves the manager empty with index 0.
        assert!(mgr.close_tab(t3));
        assert!(mgr.is_empty());
        assert_eq!(mgr.active_index(), 0);
        assert!(mgr.active_tab().is_none());
        assert_eq!(c3.close_calls(), 1);
    }

    #[test]
    fn close_tab_before_active_mid_list_keeps_same_active_tab() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        let (t4, _) = add_plain_tab(&mut mgr, "d");

        assert!(mgr.select_tab(t3));
        assert_eq!(mgr.active_index(), 2);

        assert!(mgr.close_tab(t2));
        assert_eq!(
            mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![t1, t3, t4]
        );
        assert_eq!(mgr.active_index(), 1);
        assert_eq!(mgr.active_tab().unwrap().id, t3);
    }

    #[test]
    fn close_active_tab_variants() {
        let mut mgr = TabManager::new();
        assert!(!mgr.close_active_tab());

        let (t1, c1) = add_plain_tab(&mut mgr, "a");
        let (t2, c2) = add_plain_tab(&mut mgr, "b");
        let (_t3, c3) = add_plain_tab(&mut mgr, "c");

        // Active is t3 (last). Closing it selects the new last tab (t2).
        assert!(mgr.close_active_tab());
        assert_eq!(mgr.len(), 2);
        assert_eq!(mgr.active_index(), 1);
        assert_eq!(mgr.active_tab().unwrap().id, t2);
        assert_eq!(c3.close_calls(), 1);

        // Select the first tab and close it: the tab that shifted into the
        // same index stays selected (t2).
        assert!(mgr.select_tab(t1));
        assert_eq!(mgr.active_index(), 0);
        assert!(mgr.close_active_tab());
        assert_eq!(mgr.len(), 1);
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(mgr.active_tab().unwrap().id, t2);
        assert_eq!(c1.close_calls(), 1);
        assert_eq!(c2.close_calls(), 0);

        // Closing the only remaining tab empties the manager.
        assert!(mgr.close_active_tab());
        assert!(mgr.is_empty());
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(c2.close_calls(), 1);
    }

    #[test]
    fn closed_panes_are_removed_from_map() {
        let mut mgr = TabManager::new();
        let (t1, c1) = add_plain_tab(&mut mgr, "a");
        let pane1 = mgr.tabs()[0].active_pane;
        let (t2, c2) = add_plain_tab(&mut mgr, "b");
        let pane2 = mgr.tabs()[1].active_pane;

        assert!(mgr.pane(pane1).is_some());
        assert!(mgr.pane(pane2).is_some());
        assert!(mgr.close_tab(t1));
        assert!(mgr.pane(pane1).is_none());
        assert!(mgr.pane_mut(pane1).is_none());
        assert!(mgr.pane(pane2).is_some());
        assert_eq!(mgr.active_pane().unwrap().id, pane2);
        assert!(mgr.close_tab(t2));
        assert!(mgr.pane(pane2).is_none());
        assert!(mgr.active_pane().is_none());
        assert_eq!(c1.close_calls(), 1);
        assert_eq!(c2.close_calls(), 1);
    }

    #[test]
    fn pane_and_active_pane_accessors() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let pane1 = mgr.tabs()[0].active_pane;
        let pane2 = mgr.tabs()[1].active_pane;

        assert_eq!(mgr.active_pane().unwrap().id, pane2);
        assert_eq!(mgr.pane(pane1).unwrap().target.display_name(), "Shell a");
        assert_eq!(mgr.pane(pane2).unwrap().target.display_name(), "Shell b");

        if let SessionTarget::Local(shell) = &mut mgr.pane_mut(pane1).unwrap().target {
            shell.name = "Renamed".to_string();
        }
        assert_eq!(mgr.pane(pane1).unwrap().target.display_name(), "Renamed");

        assert!(mgr.select_tab(t1));
        assert_eq!(mgr.active_pane().unwrap().id, pane1);
        assert!(mgr.active_pane_mut().is_some());
        assert!(mgr.select_tab(t2));
        assert_eq!(mgr.active_pane_mut().unwrap().id, pane2);
    }

    #[test]
    fn tab_title_prefers_custom_then_terminal_then_default() {
        let mut mgr = TabManager::new();
        let (terminal, _) = mock_terminal("my-shell");
        let t1 = mgr.add_tab(shell("a"), terminal);
        let (terminal, _) = mock_terminal("");
        let t2 = mgr.add_tab(shell("b"), terminal);
        assert!(mgr.select_tab(t1));

        // Default: terminal title.
        assert_eq!(mgr.tab_title(mgr.active_tab().unwrap()), "my-shell");

        // Custom title overrides terminal title.
        mgr.tab_mut_for_test(t1).custom_title = Some("Pinned".to_string());
        assert_eq!(mgr.tab_title(mgr.active_tab().unwrap()), "Pinned");

        // Empty custom title falls through to terminal title.
        mgr.tab_mut_for_test(t1).custom_title = Some(String::new());
        assert_eq!(mgr.tab_title(mgr.active_tab().unwrap()), "my-shell");

        // Empty terminal title falls back to "Terminal".
        assert!(mgr.select_tab(t2));
        assert_eq!(mgr.tab_title(mgr.active_tab().unwrap()), "Terminal");
        mgr.tab_mut_for_test(t2).custom_title = Some("Named".to_string());
        assert_eq!(mgr.tab_title(mgr.active_tab().unwrap()), "Named");
    }

    #[test]
    fn tab_is_alive_reflects_any_pane_liveness() {
        let mut mgr = TabManager::new();
        let (t1, c1) = add_plain_tab(&mut mgr, "a");
        let (t2, c2) = add_plain_tab(&mut mgr, "b");

        assert!(mgr.tab_is_alive(&mgr.tabs()[0]));
        assert!(mgr.tab_is_alive(&mgr.tabs()[1]));

        c1.push_event(SessionEvent::Exited(Some(0)));
        assert!(
            mgr.poll_all_sessions(),
            "exited event should be reported changed"
        );
        assert!(!mgr.tab_is_alive(&mgr.tabs()[0]));
        assert!(mgr.tab_is_alive(&mgr.tabs()[1]));

        // Closing a tab closes its pane's terminal too (alive becomes false).
        assert!(mgr.close_tab(t1));
        assert_eq!(c1.close_calls(), 1);
        assert_eq!(c2.close_calls(), 0);
        assert!(mgr.tab_is_alive(&mgr.tabs()[0]));
        assert_eq!(mgr.tabs()[0].id, t2);

        assert!(mgr.close_tab(t2));
        assert_eq!(c2.close_calls(), 1);
        assert!(mgr.is_empty());
    }

    #[test]
    fn poll_all_sessions_drains_background_tab_and_updates_osc_title() {
        let mut mgr = TabManager::new();
        let (t1, c1) = add_plain_tab(&mut mgr, "bg");
        let (_t2, c2) = add_plain_tab(&mut mgr, "fg");

        // t1 is a background tab (t2 is active). Push an OSC 0 title sequence
        // and some output into its session queue.
        c1.push_event(SessionEvent::Output(
            b"\x1b]0;Background Title\x07hello".to_vec(),
        ));
        // t2 is the foreground tab; its queue is empty.
        let _ = &c2;

        assert_eq!(mgr.tab_title(&mgr.tabs()[0]), "Title bg");
        let changed = mgr.poll_all_sessions();
        assert!(changed, "background output should mark the pane as changed");
        assert_eq!(mgr.tab_title(&mgr.tabs()[0]), "Background Title");

        // Subsequent poll with nothing new reports no change.
        assert!(!mgr.poll_all_sessions());

        // Selecting the background tab surfaces its updated title as active.
        assert!(mgr.select_tab(t1));
        assert_eq!(mgr.tab_title(mgr.active_tab().unwrap()), "Background Title");
    }

    #[test]
    fn poll_all_sessions_does_not_short_circuit() {
        let mut mgr = TabManager::new();
        let (_t1, c1) = add_plain_tab(&mut mgr, "a");
        let (_t2, c2) = add_plain_tab(&mut mgr, "b");

        // Both tabs get pending events; a short-circuiting implementation
        // would only drain the first one it visits.
        c1.push_event(SessionEvent::Output(b"\x1b]0;One\x07".to_vec()));
        c2.push_event(SessionEvent::Output(b"\x1b]0;Two\x07".to_vec()));

        assert!(mgr.poll_all_sessions());
        assert_eq!(mgr.tab_title(&mgr.tabs()[0]), "One");
        assert_eq!(mgr.tab_title(&mgr.tabs()[1]), "Two");

        // And with no events, nothing changed.
        assert!(!mgr.poll_all_sessions());
    }

    #[test]
    fn poll_all_sessions_returns_false_when_nothing_changed() {
        let mut mgr = TabManager::new();
        add_plain_tab(&mut mgr, "a");
        add_plain_tab(&mut mgr, "b");
        assert!(!mgr.poll_all_sessions());
    }

    #[test]
    fn replace_active_pane_terminal_closes_old_and_keeps_tab_id() {
        let mut mgr = TabManager::new();
        let (t1, c1) = add_plain_tab(&mut mgr, "old");
        let (t2, c2) = add_plain_tab(&mut mgr, "other");
        assert_eq!(mgr.len(), 2);
        let active_pane = mgr.tabs()[1].active_pane;

        let (new_terminal, new_ctrl) = mock_terminal("new-terminal");
        assert!(mgr.replace_active_pane_terminal(shell("new"), new_terminal));

        // Tab identity, ordering and active pane are preserved.
        assert_eq!(mgr.tabs()[0].id, t1);
        assert_eq!(mgr.tabs()[1].id, t2);
        assert_eq!(mgr.tabs()[1].active_pane, active_pane);
        assert_eq!(mgr.active_tab().unwrap().id, t2);
        assert_eq!(mgr.active_index(), 1);

        // Old backend was closed; the untouched tab's backend was not.
        assert_eq!(c2.close_calls(), 1);
        assert_eq!(c1.close_calls(), 0);

        // Pane now points at the new shell and terminal.
        let pane = mgr.pane(active_pane).unwrap();
        assert_eq!(pane.target.display_name(), "Shell new");
        assert_eq!(mgr.tab_title(&mgr.tabs()[1]), "new-terminal");
        assert_eq!(new_ctrl.close_calls(), 0);

        // The new terminal is live and reachable by polling.
        new_ctrl.push_event(SessionEvent::Output(b"\x1b]0;Fresh\x07".to_vec()));
        assert!(mgr.poll_all_sessions());
        assert_eq!(mgr.tab_title(&mgr.tabs()[1]), "Fresh");
    }

    #[test]
    fn replace_active_pane_terminal_without_tabs_returns_false() {
        let mut mgr = TabManager::new();
        let (terminal, _) = mock_terminal("orphan");
        assert!(!mgr.replace_active_pane_terminal(shell("x"), terminal));
    }

    #[test]
    fn close_all_closes_every_pane_and_empties_manager() {
        let mut mgr = TabManager::new();
        let (_t1, c1) = add_plain_tab(&mut mgr, "a");
        let (_t2, c2) = add_plain_tab(&mut mgr, "b");
        let (_t3, c3) = add_plain_tab(&mut mgr, "c");

        mgr.close_all();
        assert!(mgr.is_empty());
        assert_eq!(mgr.active_index(), 0);
        assert!(mgr.active_tab().is_none());
        assert!(mgr.active_pane().is_none());
        assert_eq!(c1.close_calls(), 1);
        assert_eq!(c2.close_calls(), 1);
        assert_eq!(c3.close_calls(), 1);

        // The manager is reusable after close_all.
        let (t_new, _c_new) = add_plain_tab(&mut mgr, "d");
        assert_eq!(mgr.len(), 1);
        assert_eq!(mgr.active_tab().unwrap().id, t_new);
    }

    #[test]
    fn pane_node_pane_ids_traverses_nested_splits_in_order() {
        let leaf_a = PaneNode::Leaf(PaneId(1));
        let leaf_b = PaneNode::Leaf(PaneId(2));
        let leaf_c = PaneNode::Leaf(PaneId(3));
        let leaf_d = PaneNode::Leaf(PaneId(4));

        // ((1 | 2) / (3 — 4)) nested split tree.
        let left = PaneNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(leaf_a),
            second: Box::new(leaf_b),
        };
        let right = PaneNode::Split {
            axis: SplitAxis::Vertical,
            ratio: 0.3,
            first: Box::new(leaf_c),
            second: Box::new(leaf_d),
        };
        let root = PaneNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.6,
            first: Box::new(left),
            second: Box::new(right),
        };

        assert_eq!(
            root.pane_ids(),
            vec![PaneId(1), PaneId(2), PaneId(3), PaneId(4)]
        );
        assert_eq!(PaneNode::Leaf(PaneId(7)).pane_ids(), vec![PaneId(7)]);
    }

    #[test]
    fn tab_is_alive_checks_every_pane_in_split_tree() {
        let mut mgr = TabManager::new();
        let (t1, _c1) = add_plain_tab(&mut mgr, "a");
        let (t2, c2) = add_plain_tab(&mut mgr, "b");
        let pane1 = mgr.tabs()[0].active_pane;

        // Register a second pane directly in the pane map via the test-only
        // factory and replace t1's single-leaf layout with a two-pane split.
        let extra_pane_id = PaneId(900);
        let (extra_term, extra_ctrl) = mock_terminal("extra");
        mgr.register_pane_for_test(Pane {
            id: extra_pane_id,
            target: SessionTarget::Local(shell("extra")),
            terminal: extra_term,
        });
        let split = PaneNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(PaneNode::Leaf(pane1)),
            second: Box::new(PaneNode::Leaf(extra_pane_id)),
        };
        {
            let tab = mgr.tab_mut_for_test(t1);
            tab.root = split;
            tab.active_pane = pane1;
        }
        assert_eq!(mgr.tabs()[0].root.pane_ids(), vec![pane1, extra_pane_id]);

        assert!(mgr.tab_is_alive(&mgr.tabs()[0]));
        // Kill the extra pane: the tab is still alive because pane1 lives.
        extra_ctrl.push_event(SessionEvent::Exited(Some(1)));
        assert!(mgr.poll_all_sessions());
        assert!(mgr.tab_is_alive(&mgr.tabs()[0]));

        // Closing t1 closes every pane in its tree, including the extra pane.
        assert!(mgr.close_tab(t1));
        assert_eq!(extra_ctrl.close_calls(), 1);
        // The non-split tab t2 is untouched.
        assert_eq!(c2.close_calls(), 0);
        assert_eq!(mgr.len(), 1);
        assert_eq!(mgr.active_tab().unwrap().id, t2);
    }

    #[test]
    fn close_other_tabs_keeps_target_and_closes_rest() {
        let mut mgr = TabManager::new();
        let (t1, c1) = add_plain_tab(&mut mgr, "a");
        let (t2, c2) = add_plain_tab(&mut mgr, "b");
        let (t3, c3) = add_plain_tab(&mut mgr, "c");
        let p1 = mgr.tabs()[0].active_pane;
        let p2 = mgr.tabs()[1].active_pane;
        let p3 = mgr.tabs()[2].active_pane;

        // Unknown tab id is a no-op.
        assert!(mgr.close_other_tabs(TabId(999)).is_empty());
        assert_eq!(mgr.len(), 3);

        // Close others keeping the middle tab (t2).
        let closed = mgr.close_other_tabs(t2);
        assert_eq!(closed, vec![p1, p3]);
        assert_eq!(mgr.len(), 1);
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(mgr.active_tab().unwrap().id, t2);
        assert!(mgr.pane(p1).is_none());
        assert!(mgr.pane(p2).is_some());
        assert!(mgr.pane(p3).is_none());
        assert_eq!(c1.close_calls(), 1);
        assert_eq!(c2.close_calls(), 0);
        assert_eq!(c3.close_calls(), 1);

        // Calling again when only one tab remains is a no-op.
        assert!(mgr.close_other_tabs(t2).is_empty());
        assert_eq!(mgr.len(), 1);
        let _ = (t1, t3);
    }

    #[test]
    fn set_tab_title_and_color_update_tab_metadata() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");

        assert!(mgr.set_tab_title(t1, Some("  Prod Server  ".to_string())));
        assert_eq!(mgr.tab_title(&mgr.tabs()[0]), "Prod Server");

        // Whitespace-only or None restores automatic terminal title.
        assert!(mgr.set_tab_title(t1, Some("   ".to_string())));
        assert_eq!(mgr.tabs()[0].custom_title, None);
        assert_eq!(mgr.tab_title(&mgr.tabs()[0]), "Title a");

        // Color tag can be set and cleared.
        assert_eq!(mgr.tabs()[0].color, None);
        assert!(mgr.set_tab_color(t1, Some(TabColor::Green)));
        assert_eq!(mgr.tabs()[0].color, Some(TabColor::Green));
        assert!(mgr.set_tab_color(t1, None));
        assert_eq!(mgr.tabs()[0].color, None);

        // Unknown tab returns false.
        assert!(!mgr.set_tab_title(TabId(999), Some("X".to_string())));
        assert!(!mgr.set_tab_color(TabId(999), Some(TabColor::Red)));
    }

    #[test]
    fn move_tab_reorders_and_preserves_active_tab() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        assert!(mgr.select_tab(t2));
        assert_eq!(mgr.active_index(), 1);

        // Move first tab to the end: [t1, t2, t3] -> [t2, t3, t1], active stays t2 (index 0).
        assert!(mgr.move_tab(0, 2));
        let ids: Vec<TabId> = mgr.tabs().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![t2, t3, t1]);
        assert_eq!(mgr.active_tab().unwrap().id, t2);
        assert_eq!(mgr.active_index(), 0);

        // Move last tab to index 0: [t2, t3, t1] -> [t1, t2, t3], active stays t2 (index 1).
        assert!(mgr.move_tab(2, 0));
        let ids: Vec<TabId> = mgr.tabs().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![t1, t2, t3]);
        assert_eq!(mgr.active_tab().unwrap().id, t2);
        assert_eq!(mgr.active_index(), 1);

        // No-op and out-of-bounds calls return false without mutating order.
        assert!(!mgr.move_tab(1, 1));
        assert!(!mgr.move_tab(0, 3));
        assert!(!mgr.move_tab(3, 0));
    }

    #[test]
    fn detach_and_attach_transfer_live_tab_metadata_and_sessions() {
        let mut src = TabManager::new();
        let (t1, c1) = add_plain_tab(&mut src, "a");
        // Single tab cannot be detached.
        assert!(src.detach_tab(t1).is_none());
        assert_eq!(src.len(), 1);

        let (t2, c2) = add_plain_tab(&mut src, "b");
        let (t3, c3) = add_plain_tab(&mut src, "c");
        assert!(src.set_tab_title(t2, Some("Prod API".to_string())));
        assert!(src.set_tab_color(t2, Some(TabColor::Orange)));
        // Active is t3 (index 2). Detaching earlier tab t2 keeps t3 active at index 1.
        let orig_p2 = src.tabs()[1].active_pane;
        let detached = src.detach_tab(t2).expect("detach middle tab");
        assert_eq!(src.len(), 2);
        assert_eq!(src.active_index(), 1);
        assert_eq!(src.active_tab().unwrap().id, t3);
        assert!(src.pane(orig_p2).is_none());
        // Live session must NOT have been closed.
        assert_eq!(c1.close_calls(), 0);
        assert_eq!(c2.close_calls(), 0);
        assert_eq!(c3.close_calls(), 0);

        // Attach into a destination TabManager that already has a tab so ID remapping is exercised.
        let mut dst = TabManager::new();
        let (existing, _) = add_plain_tab(&mut dst, "existing");
        let (new_id, remap) = dst.attach_tab(detached);
        assert_ne!(new_id, existing);
        assert_eq!(dst.len(), 2);
        assert_eq!(dst.active_index(), 1);
        assert_eq!(dst.active_tab().unwrap().id, new_id);
        assert_eq!(remap.len(), 1);
        assert_eq!(remap[0].0, orig_p2);
        let new_p2 = remap[0].1;
        assert_eq!(dst.active_pane().unwrap().id, new_p2);
        assert_eq!(dst.tab_title(dst.active_tab().unwrap()), "Prod API");
        assert_eq!(dst.active_tab().unwrap().color, Some(TabColor::Orange));

        // Detached session continues receiving live output in the destination manager.
        c2.push_event(SessionEvent::Output(b"hello-from-new-window\r\n".to_vec()));
        assert!(dst.poll_all_sessions());
        assert!(dst.active_pane().unwrap().terminal.is_alive());

        // Closing source manager does not close the detached tab's session.
        src.close_all();
        assert_eq!(c1.close_calls(), 1);
        assert_eq!(c3.close_calls(), 1);
        assert_eq!(c2.close_calls(), 0);

        // Closing destination manager closes the detached tab's session.
        dst.close_all();
        assert_eq!(c2.close_calls(), 1);
    }

    #[test]
    fn detach_and_attach_preserves_multi_pane_split_tree_and_remaps_all_ids() {
        let mut src = TabManager::new();
        let (t1, _c1) = add_plain_tab(&mut src, "a");
        let (_t2, _c2) = add_plain_tab(&mut src, "b");
        let p1 = src.tabs()[0].active_pane;

        let extra_id = PaneId(77);
        let (extra_term, extra_ctrl) = mock_terminal("split-right");
        src.register_pane_for_test(Pane {
            id: extra_id,
            target: SessionTarget::Local(shell("split")),
            terminal: extra_term,
        });
        {
            let tab = src.tab_mut_for_test(t1);
            tab.root = PaneNode::Split {
                axis: SplitAxis::Horizontal,
                ratio: 0.5,
                first: Box::new(PaneNode::Leaf(p1)),
                second: Box::new(PaneNode::Leaf(extra_id)),
            };
            tab.active_pane = extra_id;
        }

        let detached = src.detach_tab(t1).expect("detach split tab");
        assert!(src.pane(p1).is_none());
        assert!(src.pane(extra_id).is_none());
        assert_eq!(extra_ctrl.close_calls(), 0);

        let mut dst = TabManager::new();
        let (_new_tab, remap) = dst.attach_tab(detached);
        assert_eq!(remap.len(), 2);
        let new_ids: Vec<PaneId> = remap.iter().map(|&(_, new)| new).collect();
        let tab = dst.active_tab().unwrap();
        assert_eq!(tab.root.pane_ids(), new_ids);
        assert_eq!(tab.active_pane, remap[1].1);
        for pid in new_ids {
            assert!(dst.pane(pid).is_some());
        }
        dst.close_all();
        assert_eq!(extra_ctrl.close_calls(), 1);
    }

    #[test]
    fn detach_tab_allow_empty_and_attach_tab_at_insert_at_exact_slot() {
        let mut src = TabManager::new();
        let (sole, c_sole) = add_plain_tab(&mut src, "sole");
        assert!(src.set_tab_title(sole, Some("Detached Sole".to_string())));
        assert!(src.set_tab_color(sole, Some(TabColor::Purple)));

        // Regular detach_tab refuses on single tab, while detach_tab_allow_empty succeeds.
        assert!(src.detach_tab(sole).is_none());
        let detached = src
            .detach_tab_allow_empty(sole)
            .expect("detach sole tab for merge");
        assert!(src.is_empty());
        assert_eq!(src.active_index(), 0);
        assert_eq!(c_sole.close_calls(), 0);

        let mut dst = TabManager::new();
        let (d1, _) = add_plain_tab(&mut dst, "d1");
        let (d2, _) = add_plain_tab(&mut dst, "d2");

        // Insert right between d1 and d2 (index 1).
        let (merged_id, remap) = dst.attach_tab_at(detached, 1);
        assert_eq!(remap.len(), 1);
        let ids: Vec<TabId> = dst.tabs().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![d1, merged_id, d2]);
        assert_eq!(dst.active_index(), 1);
        assert_eq!(dst.active_tab().unwrap().id, merged_id);
        assert_eq!(dst.tab_title(dst.active_tab().unwrap()), "Detached Sole");
        assert_eq!(dst.active_tab().unwrap().color, Some(TabColor::Purple));

        // Closing empty source does not affect the merged live session.
        src.close_all();
        assert_eq!(c_sole.close_calls(), 0);

        // Out-of-range insert_index clamps cleanly to end.
        let mut src2 = TabManager::new();
        let (extra, _) = add_plain_tab(&mut src2, "extra");
        let detached2 = src2.detach_tab_allow_empty(extra).unwrap();
        let (end_id, _) = dst.attach_tab_at(detached2, 99);
        assert_eq!(dst.tabs().last().unwrap().id, end_id);
        assert_eq!(dst.active_index(), 3);
    }

    /// Asserts the structural invariants every group operation must preserve:
    /// each group exists exactly once, has at least one member, every member of
    /// a group forms one contiguous run in `tabs`, and every `group_id` on a
    /// tab refers to a live group.
    fn assert_group_invariants(mgr: &TabManager) {
        let mut seen = Vec::new();
        for group in mgr.groups() {
            assert!(
                !seen.contains(&group.id),
                "group id {:?} appears twice",
                group.id
            );
            seen.push(group.id);
            let indices: Vec<usize> = mgr
                .tabs()
                .iter()
                .enumerate()
                .filter(|(_, tab)| tab.group_id == Some(group.id))
                .map(|(i, _)| i)
                .collect();
            assert!(
                !indices.is_empty(),
                "group {:?} has no members but is still alive",
                group.id
            );
            let contiguous = indices.windows(2).all(|w| w[1] == w[0] + 1);
            assert!(
                contiguous,
                "group {:?} is not contiguous: indices {:?}",
                group.id, indices
            );
            assert_eq!(
                mgr.group_tab_count(group.id),
                indices.len(),
                "group_tab_count must match member count"
            );
            assert_eq!(mgr.group_tabs(group.id).len(), indices.len());
        }
        for tab in mgr.tabs() {
            if let Some(group_id) = tab.group_id {
                assert!(
                    mgr.group(group_id).is_some(),
                    "tab {:?} references dead group {:?}",
                    tab.id,
                    group_id
                );
            }
        }
        if !mgr.is_empty() {
            assert!(mgr.active_index() < mgr.len());
            assert!(mgr.active_tab().is_some());
        } else {
            assert_eq!(mgr.active_index(), 0);
        }
    }

    fn tab_ids(mgr: &TabManager) -> Vec<TabId> {
        mgr.tabs().iter().map(|t| t.id).collect()
    }

    fn group_of(mgr: &TabManager, id: TabId) -> Option<TabGroupId> {
        mgr.tab(id).unwrap().group_id
    }

    #[test]
    fn group_ids_are_never_reused_after_deletion() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let g1 = mgr.create_group_with_tab(t1, "G1", None).unwrap();
        assert!(mgr.ungroup(g1));
        let g2 = mgr.create_group_with_tab(t1, "G2", None).unwrap();
        assert_ne!(g1, g2, "ids must not be recycled after ungroup");
        assert!(mgr.close_group(g2).len() == 1);
        let g3 = mgr.create_group_with_tab(t2, "G3", None).unwrap();
        assert_ne!(g3, g1);
        assert_ne!(g3, g2);
        assert_group_invariants(&mgr);
    }

    #[test]
    fn group_types_default_and_create_group_with_tab() {
        let mut mgr = TabManager::new();
        let (t1, _c1) = add_plain_tab(&mut mgr, "a");
        assert_eq!(group_of(&mgr, t1), None);
        assert!(mgr.groups().is_empty());
        assert!(mgr.group_tab_count(TabGroupId(0)) == 0);
        assert!(mgr.group(TabGroupId(0)).is_none());

        let g1 = mgr
            .create_group_with_tab(t1, "Work", Some(TabColor::Blue))
            .expect("group created");
        assert_eq!(mgr.groups().len(), 1);
        let group = mgr.group(g1).expect("group exists");
        assert_eq!(group.id, g1);
        assert_eq!(group.name, "Work");
        assert_eq!(group.color, TabColor::Blue);
        assert!(!group.collapsed);
        assert_eq!(group_of(&mgr, t1), Some(g1));
        assert_eq!(mgr.group_tab_count(g1), 1);
        assert_eq!(mgr.active_tab().unwrap().id, t1);
        assert_group_invariants(&mgr);

        // Default color auto-picks an unused palette color, never repeating.
        let (t2, _c2) = add_plain_tab(&mut mgr, "b");
        let (t3, _c3) = add_plain_tab(&mut mgr, "c");
        let g2 = mgr.create_group_with_tab(t2, "Play", None).unwrap();
        let g3 = mgr.create_group_with_tab(t3, "Other", None).unwrap();
        let colors = [
            mgr.group(g1).unwrap().color,
            mgr.group(g2).unwrap().color,
            mgr.group(g3).unwrap().color,
        ];
        assert_ne!(colors[0], colors[1]);
        assert_ne!(colors[0], colors[2]);
        assert_ne!(colors[1], colors[2]);
        assert_group_invariants(&mgr);

        // Unknown tab yields None and leaves state untouched.
        assert!(
            mgr.create_group_with_tab(TabId(999), "Nope", None)
                .is_none()
        );
        assert_eq!(mgr.groups().len(), 3);
        assert_group_invariants(&mgr);
    }

    #[test]
    fn group_default_colors_cycle_when_palette_exhausted() {
        let mut mgr = TabManager::new();
        let mut ids = Vec::new();
        for i in 0..10 {
            let (t, _c) = add_plain_tab(&mut mgr, &format!("t{i}"));
            ids.push(mgr.create_group_with_tab(t, format!("G{i}"), None).unwrap());
        }
        let colors: Vec<TabColor> = ids.iter().map(|g| mgr.group(*g).unwrap().color).collect();
        // First eight are all distinct.
        for i in 0..8 {
            for j in (i + 1)..8 {
                assert_ne!(colors[i], colors[j], "colors {i} and {j} repeated");
            }
        }
        // Nine and ten wrap back around to the palette start.
        assert_eq!(colors[8], colors[0]);
        assert_eq!(colors[9], colors[1]);
        assert_group_invariants(&mgr);
    }

    #[test]
    fn rename_and_recolor_group() {
        let mut mgr = TabManager::new();
        let (t1, _c) = add_plain_tab(&mut mgr, "a");
        let g = mgr
            .create_group_with_tab(t1, "Old", Some(TabColor::Green))
            .unwrap();
        assert!(mgr.rename_group(g, "Renamed"));
        assert_eq!(mgr.group(g).unwrap().name, "Renamed");
        assert!(mgr.set_group_color(g, TabColor::Pink));
        assert_eq!(mgr.group(g).unwrap().color, TabColor::Pink);
        // Unknown group rejected.
        assert!(!mgr.rename_group(TabGroupId(999), "X"));
        assert!(!mgr.set_group_color(TabGroupId(999), TabColor::Red));
        assert_group_invariants(&mgr);
    }

    #[test]
    fn collapse_and_expand_toggle_group() {
        let mut mgr = TabManager::new();
        let (t1, _c1) = add_plain_tab(&mut mgr, "a");
        let (t2, _c2) = add_plain_tab(&mut mgr, "b");
        let (t3, _c3) = add_plain_tab(&mut mgr, "c");
        let g = mgr
            .create_group_with_tab(t1, "G", Some(TabColor::Red))
            .unwrap();
        // Expand to two members: [t1*, t2] then t3.
        assert!(mgr.add_tab_to_group(t2, g));
        // Active is now t2 (add_tab_to_group keeps active tab); select t3.
        assert!(mgr.select_tab(t3));
        assert_group_invariants(&mgr);

        assert_eq!(mgr.toggle_group_collapsed(g), Some(true));
        assert!(mgr.group(g).unwrap().collapsed);
        // Active tab t3 is outside the group and stays valid/active.
        assert_eq!(mgr.active_tab().unwrap().id, t3);
        assert_eq!(mgr.active_index(), 2);
        assert!(!mgr.tab_is_hidden(mgr.tab(t3).unwrap()));
        assert!(mgr.tab_is_hidden(mgr.tab(t1).unwrap()));
        assert_eq!(mgr.toggle_group_collapsed(g), Some(false));
        assert!(!mgr.group(g).unwrap().collapsed);

        // Collapse while an in-group tab is active: it stays the active tab,
        // and Edge-style collapse hides ALL members of the collapsed group
        // (including the active tab) from the tab strip/rail while keeping the
        // active terminal viewport intact.
        assert!(mgr.select_tab(t2));
        assert!(mgr.set_group_collapsed(g, true));
        assert!(mgr.group(g).unwrap().collapsed);
        assert_eq!(mgr.active_tab().unwrap().id, t2);
        assert!(mgr.tab_is_hidden(mgr.active_tab().unwrap()));
        assert!(mgr.tab_is_hidden(mgr.tab(t1).unwrap()));
        assert!(!mgr.tab_is_hidden(mgr.tab(t3).unwrap()));
        // Active index remains valid after any later tab list change.
        assert_eq!(mgr.active_index(), 1);

        assert!(mgr.set_group_collapsed(g, false));
        assert!(!mgr.group(g).unwrap().collapsed);
        assert_eq!(mgr.toggle_group_collapsed(TabGroupId(77)), None);
        assert!(!mgr.set_group_collapsed(TabGroupId(77), true));
        assert_group_invariants(&mgr);
    }

    #[test]
    fn collapsed_group_hides_all_members_including_active_and_preserves_active_pane() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let g = mgr
            .create_group_with_tab(t1, "Solo", Some(TabColor::Cyan))
            .unwrap();
        assert!(mgr.add_tab_to_group(t2, g));
        assert!(mgr.select_tab(t1));
        let active_pane_before = mgr.active_pane().unwrap().id;

        // Collapsing hides every member tab (even when ALL tabs are in this collapsed group),
        // without switching away from the active tab or invalidating its terminal pane.
        assert_eq!(mgr.toggle_group_collapsed(g), Some(true));
        assert!(mgr.tab_is_hidden(mgr.tab(t1).unwrap()));
        assert!(mgr.tab_is_hidden(mgr.tab(t2).unwrap()));
        assert_eq!(mgr.active_tab().unwrap().id, t1);
        assert_eq!(mgr.active_pane().unwrap().id, active_pane_before);

        // Expanding restores visibility for all members while keeping t1 active.
        assert_eq!(mgr.toggle_group_collapsed(g), Some(false));
        assert!(!mgr.tab_is_hidden(mgr.tab(t1).unwrap()));
        assert!(!mgr.tab_is_hidden(mgr.tab(t2).unwrap()));
        assert_eq!(mgr.active_tab().unwrap().id, t1);
        assert_group_invariants(&mgr);
    }

    #[test]
    fn add_tab_to_group_moves_tab_into_contiguous_span() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        let (t4, _) = add_plain_tab(&mut mgr, "d");

        // Group {t1, t3}: adding t3 moves it directly after t1 -> [t1, t3, t2, t4].
        let g = mgr
            .create_group_with_tab(t1, "G", Some(TabColor::Blue))
            .unwrap();
        // Creating the group focuses its tab; re-focus t4 to prove add preserves it.
        assert!(mgr.select_tab(t4));
        assert!(mgr.add_tab_to_group(t3, g));
        assert_eq!(group_of(&mgr, t3), Some(g));
        assert_eq!(tab_ids(&mgr), vec![t1, t3, t2, t4]);
        assert_eq!(mgr.active_tab().unwrap().id, t4, "active tab preserved");
        assert_group_invariants(&mgr);

        // Adding an already-present tab is a no-op.
        assert!(!mgr.add_tab_to_group(t1, g));
        assert!(!mgr.add_tab_to_group(TabId(999), g));
        assert!(!mgr.add_tab_to_group(t2, TabGroupId(999)));

        // Add t4 (at the end) -> appended -> [t1, t3, t4, t2].
        assert!(mgr.add_tab_to_group(t4, g));
        assert_eq!(tab_ids(&mgr), vec![t1, t3, t4, t2]);
        assert_group_invariants(&mgr);

        // Adding expands a collapsed group so the new tab is visible.
        assert!(mgr.set_group_collapsed(g, true));
        let (t5, _) = add_plain_tab(&mut mgr, "e");
        assert!(mgr.add_tab_to_group(t5, g));
        assert!(!mgr.group(g).unwrap().collapsed);
        // G holds t1, t3, t4 and the newly added t5.
        assert_eq!(mgr.group_tab_count(g), 4);
        assert_group_invariants(&mgr);
    }

    #[test]
    fn add_tab_to_group_from_another_group_preserves_both_spans() {
        let mut mgr = TabManager::new();
        let ids: Vec<TabId> = (0..6)
            .map(|i| add_plain_tab(&mut mgr, &format!("t{i}")).0)
            .collect();
        let g1 = mgr.create_group_with_tab(ids[0], "G1", None).unwrap();
        assert!(mgr.add_tab_to_group(ids[1], g1));
        let g2 = mgr.create_group_with_tab(ids[3], "G2", None).unwrap();
        assert!(mgr.add_tab_to_group(ids[4], g2));
        // Now: G1 = [ids0, ids1], ids2, G2 = [ids3, ids4], ids5.
        assert_group_invariants(&mgr);

        // Move ids1 from G1 into G2: G1 shrinks to [ids0]; removing ids1 at
        // index 1 shifts G2's span down to [2, 3], so ids1 lands just after
        // it at index 4 -> [ids0, ids2, ids3, ids4, ids1, ids5].
        assert!(mgr.add_tab_to_group(ids[1], g2));
        assert_eq!(group_of(&mgr, ids[1]), Some(g2));
        assert_eq!(mgr.group_tab_count(g1), 1);
        assert_eq!(mgr.group_tab_count(g2), 3);
        assert_eq!(
            tab_ids(&mgr),
            vec![ids[0], ids[2], ids[3], ids[4], ids[1], ids[5]]
        );
        assert_group_invariants(&mgr);

        // Dissolve G1 by moving its last member into G2: G1 is auto-deleted.
        assert!(mgr.add_tab_to_group(ids[0], g2));
        assert!(mgr.group(g1).is_none(), "empty group must be auto-deleted");
        assert_eq!(mgr.group_tab_count(g2), 4);
        assert_group_invariants(&mgr);
    }

    #[test]
    fn remove_tab_from_group_keeps_contiguous_and_auto_deletes_empty_group() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        let (t4, _) = add_plain_tab(&mut mgr, "d");
        let (t5, _) = add_plain_tab(&mut mgr, "e");
        let g = mgr
            .create_group_with_tab(t1, "G", Some(TabColor::Purple))
            .unwrap();
        assert!(mgr.add_tab_to_group(t2, g));
        assert!(mgr.add_tab_to_group(t3, g));
        assert!(mgr.add_tab_to_group(t4, g));
        assert_eq!(tab_ids(&mgr), vec![t1, t2, t3, t4, t5]);
        // Focus t5 (outside the group) so the reorders below are checked
        // against a preserved active tab.
        assert!(mgr.select_tab(t5));

        // Remove a middle tab (t2 at index 1 of span 0..=3): placed after the
        // remaining group, which stays contiguous as [t1, t3, t4].
        assert!(mgr.remove_tab_from_group(t2));
        assert_eq!(group_of(&mgr, t2), None);
        assert_eq!(tab_ids(&mgr), vec![t1, t3, t4, t2, t5]);
        assert_group_invariants(&mgr);
        // Unknown or already-ungrouped tabs return false.
        assert!(!mgr.remove_tab_from_group(t2));
        assert!(!mgr.remove_tab_from_group(TabId(999)));

        // Remove the last member t4 (second half): placed after the group.
        assert!(mgr.remove_tab_from_group(t4));
        assert_eq!(group_of(&mgr, t4), None);
        // t4 sat after the span (0..=1), so it lands right after t3: [t1,t3,t4,t2,t5].
        assert_eq!(tab_ids(&mgr), vec![t1, t3, t4, t2, t5]);
        assert_group_invariants(&mgr);

        // Removing the remaining members deletes the empty group.
        assert!(mgr.remove_tab_from_group(t1));
        assert_eq!(mgr.group_tab_count(g), 1);
        assert!(mgr.remove_tab_from_group(t3));
        assert!(mgr.group(g).is_none(), "empty group must be deleted");
        assert_eq!(
            mgr.len(),
            5,
            "tabs are never closed by removal from a group"
        );
        assert_group_invariants(&mgr);
    }

    #[test]
    fn ungroup_clears_membership_without_closing_tabs() {
        let mut mgr = TabManager::new();
        let (t1, c1) = add_plain_tab(&mut mgr, "a");
        let (t2, c2) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        let g = mgr.create_group_with_tab(t1, "G", None).unwrap();
        assert!(mgr.add_tab_to_group(t2, g));
        let before = tab_ids(&mgr);

        assert!(mgr.ungroup(g));
        assert!(mgr.group(g).is_none());
        assert_eq!(tab_ids(&mgr), before, "order must be preserved");
        assert_eq!(group_of(&mgr, t1), None);
        assert_eq!(group_of(&mgr, t2), None);
        assert_eq!(group_of(&mgr, t3), None);
        assert_eq!(c1.close_calls(), 0);
        assert_eq!(c2.close_calls(), 0);
        assert!(!mgr.ungroup(g));
        assert_group_invariants(&mgr);
    }

    #[test]
    fn close_group_returns_tabs_closes_panes_and_updates_active() {
        let mut mgr = TabManager::new();
        let (t1, c1) = add_plain_tab(&mut mgr, "a");
        let (t2, c2) = add_plain_tab(&mut mgr, "b");
        let (t3, c3) = add_plain_tab(&mut mgr, "c");
        let (t4, c4) = add_plain_tab(&mut mgr, "d");
        let (t5, c5) = add_plain_tab(&mut mgr, "e");
        let g = mgr
            .create_group_with_tab(t2, "G", Some(TabColor::Orange))
            .unwrap();
        assert!(mgr.add_tab_to_group(t3, g));
        // Order: t1, t2(G), t3(G), t4, t5. Active currently t5.
        assert!(mgr.select_tab(t5));
        assert_group_invariants(&mgr);

        let closed = mgr.close_group(g);
        let closed_ids: Vec<TabId> = closed.iter().map(|t| t.id).collect();
        assert_eq!(closed_ids, vec![t2, t3]);
        assert!(mgr.group(g).is_none());
        assert_eq!(tab_ids(&mgr), vec![t1, t4, t5]);
        // Active t5 was after the group: same tab stays active at its new index.
        assert_eq!(mgr.active_tab().unwrap().id, t5);
        assert_eq!(mgr.active_index(), 2);
        assert_eq!(c1.close_calls(), 0);
        assert_eq!(c2.close_calls(), 1);
        assert_eq!(c3.close_calls(), 1);
        assert_eq!(c4.close_calls(), 0);
        assert_eq!(c5.close_calls(), 0);
        assert_group_invariants(&mgr);
        // Unknown group returns empty.
        assert!(mgr.close_group(g).is_empty());

        // Closing the group that contains the active tab moves active to the
        // tab now at the group's old index.
        let g2 = mgr.create_group_with_tab(t4, "G2", None).unwrap();
        // Creating G2 focuses t4, which is inside the group.
        assert_eq!(mgr.active_tab().unwrap().id, t4);
        let closed2 = mgr.close_group(g2);
        assert_eq!(closed2.iter().map(|t| t.id).collect::<Vec<_>>(), vec![t4]);
        // G2 sat at index 1; after removing it [t1, t5] remain and the tab now
        // at the group's old index (clamped to the new last tab) is active.
        assert_eq!(mgr.active_tab().unwrap().id, t5);
        assert_eq!(mgr.active_index(), 1);
        assert_eq!(c4.close_calls(), 1);
        assert_group_invariants(&mgr);

        // Closing a group that holds every remaining tab empties the manager.
        let g3 = mgr.create_group_with_tab(t1, "G3", None).unwrap();
        assert!(mgr.add_tab_to_group(t5, g3));
        let closed3 = mgr.close_group(g3);
        assert_eq!(
            closed3.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![t1, t5]
        );
        assert!(mgr.is_empty());
        assert_eq!(mgr.active_index(), 0);
        assert!(mgr.groups().is_empty());
        assert_eq!(c1.close_calls(), 1);
        assert_eq!(c5.close_calls(), 1);
    }

    #[test]
    fn closing_or_detaching_last_group_member_deletes_group() {
        let mut mgr = TabManager::new();
        let (t1, _c1) = add_plain_tab(&mut mgr, "a");
        let (t2, c2) = add_plain_tab(&mut mgr, "b");
        let (t3, _c3) = add_plain_tab(&mut mgr, "c");
        let g = mgr
            .create_group_with_tab(t1, "G", Some(TabColor::Red))
            .unwrap();
        assert!(mgr.add_tab_to_group(t2, g));
        // Order: t1(G), t2(G), t3.

        // Closing t1 leaves t2 in G; the group survives.
        assert!(mgr.close_tab(t1));
        assert!(mgr.group(g).is_some());
        assert_eq!(mgr.group_tab_count(g), 1);
        assert_group_invariants(&mgr);

        // Detaching the last member t2 deletes G and clears the group id on the
        // detached tab so it lands ungrouped in its target window.
        let detached = mgr.detach_tab(t2).expect("detach");
        assert!(mgr.group(g).is_none(), "group must be deleted on detach");
        assert_eq!(detached.tab.group_id, None);
        assert_eq!(c2.close_calls(), 0, "detach never closes the session");
        assert_eq!(tab_ids(&mgr), vec![t3]);
        assert_group_invariants(&mgr);

        // Attaching into another manager gives an ungrouped tab and no groups.
        let mut dst = TabManager::new();
        let (d1, _) = add_plain_tab(&mut dst, "dst");
        let (new_id, _) = dst.attach_tab(detached);
        assert_eq!(group_of(&dst, new_id), None);
        assert_eq!(group_of(&dst, d1), None);
        assert!(dst.groups().is_empty());
        assert_group_invariants(&dst);
    }

    #[test]
    fn detach_middle_member_of_group_keeps_rest_contiguous() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        let (t4, _) = add_plain_tab(&mut mgr, "d");
        let g = mgr.create_group_with_tab(t1, "G", None).unwrap();
        assert!(mgr.add_tab_to_group(t2, g));
        assert!(mgr.add_tab_to_group(t3, g));
        // Order: t1(G), t2(G), t3(G), t4.

        let detached = mgr.detach_tab(t2).expect("detach middle member");
        assert_eq!(detached.tab.group_id, None);
        assert_eq!(tab_ids(&mgr), vec![t1, t3, t4]);
        assert!(mgr.group(g).is_some());
        assert_eq!(mgr.group_tab_count(g), 2);
        assert_eq!(group_of(&mgr, t1), Some(g));
        assert_eq!(group_of(&mgr, t3), Some(g));
        assert_group_invariants(&mgr);

        // Detaching the sole remaining member clears group via allow_empty path.
        let _ = mgr.detach_tab_allow_empty(t1);
        let _ = mgr.detach_tab_allow_empty(t3);
        assert!(mgr.group(g).is_none());
        assert_group_invariants(&mgr);
    }

    #[test]
    fn close_other_tabs_and_close_all_prune_dead_groups() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        let g = mgr.create_group_with_tab(t1, "G", None).unwrap();
        assert!(mgr.add_tab_to_group(t2, g));
        // Keep t1 which is grouped: G survives with t1, t2 closed.
        let closed = mgr.close_other_tabs(t1);
        assert_eq!(closed.len(), 2);
        assert!(mgr.tab(t3).is_none(), "the third tab was closed and pruned");
        assert!(mgr.group(g).is_some());
        assert_eq!(mgr.group_tab_count(g), 1);
        assert_group_invariants(&mgr);

        let (t4, _) = add_plain_tab(&mut mgr, "d");
        let g2 = mgr.create_group_with_tab(t4, "G2", None).unwrap();
        // Keeping t1 closes t4 (only member of G2): G2 is pruned.
        let _ = mgr.close_other_tabs(t1);
        assert!(mgr.group(g2).is_none());
        assert!(mgr.group(g).is_some());
        assert_group_invariants(&mgr);

        mgr.close_all();
        assert!(mgr.groups().is_empty());
        assert_group_invariants(&mgr);
    }

    #[test]
    fn create_group_with_tab_on_grouped_tab_regroups_and_deletes_empty_old_group() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let g1 = mgr
            .create_group_with_tab(t1, "G1", Some(TabColor::Blue))
            .unwrap();
        assert!(mgr.add_tab_to_group(t2, g1));
        // Re-group t1 into a new group G2: G1 keeps t2.
        let g2 = mgr
            .create_group_with_tab(t1, "G2", Some(TabColor::Red))
            .unwrap();
        assert!(mgr.group(g1).is_some());
        assert_eq!(mgr.group_tab_count(g1), 1);
        assert_eq!(group_of(&mgr, t1), Some(g2));
        assert_eq!(group_of(&mgr, t2), Some(g1));
        assert_group_invariants(&mgr);

        // Re-group the lone member of G1: G1 is deleted as it becomes empty.
        let g3 = mgr
            .create_group_with_tab(t2, "G3", Some(TabColor::Green))
            .unwrap();
        assert!(mgr.group(g1).is_none());
        assert!(mgr.group(g3).is_some());
        assert_group_invariants(&mgr);
    }

    #[test]
    fn move_tab_keeps_groups_contiguous() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        let (t4, _) = add_plain_tab(&mut mgr, "d");
        let (t5, _) = add_plain_tab(&mut mgr, "e");
        let g = mgr.create_group_with_tab(t1, "G", None).unwrap();
        assert!(mgr.add_tab_to_group(t2, g));
        // Order: t1(G), t2(G), t3, t4, t5.
        assert!(mgr.select_tab(t4));

        // Dragging grouped t1 to index 4 moves the whole group to the end:
        // [t3, t4, t5, t1, t2], active stays t4.
        assert!(mgr.move_tab(0, 4));
        assert_eq!(tab_ids(&mgr), vec![t3, t4, t5, t1, t2]);
        assert_eq!(mgr.active_tab().unwrap().id, t4);
        assert_group_invariants(&mgr);

        // Moving an ungrouped tab (t3) to index 3 splits the visual order but
        // the grouped members remain contiguous around it? No: t3 lands before
        // t1 in the group span -> [t4, t5, t3, t1, t2]? Actually rotate left
        // moves t4,t5,t3 -> [t4, t5, t3, t1, t2] which places t3 before t1.
        assert!(mgr.move_tab(0, 2));
        assert_eq!(tab_ids(&mgr), vec![t4, t5, t3, t1, t2]);
        assert_group_invariants(&mgr);

        // Reordering within a group keeps membership and contiguity.
        assert!(mgr.move_tab(3, 4));
        assert_eq!(tab_ids(&mgr), vec![t4, t5, t3, t2, t1]);
        assert_group_invariants(&mgr);

        // Out of range and no-op still return false.
        assert!(!mgr.move_tab(0, 0));
        assert!(!mgr.move_tab(0, 9));
        assert_group_invariants(&mgr);
    }

    #[test]
    fn move_tab_to_slot_reorders_and_moves_group_as_unit() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        let (t4, _) = add_plain_tab(&mut mgr, "d");
        let g = mgr.create_group_with_tab(t2, "G", None).unwrap();
        assert!(mgr.add_tab_to_group(t3, g));
        // Order: t1, t2(G), t3(G), t4.
        assert!(mgr.select_tab(t4));

        // Ungrouped t1 -> slot 2: [t2, t3, t1, t4].
        assert!(mgr.move_tab_to_slot(t1, 2));
        assert_eq!(tab_ids(&mgr), vec![t2, t3, t1, t4]);
        assert_group_invariants(&mgr);

        // Grouped t2 to slot 3 (outside its span) carries the whole group so
        // its last member t3 lands at index 3: [t1, t4, t2, t3].
        assert!(mgr.move_tab_to_slot(t2, 3));
        assert_eq!(tab_ids(&mgr), vec![t1, t4, t2, t3]);
        assert_group_invariants(&mgr);
        assert_eq!(mgr.group_tab_count(g), 2);
        assert_eq!(mgr.active_tab().unwrap().id, t4, "active tab preserved");

        // Moving a grouped tab within its own span reorders members only.
        assert!(mgr.move_tab_to_slot(t2, 3));
        assert_eq!(tab_ids(&mgr), vec![t1, t4, t3, t2]);
        assert_group_invariants(&mgr);

        // Ungrouped t1 to slot 3: [t4, t3, t2, t1] - the group stays whole.
        assert!(mgr.move_tab_to_slot(t1, 3));
        assert_eq!(tab_ids(&mgr), vec![t4, t3, t2, t1]);
        assert_group_invariants(&mgr);

        // An ungrouped tab whose slot falls inside another group's span snaps
        // to the span's nearer edge so the group can never be split. Here G is
        // at 1..=2: after removing t4 the span is 0..=1, midpoint 1.
        // Slot 1 is the second half -> lands right after the group.
        assert!(mgr.move_tab_to_slot(t4, 1));
        assert_eq!(tab_ids(&mgr), vec![t3, t2, t4, t1]);
        assert_group_invariants(&mgr);
        // With [t3, t2, t4, t1] and the same span 0..=1, slot 0 is the first
        // half -> lands right before the group.
        assert!(mgr.move_tab_to_slot(t4, 0));
        assert_eq!(tab_ids(&mgr), vec![t4, t3, t2, t1]);
        assert_group_invariants(&mgr);

        // Slot beyond the end clamps: moving the last tab there is a no-op.
        let last = *tab_ids(&mgr).last().unwrap();
        assert!(!mgr.move_tab_to_slot(last, 99));
        assert!(!mgr.move_tab_to_slot(TabId(999), 0));
        assert_group_invariants(&mgr);
    }

    #[test]
    fn drag_tab_into_and_out_of_group() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        let (t4, _) = add_plain_tab(&mut mgr, "d");
        let (t5, _) = add_plain_tab(&mut mgr, "e");
        let g = mgr.create_group_with_tab(t2, "G", None).unwrap();
        assert!(mgr.add_tab_to_group(t3, g));

        // Drag t3 out of G onto an ungrouped strip slot: leaves group, moves.
        assert!(mgr.drag_tab(t3, 4, None));
        assert_eq!(group_of(&mgr, t3), None);
        assert_eq!(tab_ids(&mgr), vec![t1, t2, t4, t5, t3]);
        assert_group_invariants(&mgr);

        // Drag t1 into G (onto group slot) -> joins at the back of G.
        assert!(mgr.drag_tab(t1, 1, Some(g)));
        assert_eq!(group_of(&mgr, t1), Some(g));
        assert_eq!(mgr.group_tab_count(g), 2);
        assert_group_invariants(&mgr);

        // Drag t5 onto the group's first slot (prepend).
        let (start, _) = mgr.group_span(g).unwrap();
        assert!(mgr.drag_tab(t5, start, Some(g)));
        assert_eq!(group_of(&mgr, t5), Some(g));
        assert_eq!(mgr.group_tab_count(g), 3);
        assert_group_invariants(&mgr);

        // Dragging onto a collapsed group expands it.
        assert!(mgr.set_group_collapsed(g, true));
        assert!(mgr.drag_tab(t4, 0, Some(g)));
        assert!(!mgr.group(g).unwrap().collapsed);
        assert_eq!(group_of(&mgr, t4), Some(g));
        assert_group_invariants(&mgr);

        // Unknown ids are rejected.
        assert!(!mgr.drag_tab(TabId(999), 0, None));
        assert!(!mgr.drag_tab(t4, 0, Some(TabGroupId(999))));
    }

    #[test]
    fn drag_tab_joins_group_at_exact_interior_slot_and_cross_window_attach_joins_interior_group() {
        let mut mgr = TabManager::new();
        let (u0, _) = add_plain_tab(&mut mgr, "u0");
        let (g0, _) = add_plain_tab(&mut mgr, "g0");
        let (g1, _) = add_plain_tab(&mut mgr, "g1");
        let (g2, _) = add_plain_tab(&mut mgr, "g2");
        let (u1, _) = add_plain_tab(&mut mgr, "u1");
        let g = mgr
            .create_group_with_tab(g0, "Work", Some(TabColor::Green))
            .unwrap();
        assert!(mgr.add_tab_to_group(g1, g));
        assert!(mgr.add_tab_to_group(g2, g));
        // Order: [u0, g0(G), g1(G), g2(G), u1]

        // Dragging u0 (before G) into post-removal slot 1 (between g0 and g1) joins at index 1.
        assert!(mgr.drag_tab(u0, 1, Some(g)));
        assert_eq!(tab_ids(&mgr), vec![g0, u0, g1, g2, u1]);
        assert_eq!(group_of(&mgr, u0), Some(g));
        assert_group_invariants(&mgr);

        // Dragging u1 (after G) into slot 3 (between g1 and g2) joins at index 3.
        assert!(mgr.drag_tab(u1, 3, Some(g)));
        assert_eq!(tab_ids(&mgr), vec![g0, u0, g1, u1, g2]);
        assert_eq!(group_of(&mgr, u1), Some(g));
        assert_group_invariants(&mgr);

        // Dragging g1 out to slot 0 (outside G) leaves G without splitting remaining members.
        assert!(mgr.drag_tab(g1, 0, None));
        assert_eq!(tab_ids(&mgr), vec![g1, g0, u0, u1, g2]);
        assert_eq!(group_of(&mgr, g1), None);
        assert_group_invariants(&mgr);

        // Cross-window attach_tab_at strictly inside G's span (between g0 and u0) joins G at that slot.
        let mut other = TabManager::new();
        let (ext_in, _) = add_plain_tab(&mut other, "ext-in");
        let (ext_edge, _) = add_plain_tab(&mut other, "ext-edge");
        let d_in = other.detach_tab_allow_empty(ext_in).unwrap();
        let (new_in, _) = mgr.attach_tab_at(d_in, 2);
        assert_eq!(group_of(&mgr, new_in), Some(g));
        assert_eq!(tab_ids(&mgr), vec![g1, g0, new_in, u0, u1, g2]);
        assert_group_invariants(&mgr);

        // Cross-window attach_tab_at at G's boundary (between ungrouped g1 and grouped g0) stays ungrouped.
        let d_edge = other.detach_tab_allow_empty(ext_edge).unwrap();
        let (new_edge, _) = mgr.attach_tab_at(d_edge, 1);
        assert_eq!(group_of(&mgr, new_edge), None);
        assert_eq!(tab_ids(&mgr), vec![g1, new_edge, g0, new_in, u0, u1, g2]);
        assert_group_invariants(&mgr);
    }

    #[test]
    fn normalize_groups_preserves_active_tab_when_pulling_stragglers() {
        let mut mgr = TabManager::new();
        let (g0, _) = add_plain_tab(&mut mgr, "g0");
        let (g1, _) = add_plain_tab(&mut mgr, "g1");
        let (u0, _) = add_plain_tab(&mut mgr, "u0");
        let (u1, _) = add_plain_tab(&mut mgr, "u1");
        let g = mgr.create_group_with_tab(g0, "G", None).unwrap();
        assert!(mgr.add_tab_to_group(g1, g));
        // Order: [g0(G), g1(G), u0, u1]. Select u0, then move u0 into index 1 (splitting G)
        // via `move_tab` so `normalize_groups()` pulls g1 back beside g0 and shifts u0.
        assert!(mgr.select_tab(u0));
        assert!(mgr.move_tab(2, 1));
        assert_eq!(tab_ids(&mgr), vec![g0, g1, u0, u1]);
        assert_eq!(
            mgr.active_tab().unwrap().id,
            u0,
            "normalize_groups must keep u0 active even after shifting it past g1"
        );
        assert_group_invariants(&mgr);

        // Also test direct non-contiguous state with active tab on the straggler itself.
        let g1_tab = mgr.tabs.remove(1);
        mgr.tabs.insert(2, g1_tab); // [g0(G), u0, g1(G), u1]
        assert!(mgr.select_tab(u0));
        mgr.normalize_groups();
        assert_eq!(tab_ids(&mgr), vec![g0, g1, u0, u1]);
        assert_eq!(mgr.active_tab().unwrap().id, u0);
        assert_group_invariants(&mgr);

        let g1_tab = mgr.tabs.remove(1);
        mgr.tabs.insert(2, g1_tab); // [g0(G), u0, g1(G), u1]
        assert!(mgr.select_tab(g1));
        mgr.normalize_groups();
        assert_eq!(tab_ids(&mgr), vec![g0, g1, u0, u1]);
        assert_eq!(mgr.active_tab().unwrap().id, g1);
        assert_group_invariants(&mgr);
    }

    #[test]
    fn drag_tab_mid_to_same_slot_none_preserves_group_contiguity_and_leaves_no_orphans() {
        let mut mgr = TabManager::new();
        let (a, _) = add_plain_tab(&mut mgr, "a");
        let (b, _) = add_plain_tab(&mut mgr, "b");
        let (c, _) = add_plain_tab(&mut mgr, "c");
        let g = mgr.create_group_with_tab(a, "G", None).unwrap();
        assert!(mgr.add_tab_to_group(b, g));
        assert!(mgr.add_tab_to_group(c, g));
        // Order: [a(G), b(G), c(G)], active = b.
        assert!(mgr.select_tab(b));

        // Ungroup middle member b in place (`from == to == 1`, `target_group == None`):
        // must still normalize G so [a(G), c(G)] stay contiguous and active stays b.
        assert!(mgr.drag_tab(b, 1, None));
        assert_eq!(group_of(&mgr, b), None);
        assert_eq!(mgr.group_span(g), Some((0, 1)));
        assert_eq!(mgr.group_tab_count(g), 2);
        assert_eq!(tab_ids(&mgr), vec![a, c, b]);
        assert_eq!(mgr.active_tab().unwrap().id, b);
        assert_group_invariants(&mgr);

        // Closing G must remove both a and c with no dangling group_id on any survivor.
        let closed = mgr.close_group(g);
        assert_eq!(closed.len(), 2);
        assert_eq!(tab_ids(&mgr), vec![b]);
        assert_eq!(group_of(&mgr, b), None);
        assert_group_invariants(&mgr);

        // Single-tab group ungrouped in place (`from == to == 0`) deletes the empty group.
        let g2 = mgr.create_group_with_tab(b, "Solo", None).unwrap();
        assert!(mgr.drag_tab(b, 0, None));
        assert!(mgr.group(g2).is_none());
        assert_eq!(group_of(&mgr, b), None);
        assert_group_invariants(&mgr);
    }

    #[test]
    fn drag_tab_from_before_group_prepends_without_off_by_one_and_preserves_interior_join() {
        // 1-tab group: [u0, g0(G)]. Prepending u0 (`slot = 0` as used by DropOnGroup, or
        // `slot = start - 1`) must place u0 BEFORE g0, not at the back of G.
        let mut solo = TabManager::new();
        let (u0, _) = add_plain_tab(&mut solo, "u0");
        let (g0, _) = add_plain_tab(&mut solo, "g0");
        let g = solo.create_group_with_tab(g0, "Solo", None).unwrap();
        let (start, _) = solo.group_span(g).unwrap();
        assert_eq!(start, 1);
        assert!(solo.drag_tab(u0, start - 1, Some(g)));
        assert_eq!(tab_ids(&solo), vec![u0, g0]);
        assert_eq!(group_of(&solo, u0), Some(g));
        assert_group_invariants(&solo);

        // Multi-tab group with tabs before G: [a, b, g0(G), g1(G), g2(G)].
        let mut mgr = TabManager::new();
        let (a, _) = add_plain_tab(&mut mgr, "a");
        let (b, _) = add_plain_tab(&mut mgr, "b");
        let (g0, _) = add_plain_tab(&mut mgr, "g0");
        let (g1, _) = add_plain_tab(&mut mgr, "g1");
        let (g2, _) = add_plain_tab(&mut mgr, "g2");
        let g = mgr.create_group_with_tab(g0, "Work", None).unwrap();
        assert!(mgr.add_tab_to_group(g1, g));
        assert!(mgr.add_tab_to_group(g2, g));
        assert!(mgr.select_tab(a));

        // DropOnGroup (`slot = 0`, `from = 0 < start = 2`): clamps to `g_start = 1`,
        // prepending `a` right before `g0` -> [b, a(G), g0(G), g1(G), g2(G)].
        assert!(mgr.drag_tab(a, 0, Some(g)));
        assert_eq!(tab_ids(&mgr), vec![b, a, g0, g1, g2]);
        assert_eq!(group_of(&mgr, a), Some(g));
        assert_eq!(mgr.active_tab().unwrap().id, a);
        assert_group_invariants(&mgr);

        // Interior group-join from before G: `b` at index 0, G at 1..=4, post-removal
        // interior slot 2 (between `g0` and `g1`) inserts `b` strictly between them.
        assert!(mgr.drag_tab(b, 2, Some(g)));
        assert_eq!(tab_ids(&mgr), vec![a, g0, b, g1, g2]);
        assert_eq!(group_of(&mgr, b), Some(g));
        assert_group_invariants(&mgr);
    }

    #[test]
    fn move_tab_to_slot_places_ungrouped_tab_before_single_tab_group() {
        let mut mgr = TabManager::new();
        let (b, _) = add_plain_tab(&mut mgr, "b");
        let (a, _) = add_plain_tab(&mut mgr, "a");
        let g = mgr.create_group_with_tab(b, "Solo", None).unwrap();
        // Order: [b(G), a(None)]. Moving ungrouped `a` to slot 0 must place it before `b(G)`.
        assert!(mgr.select_tab(a));
        assert!(mgr.move_tab_to_slot(a, 0));
        assert_eq!(tab_ids(&mgr), vec![a, b]);
        assert_eq!(group_of(&mgr, a), None);
        assert_eq!(group_of(&mgr, b), Some(g));
        assert_eq!(mgr.active_tab().unwrap().id, a);
        assert_group_invariants(&mgr);

        // Also works when another ungrouped tab precedes the 1-tab group: [x, b(G), a] -> [x, a, b(G)].
        let mut mgr2 = TabManager::new();
        let (x, _) = add_plain_tab(&mut mgr2, "x");
        let (b2, _) = add_plain_tab(&mut mgr2, "b2");
        let (a2, _) = add_plain_tab(&mut mgr2, "a2");
        let g2 = mgr2.create_group_with_tab(b2, "Solo2", None).unwrap();
        assert!(mgr2.move_tab_to_slot(a2, 1));
        assert_eq!(tab_ids(&mgr2), vec![x, a2, b2]);
        assert_eq!(group_of(&mgr2, a2), None);
        assert_eq!(group_of(&mgr2, b2), Some(g2));
        assert_group_invariants(&mgr2);
    }

    #[test]
    fn group_ops_preserve_active_tab_and_index_bounds() {
        let mut mgr = TabManager::new();
        let (t1, _) = add_plain_tab(&mut mgr, "a");
        let (t2, _) = add_plain_tab(&mut mgr, "b");
        let (t3, _) = add_plain_tab(&mut mgr, "c");
        let g = mgr.create_group_with_tab(t1, "G", None).unwrap();
        // Creating a group focuses the grouped tab (Edge-like grant of focus).
        assert_eq!(mgr.active_tab().unwrap().id, t1);
        assert!(mgr.add_tab_to_group(t2, g));
        assert_eq!(mgr.active_tab().unwrap().id, t1);
        assert!(mgr.add_tab_to_group(t3, g));
        assert_eq!(mgr.active_tab().unwrap().id, t1);
        assert_eq!(mgr.active_index(), 0);
        assert_group_invariants(&mgr);

        // Collapse while active index points at a grouped tab: still valid.
        assert!(mgr.select_tab(t2));
        assert!(mgr.set_group_collapsed(g, true));
        assert!(mgr.active_index() < mgr.len());
        assert!(mgr.active_tab().is_some());
        assert_group_invariants(&mgr);
    }

    /// A tiny deterministic PRNG (xorshift64) so the invariant stress test is
    /// reproducible without extra dependencies.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: usize) -> usize {
            if n == 0 {
                0
            } else {
                (self.next() % n as u64) as usize
            }
        }
    }

    #[test]
    fn randomized_group_operations_preserve_invariants() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut mgr = TabManager::new();
        for step in 0..400 {
            let n = mgr.len();
            match rng.below(12) {
                0 => {
                    let (_, _ctrl) = add_plain_tab(&mut mgr, &format!("t{step}"));
                }
                1 if n > 0 => {
                    let ids = tab_ids(&mgr);
                    let tab = ids[rng.below(n)];
                    mgr.create_group_with_tab(tab, format!("G{step}"), None);
                }
                2 if n > 0 && !mgr.groups().is_empty() => {
                    let ids = tab_ids(&mgr);
                    let tab = ids[rng.below(n)];
                    let gid = mgr.groups()[rng.below(mgr.groups().len())].id;
                    mgr.add_tab_to_group(tab, gid);
                }
                3 if n > 0 => {
                    let ids = tab_ids(&mgr);
                    let tab = ids[rng.below(n)];
                    mgr.remove_tab_from_group(tab);
                }
                4 if !mgr.groups().is_empty() => {
                    let gid = mgr.groups()[rng.below(mgr.groups().len())].id;
                    mgr.ungroup(gid);
                }
                5 if n > 1 => {
                    let gid_opt = {
                        let ids = tab_ids(&mgr);
                        let tab = ids[rng.below(n)];
                        mgr.tab_group_id(tab)
                    };
                    let slot = rng.below(n + 1);
                    match gid_opt {
                        Some(gid) => {
                            mgr.drag_tab(tab_ids(&mgr)[rng.below(n)], slot, Some(gid));
                        }
                        None => {
                            mgr.drag_tab(tab_ids(&mgr)[rng.below(n)], slot, None);
                        }
                    }
                }
                6 if n > 1 => {
                    let a = rng.below(n);
                    let b = rng.below(n);
                    mgr.move_tab(a, b);
                }
                7 if n > 0 => {
                    let ids = tab_ids(&mgr);
                    let tab = ids[rng.below(n)];
                    let slot = rng.below(n + 1);
                    mgr.move_tab_to_slot(tab, slot);
                }
                8 if n > 0 => {
                    let ids = tab_ids(&mgr);
                    let tab = ids[rng.below(n)];
                    mgr.select_tab(tab);
                }
                9 if !mgr.groups().is_empty() => {
                    let gid = mgr.groups()[rng.below(mgr.groups().len())].id;
                    mgr.toggle_group_collapsed(gid);
                }
                10 if n > 1 => {
                    let ids = tab_ids(&mgr);
                    let tab = ids[rng.below(n)];
                    if mgr.detach_tab(tab).is_none() {
                        mgr.detach_tab_allow_empty(tab);
                    }
                }
                11 if n > 0 => {
                    let ids = tab_ids(&mgr);
                    let tab = ids[rng.below(n)];
                    mgr.close_tab(tab);
                }
                _ => {}
            }
            assert_group_invariants(&mgr);
            if !mgr.is_empty() {
                assert!(mgr.active_index() < mgr.len());
                assert!(mgr.active_tab().is_some());
            }
        }
        // Group-level close leaves nothing dangling either.
        while let Some(group) = mgr.groups().first().map(|g| g.id) {
            let before = mgr.len();
            let closed = mgr.close_group(group);
            assert!(!closed.is_empty());
            assert_eq!(mgr.len(), before - closed.len());
            assert_group_invariants(&mgr);
        }
    }

    /// Test-only helpers for constructing multi-pane tabs, which the public
    /// API only produces for single-leaf tabs so far.
    impl TabManager {
        fn tab_mut_for_test(&mut self, id: TabId) -> &mut Tab {
            self.tabs
                .iter_mut()
                .find(|tab| tab.id == id)
                .expect("tab should exist")
        }

        fn register_pane_for_test(&mut self, pane: Pane) {
            self.panes.insert(pane.id, pane);
        }
    }

    fn ssh_profile(id: &str) -> SshProfile {
        use crate::profile::SshAuthMethod;
        SshProfile {
            id: id.to_string(),
            name: id.to_string(),
            group: None,
            host: "10.0.0.1".to_string(),
            port: 22,
            username: "ops".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        }
    }

    #[test]
    fn per_tab_sftp_open_defaults_false_toggles_independently_and_travels_with_detach_attach() {
        let mut mgr = TabManager::new();
        let (local_id, _) = add_plain_tab(&mut mgr, "local");
        let (t1, _c1) = mock_terminal("ssh-1");
        let ssh1 = mgr.add_ssh_tab(ssh_profile("ssh-1"), t1);
        let (t2, _c2) = mock_terminal("ssh-2");
        let ssh2 = mgr.add_ssh_tab(ssh_profile("ssh-2"), t2);

        // New tabs default to false.
        assert!(!mgr.tab_sftp_open(local_id));
        assert!(!mgr.tab_sftp_open(ssh1));
        assert!(!mgr.tab_sftp_open(ssh2));
        assert!(!mgr.active_tab_sftp_open());

        // Local tab toggle / set_tab_sftp_open(true) are no-ops.
        assert!(mgr.select_tab(local_id));
        assert_eq!(mgr.toggle_active_tab_sftp(), None);
        assert!(!mgr.set_tab_sftp_open(local_id, true));
        assert!(!mgr.tab_sftp_open(local_id));

        // Opening SFTP on ssh1 does not affect ssh2 or local.
        assert!(mgr.select_tab(ssh1));
        assert_eq!(mgr.toggle_active_tab_sftp(), Some(true));
        assert!(mgr.active_tab_sftp_open());
        assert!(mgr.tab_sftp_open(ssh1));
        assert!(!mgr.tab_sftp_open(ssh2));
        assert!(!mgr.tab_sftp_open(local_id));

        // Switching to ssh2 keeps ssh2 closed and leaves ssh1 open.
        assert!(mgr.select_tab(ssh2));
        assert!(!mgr.active_tab_sftp_open());
        assert!(mgr.tab_sftp_open(ssh1));

        // Switching ssh1 -> local -> ssh1 preserves ssh1's open flag.
        assert!(mgr.select_tab(local_id));
        assert!(!mgr.active_tab_sftp_open());
        assert_eq!(mgr.toggle_active_tab_sftp(), None);
        assert!(mgr.select_tab(ssh1));
        assert!(mgr.active_tab_sftp_open());

        // Reconnecting SSH preserves sftp_open; replacing with Local clears it.
        let (t1_reconn, _) = mock_terminal("ssh-1-reconn");
        assert!(
            mgr.replace_active_pane_target(SessionTarget::Ssh(ssh_profile("ssh-1")), t1_reconn)
        );
        assert!(mgr.tab_sftp_open(ssh1));

        // Detaching ssh1 preserves sftp_open=true on DetachedTab and into destination TabManager,
        // without changing ssh2's sftp_open=false.
        let detached_ssh1 = mgr.detach_tab(ssh1).expect("detach ssh1");
        assert!(detached_ssh1.tab.sftp_open);
        assert!(!mgr.tab_sftp_open(ssh2));

        let mut dst = TabManager::new();
        let (dst_t, _) = mock_terminal("dst-ssh");
        let dst_ssh = dst.add_ssh_tab(ssh_profile("dst-ssh"), dst_t);
        assert!(!dst.tab_sftp_open(dst_ssh));
        let (attached_ssh1, _) = dst.attach_tab(detached_ssh1);
        assert!(dst.tab_sftp_open(attached_ssh1));
        assert!(dst.active_tab_sftp_open());
        assert!(!dst.tab_sftp_open(dst_ssh));

        // Replacing active pane with Local clears sftp_open.
        let (t_local_replace, _) = mock_terminal("local-replace");
        assert!(
            dst.replace_active_pane_target(SessionTarget::Local(shell("pwsh")), t_local_replace)
        );
        assert!(!dst.tab_sftp_open(attached_ssh1));
        assert!(!dst.active_tab_sftp_open());
    }

    #[test]
    fn attach_tab_at_group_joins_single_tab_collapsed_and_multi_tab_groups_cleanly() {
        let mut dst = TabManager::new();
        let (u0, _) = add_plain_tab(&mut dst, "u0");
        let (solo, _) = add_plain_tab(&mut dst, "solo");
        let (u1, _) = add_plain_tab(&mut dst, "u1");
        let g_solo = dst
            .create_group_with_tab(solo, "Solo", Some(TabColor::Green))
            .unwrap();

        let mut src = TabManager::new();
        let (x1, _) = add_plain_tab(&mut src, "x1");
        let (x2, _) = add_plain_tab(&mut src, "x2");
        let (x3, _) = add_plain_tab(&mut src, "x3");
        let (x4, _) = add_plain_tab(&mut src, "x4");
        let (x5, _) = add_plain_tab(&mut src, "x5");

        // 1. Join 1-tab group at trailing edge (after `solo`): [u0, solo(G), new1(G), u1].
        let d1 = src.detach_tab_allow_empty(x1).unwrap();
        let (new1, _) = dst.attach_tab_at_group(d1, 2, Some(g_solo));
        assert_eq!(group_of(&dst, new1), Some(g_solo));
        assert_eq!(dst.active_tab().unwrap().id, new1);
        assert_eq!(tab_ids(&dst), vec![u0, solo, new1, u1]);
        assert_group_invariants(&dst);

        // 2. Join group at leading edge (before `solo`, even with out-of-span index 0):
        //    clamps to g_start -> [u0, new2(G), solo(G), new1(G), u1].
        let d2 = src.detach_tab_allow_empty(x2).unwrap();
        let (new2, _) = dst.attach_tab_at_group(d2, 0, Some(g_solo));
        assert_eq!(group_of(&dst, new2), Some(g_solo));
        assert_eq!(dst.active_tab().unwrap().id, new2);
        assert_eq!(tab_ids(&dst), vec![u0, new2, solo, new1, u1]);
        assert_group_invariants(&dst);

        // 3. Explicit ungrouped insert (target_group = None) before group stays ungrouped
        //    and never splits a group even if index points inside the group span.
        let d3 = src.detach_tab_allow_empty(x3).unwrap();
        let (new3, _) = dst.attach_tab_at_group(d3, 1, None);
        assert_eq!(group_of(&dst, new3), None);
        assert_eq!(dst.active_tab().unwrap().id, new3);
        assert_eq!(tab_ids(&dst), vec![u0, new3, new2, solo, new1, u1]);
        assert_group_invariants(&dst);

        // 4. Join a COLLAPSED 1-tab group -> joins at clamped span, expands the group,
        //    and selects the newly attached tab.
        let g_col = dst
            .create_group_with_tab(u1, "Col", Some(TabColor::Orange))
            .unwrap();
        assert!(dst.set_group_collapsed(g_col, true));
        assert!(dst.group(g_col).unwrap().collapsed);
        let d4 = src.detach_tab_allow_empty(x4).unwrap();
        let (new4, _) = dst.attach_tab_at_group(d4, 0, Some(g_col));
        assert_eq!(group_of(&dst, new4), Some(g_col));
        assert!(!dst.group(g_col).unwrap().collapsed);
        assert_eq!(dst.active_tab().unwrap().id, new4);
        assert_eq!(tab_ids(&dst), vec![u0, new3, new2, solo, new1, new4, u1]);
        assert_group_invariants(&dst);

        // 5. Stale/unknown target_group falls back gracefully to ungrouped at clamped slot.
        let d5 = src.detach_tab_allow_empty(x5).unwrap();
        let (new5, _) = dst.attach_tab_at_group(d5, 0, Some(TabGroupId(999)));
        assert_eq!(group_of(&dst, new5), None);
        assert_eq!(dst.active_tab().unwrap().id, new5);
        assert_eq!(
            tab_ids(&dst),
            vec![new5, u0, new3, new2, solo, new1, new4, u1]
        );
        assert_group_invariants(&dst);
    }
}
