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
    /// Tab group this tab belongs to, if any.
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
    #[cfg(test)]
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
    #[cfg(test)]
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
    #[cfg(test)]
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
    // Tab groups (Edge-style)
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
    /// tab or the empty strip). This is the single entry point for UI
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
mod tests;
