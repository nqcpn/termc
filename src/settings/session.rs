//! Session layout snapshot model and atomic persistence (`session.toml`).
//!
//! Captures open windows, tabs, tab groups, active tab selection, layout mode,
//! and SFTP sidebar visibility so Termc can reopen the previous workspace layout.
//! Passwords, passphrases, and private key material are never stored here.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::tabs::TabColor;

/// Current on-disk schema version for `session.toml`.
pub const SESSION_SNAPSHOT_VERSION: u32 = 1;

fn default_version() -> u32 {
    SESSION_SNAPSHOT_VERSION
}

/// Non-secret target identifying how to respawn a saved tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SavedTabTarget {
    LocalShell {
        shell_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<PathBuf>,
    },
    SshProfile {
        profile_id: String,
    },
}

/// Saved metadata for an Edge-style tab group inside a window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTabGroup {
    #[serde(default)]
    pub name: String,
    pub color: TabColor,
    #[serde(default)]
    pub collapsed: bool,
}

/// Saved layout and display metadata for a single tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTab {
    pub target: SavedTabTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<TabColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_index: Option<usize>,
    #[serde(default)]
    pub sftp_open: bool,
}

/// Saved layout, groups, and tab list for a single Termc window.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SavedWindow {
    #[serde(default)]
    pub vertical_tabs: bool,
    #[serde(default)]
    pub vertical_rail_collapsed: bool,
    #[serde(default)]
    pub active_tab_index: usize,
    #[serde(default)]
    pub groups: Vec<SavedTabGroup>,
    #[serde(default)]
    pub tabs: Vec<SavedTab>,
}

/// Versioned snapshot of all open Termc windows persisted to `session.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub windows: Vec<SavedWindow>,
}

impl SessionSnapshot {
    /// Create a normalized snapshot stamped with [`SESSION_SNAPSHOT_VERSION`].
    pub fn new(windows: Vec<SavedWindow>) -> Self {
        let mut snapshot = Self {
            version: SESSION_SNAPSHOT_VERSION,
            windows,
        };
        snapshot.normalize();
        snapshot
    }

    /// Returns `true` when the snapshot contains no windows with tabs.
    pub fn is_empty(&self) -> bool {
        self.windows.is_empty() || self.windows.iter().all(|w| w.tabs.is_empty())
    }

    /// Remove empty windows, clamp active tab indices, clear invalid group
    /// references, trim/clear blank custom titles, drop empty `cwd` paths, and
    /// clear `sftp_open` on local shell tabs.
    pub fn normalize(&mut self) {
        self.windows.retain(|w| !w.tabs.is_empty());
        for window in &mut self.windows {
            window.active_tab_index = window
                .active_tab_index
                .min(window.tabs.len().saturating_sub(1));
            let group_count = window.groups.len();
            for tab in &mut window.tabs {
                tab.custom_title = tab
                    .custom_title
                    .take()
                    .map(|title| title.trim().to_string())
                    .filter(|title| !title.is_empty());
                if let Some(idx) = tab.group_index
                    && idx >= group_count
                {
                    tab.group_index = None;
                }
                if let SavedTabTarget::LocalShell { cwd, .. } = &mut tab.target {
                    if cwd.as_ref().is_some_and(|p| p.as_os_str().is_empty()) {
                        *cwd = None;
                    }
                    tab.sftp_open = false;
                }
            }
        }
    }
}

/// Persistence handle for `session.toml`.
#[derive(Debug, Clone)]
pub struct SessionStore {
    path: PathBuf,
    persist_to_disk: bool,
}

impl SessionStore {
    /// Default persistence location: `<config_dir>/Termc/session.toml`,
    /// falling back to `./session.toml` when no config directory exists.
    pub fn default_path() -> PathBuf {
        match dirs::config_dir() {
            Some(dir) => dir.join("Termc").join("session.toml"),
            None => PathBuf::from("session.toml"),
        }
    }

    /// Store backed by [`Self::default_path`].
    #[cfg(not(test))]
    pub fn default_store() -> Self {
        Self::at_path(Self::default_path())
    }

    /// Store backed by an explicit file path.
    pub fn at_path(path: PathBuf) -> Self {
        Self {
            path,
            persist_to_disk: true,
        }
    }

    /// Disabled store that never reads from or writes to disk (used by tests).
    #[cfg(test)]
    pub fn disabled() -> Self {
        Self {
            path: PathBuf::from("session.toml"),
            persist_to_disk: false,
        }
    }

