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

use std::collections::HashMap;

use crate::profile::SshProfile;
use crate::session::ShellProfile;
use crate::terminal::state::TerminalState;

/// What kind of session backs a [`Pane`], used for display labels and reconnection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTarget {
    Local(ShellProfile),
    Ssh(SshProfile),
}

impl SessionTarget {
    // Public target label helper retained for future tab/pane UI and tests.
    #[allow(dead_code)]
    pub fn display_name(&self) -> String {
        match self {
            Self::Local(shell) => shell.name.clone(),
            Self::Ssh(profile) => profile.name.clone(),
        }
    }

    pub fn detail_label(&self) -> String {
        match self {
            Self::Local(shell) => shell.name.clone(),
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

/// A single terminal pane: its layout identity, launch target, and live
/// terminal state attached to it.
pub struct Pane {
    pub id: PaneId,
    pub target: SessionTarget,
    pub terminal: TerminalState,
}

/// Preset Tabby-style color tags that can be assigned to a tab for visual grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
            _ => "Terminal".to_string(),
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
        let Some(pane) = self.panes.get_mut(&pane_id) else {
            return false;
        };
        pane.terminal.close();
        pane.target = target;
        pane.terminal = terminal;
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
    pub fn move_tab(&mut self, from: usize, to: usize) -> bool {
        let len = self.tabs.len();
        if from >= len || to >= len || from == to {
            return false;
        }
        let active_id = self.active_tab().map(|t| t.id);
        if from < to {
            self.tabs[from..=to].rotate_left(1);
        } else {
            self.tabs[to..=from].rotate_right(1);
        }
        if let Some(active_id) = active_id
            && let Some(new_active) = self.tabs.iter().position(|t| t.id == active_id)
        {
            self.active_index = new_active;
        }
        true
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
        let tab = self.tabs.remove(index);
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
    /// making the newly attached tab active in this manager.
    pub fn attach_tab_at(
        &mut self,
        mut detached: DetachedTab,
        insert_index: usize,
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

        let idx = insert_index.min(self.tabs.len());
        self.tabs.insert(idx, detached.tab);
        self.active_index = idx;
        (new_tab_id, remapping)
    }

    /// Close every pane's terminal and clear all tabs.
    pub fn close_all(&mut self) {
        for pane in self.panes.values_mut() {
            pane.terminal.close();
        }
        self.panes.clear();
        self.tabs.clear();
        self.active_index = 0;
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
}