    /// The file path this store reads from and persists to.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load and validate a saved snapshot, returning `None` on missing, empty,
    /// corrupt, incompatible-version, or empty-window files.
    pub fn load(&self) -> Option<SessionSnapshot> {
        if !self.persist_to_disk {
            return None;
        }
        let content = match fs::read_to_string(&self.path) {
            Ok(content) => content,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            Err(err) => {
                log::warn!(
                    "failed to read session file '{}': {err}; ignoring saved session",
                    self.path.display()
                );
                return None;
            }
        };
        if content.trim().is_empty() {
            return None;
        }

        let mut parsed = match toml::from_str::<SessionSnapshot>(&content) {
            Ok(parsed) => parsed,
            Err(err) => {
                log::warn!(
                    "failed to parse session file '{}': {err}; ignoring saved session",
                    self.path.display()
                );
                return None;
            }
        };

        if parsed.version != SESSION_SNAPSHOT_VERSION {
            log::warn!(
                "unsupported session file version {} in '{}' (expected {SESSION_SNAPSHOT_VERSION}); ignoring saved session",
                parsed.version,
                self.path.display()
            );
            return None;
        }

        parsed.normalize();
        if parsed.is_empty() {
            return None;
        }
        Some(parsed)
    }

    /// Persist `snapshot` atomically to [`Self::path`].
    pub fn save(&self, snapshot: &SessionSnapshot) -> Result<(), String> {
        if !self.persist_to_disk {
            return Ok(());
        }
        let mut normalized = snapshot.clone();
        normalized.version = SESSION_SNAPSHOT_VERSION;
        normalized.normalize();

        let content = toml::to_string_pretty(&normalized)
            .map_err(|err| format!("failed to serialize session snapshot: {err}"))?;
        super::write_file_atomically(&self.path, &content, "session")
    }

    /// Remove any saved `session.toml` file (missing file is treated as success).
    pub fn clear(&self) -> Result<(), String> {
        if !self.persist_to_disk {
            return Ok(());
        }
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!(
                "failed to remove session file '{}': {err}",
                self.path.display()
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let n = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "termc_session_test_{label}_{}_{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn sample_multi_window_snapshot() -> SessionSnapshot {
        SessionSnapshot::new(vec![
            SavedWindow {
                vertical_tabs: true,
                vertical_rail_collapsed: true,
                active_tab_index: 2,
                groups: vec![
                    SavedTabGroup {
                        name: "Infra".to_string(),
                        color: TabColor::Blue,
                        collapsed: true,
                    },
                    SavedTabGroup {
                        name: "Dev".to_string(),
                        color: TabColor::Green,
                        collapsed: false,
                    },
                ],
                tabs: vec![
                    SavedTab {
                        target: SavedTabTarget::LocalShell {
                            shell_id: "powershell".to_string(),
                            cwd: Some(PathBuf::from(r"C:\src\termc")),
                        },
                        custom_title: Some("Build".to_string()),
                        color: Some(TabColor::Cyan),
                        group_index: Some(0),
                        sftp_open: false,
                    },
                    SavedTab {
                        target: SavedTabTarget::SshProfile {
                            profile_id: "prod-api".to_string(),
                        },
                        custom_title: Some("API Prod".to_string()),
                        color: Some(TabColor::Red),
                        group_index: Some(0),
                        sftp_open: true,
                    },
                    SavedTab {
                        target: SavedTabTarget::LocalShell {
                            shell_id: "cmd".to_string(),
                            cwd: None,
                        },
                        custom_title: None,
                        color: Some(TabColor::Purple),
                        group_index: Some(1),
                        sftp_open: false,
                    },
                ],
            },
            SavedWindow {
                vertical_tabs: false,
                vertical_rail_collapsed: false,
                active_tab_index: 0,
                groups: Vec::new(),
                tabs: vec![SavedTab {
                    target: SavedTabTarget::SshProfile {
                        profile_id: "staging-db".to_string(),
                    },
                    custom_title: None,
                    color: None,
                    group_index: None,
                    sftp_open: true,
                }],
            },
        ])
    }

    #[test]
    fn toml_roundtrip_multi_window_groups_and_metadata_contains_no_secrets() {
        let dir = TempDir::new("roundtrip");
        let path = dir.path.join("session.toml");
        let store = SessionStore::at_path(path.clone());

        let snapshot = sample_multi_window_snapshot();
        store.save(&snapshot).expect("save snapshot");

        let raw = fs::read_to_string(&path).expect("read saved session.toml");
        assert!(raw.contains("version = 1"));
        assert!(!raw.to_ascii_lowercase().contains("password"));
        assert!(!raw.to_ascii_lowercase().contains("passphrase"));
        assert!(!raw.to_ascii_lowercase().contains("private_key"));

        let loaded = store.load().expect("reload snapshot");
        assert_eq!(loaded, snapshot);
        assert_eq!(loaded.version, SESSION_SNAPSHOT_VERSION);
        assert_eq!(loaded.windows.len(), 2);
        assert_eq!(loaded.windows[0].groups.len(), 2);
        assert!(loaded.windows[0].groups[0].collapsed);
        assert!(!loaded.windows[0].groups[1].collapsed);
        assert!(loaded.windows[0].tabs[1].sftp_open);
    }

    #[test]
    fn missing_empty_corrupt_empty_windows_and_wrong_version_return_none() {
        let dir = TempDir::new("fallbacks");
        let path = dir.path.join("session.toml");
        let store = SessionStore::at_path(path.clone());

        assert!(store.load().is_none());

        fs::write(&path, "").expect("write empty file");
        assert!(store.load().is_none());

        fs::write(&path, "   \n\t  ").expect("write whitespace file");
        assert!(store.load().is_none());

        fs::write(&path, "windows = [broken toml").expect("write corrupt TOML");
        assert!(store.load().is_none());

        fs::write(&path, "version = 1\nwindows = []\n").expect("write empty windows");
        assert!(store.load().is_none());

        fs::write(
            &path,
            "version = 99\n\n[[windows]]\ntabs = [{ target = { type = \"ssh_profile\", profile_id = \"p1\" } }]\n",
        )
        .expect("write unsupported version");
        assert!(store.load().is_none());
    }

    #[test]
    fn normalize_sanitizes_indices_titles_cwd_sftp_and_empty_windows() {
        let mut snapshot = SessionSnapshot {
            version: SESSION_SNAPSHOT_VERSION,
            windows: vec![
                SavedWindow {
                    tabs: Vec::new(),
                    ..Default::default()
                },
                SavedWindow {
                    vertical_tabs: true,
                    vertical_rail_collapsed: false,
                    active_tab_index: 42,
                    groups: vec![SavedTabGroup {
                        name: "Only".to_string(),
                        color: TabColor::Yellow,
                        collapsed: false,
                    }],
                    tabs: vec![
                        SavedTab {
                            target: SavedTabTarget::LocalShell {
                                shell_id: "cmd".to_string(),
                                cwd: Some(PathBuf::new()),
                            },
                            custom_title: Some("   ".to_string()),
                            color: None,
                            group_index: Some(9),
                            sftp_open: true,
                        },
                        SavedTab {
                            target: SavedTabTarget::SshProfile {
                                profile_id: "p1".to_string(),
                            },
                            custom_title: Some("  Prod  ".to_string()),
                            color: Some(TabColor::Orange),
                            group_index: Some(0),
                            sftp_open: true,
                        },
                    ],
                },
            ],
        };

        snapshot.normalize();
        assert_eq!(snapshot.windows.len(), 1);
        let win = &snapshot.windows[0];
        assert_eq!(win.active_tab_index, 1);
        assert_eq!(win.tabs[0].custom_title, None);
        assert_eq!(win.tabs[0].group_index, None);
        assert!(!win.tabs[0].sftp_open);
        assert_eq!(
            win.tabs[0].target,
            SavedTabTarget::LocalShell {
                shell_id: "cmd".to_string(),
                cwd: None,
            }
        );
        assert_eq!(win.tabs[1].custom_title.as_deref(), Some("Prod"));
        assert_eq!(win.tabs[1].group_index, Some(0));
        assert!(win.tabs[1].sftp_open);
    }

    #[test]
    fn save_is_atomic_overwrites_and_clear_is_idempotent() {
        let dir = TempDir::new("atomic");
        let nested_dir = dir.path.join("nested").join("dir");
        let path = nested_dir.join("session.toml");
        let store = SessionStore::at_path(path.clone());

        let first = sample_multi_window_snapshot();
        store.save(&first).expect("initial save");

        let second = SessionSnapshot::new(vec![SavedWindow {
            vertical_tabs: false,
            vertical_rail_collapsed: true,
            active_tab_index: 0,
            groups: Vec::new(),
            tabs: vec![SavedTab {
                target: SavedTabTarget::LocalShell {
                    shell_id: "pwsh".to_string(),
                    cwd: None,
                },
                custom_title: Some("Single".to_string()),
                color: None,
                group_index: None,
                sftp_open: false,
            }],
        }]);
        store.save(&second).expect("overwrite save");

        let entries: Vec<_> = fs::read_dir(&nested_dir)
            .expect("read dir")
            .map(|entry| entry.expect("dir entry").file_name())
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].to_string_lossy(), "session.toml");
        assert_eq!(store.load(), Some(second));

        store.clear().expect("clear existing session");
        assert!(!path.exists());
        store.clear().expect("clear missing session is ok");
    }

    #[test]
    fn disabled_store_never_reads_or_writes() {
        let store = SessionStore::disabled();
        assert!(store.load().is_none());
        assert!(store.save(&sample_multi_window_snapshot()).is_ok());
        assert!(store.clear().is_ok());
    }

    #[test]
    fn default_path_points_to_termc_session_toml() {
        let path = SessionStore::default_path();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("session.toml")
        );
        if dirs::config_dir().is_some() {
            assert_eq!(
                path.parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str()),
                Some("Termc")
            );
        }
    }
}
