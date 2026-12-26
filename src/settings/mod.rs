//! Persistent application settings store (`settings.toml`).
//!
//! Stores user preferences for layout, shell selection, terminal appearance,
//! scrollback history, SFTP visibility, and session restore behavior. Missing
//! or corrupted files fall back gracefully to [`AppSettings::default`], and
//! numeric/string fields are normalized before use and persistence.

pub mod session;

pub use session::{
    SavedTab, SavedTabGroup, SavedTabTarget, SavedWindow, SessionSnapshot, SessionStore,
};

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::i18n::LanguagePreference;

/// Default terminal font size in logical points, matching `viewport::DEFAULT_FONT_SIZE`.
pub const DEFAULT_FONT_SIZE: f32 = 14.0;
/// Minimum allowed terminal font size in logical points.
pub const MIN_FONT_SIZE: f32 = 10.0;
/// Maximum allowed terminal font size in logical points.
pub const MAX_FONT_SIZE: f32 = 28.0;

/// Default terminal scrollback history capacity in lines.
pub const DEFAULT_SCROLLBACK_LINES: usize = 10_000;
/// Minimum allowed terminal scrollback history capacity in lines.
pub const MIN_SCROLLBACK_LINES: usize = 500;
/// Maximum allowed terminal scrollback history capacity in lines.
pub const MAX_SCROLLBACK_LINES: usize = 100_000;

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Persisted user preferences for Termc.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// Preferred UI display language (`auto`, `en`, or `zh-CN`).
    #[serde(default)]
    pub language: LanguagePreference,
    /// Whether new windows open in Edge-style vertical tab mode by default.
    pub default_vertical_tabs: bool,
    /// Whether the vertical tab rail starts collapsed by default.
    pub default_vertical_rail_collapsed: bool,
    /// Preferred local shell profile id; `None` selects the auto-detected default.
    pub default_shell_id: Option<String>,
    /// Terminal font size in logical points, clamped to `MIN_FONT_SIZE..=MAX_FONT_SIZE`.
    pub font_size: f32,
    /// Whether the terminal cursor blinks when focused.
    pub cursor_blink: bool,
    /// Scrollback history length in lines, clamped to `MIN_SCROLLBACK_LINES..=MAX_SCROLLBACK_LINES`.
    pub scrollback_lines: usize,
    /// Whether hidden files (dotfiles) are shown in the SFTP panel by default.
    pub sftp_show_hidden: bool,
    /// Whether open windows, tabs, groups, and layout are saved on close and restored on startup.
    pub restore_previous_session: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: LanguagePreference::default(),
            default_vertical_tabs: false,
            default_vertical_rail_collapsed: false,
            default_shell_id: None,
            font_size: DEFAULT_FONT_SIZE,
            cursor_blink: true,
            scrollback_lines: DEFAULT_SCROLLBACK_LINES,
            sftp_show_hidden: false,
            restore_previous_session: false,
        }
    }
}

impl AppSettings {
    /// Clamp numeric fields to safe bounds (resetting non-finite `font_size`
    /// values such as `NaN` or `Inf` to [`DEFAULT_FONT_SIZE`]) and normalize
    /// blank `default_shell_id` values to `None`.
    pub fn normalize(&mut self) {
        if !self.font_size.is_finite() {
            self.font_size = DEFAULT_FONT_SIZE;
        } else {
            self.font_size = self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        }

        self.scrollback_lines = self
            .scrollback_lines
            .clamp(MIN_SCROLLBACK_LINES, MAX_SCROLLBACK_LINES);

        self.default_shell_id = self
            .default_shell_id
            .take()
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty());
    }
}

/// In-memory [`AppSettings`] store backed by a TOML file on disk.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    path: PathBuf,
    settings: AppSettings,
    persist_to_disk: bool,
}

impl SettingsStore {
    /// Default persistence location: `<config_dir>/Termc/settings.toml`,
    /// falling back to `./settings.toml` when no config directory exists.
    pub fn default_path() -> PathBuf {
        match dirs::config_dir() {
            Some(dir) => dir.join("Termc").join("settings.toml"),
            None => PathBuf::from("settings.toml"),
        }
    }

    /// Load settings from [`Self::default_path`].
    #[cfg(not(test))]
    pub fn load_default() -> Self {
        Self::load_from(Self::default_path())
    }

    /// Create an isolated in-memory settings store that never reads from or
    /// writes to disk (used by tests so they never touch `%APPDATA%`).
    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self {
            path: PathBuf::from("settings.toml"),
            settings: AppSettings::default(),
            persist_to_disk: false,
        }
    }

    /// Load settings from `path`.
    ///
    /// Missing or unreadable/corrupt files never panic; instead a warning is
    /// logged on read/parse failures and [`AppSettings::default`] is used.
    pub fn load_from(path: PathBuf) -> Self {
        let settings = match fs::read_to_string(&path) {
            Ok(content) => match toml::from_str::<AppSettings>(&content) {
                Ok(mut parsed) => {
                    parsed.normalize();
                    parsed
                }
                Err(err) => {
                    log::warn!(
                        "failed to parse settings file '{}': {err}; using default settings",
                        path.display()
                    );
                    AppSettings::default()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => AppSettings::default(),
            Err(err) => {
                log::warn!(
                    "failed to read settings file '{}': {err}; using default settings",
                    path.display()
                );
                AppSettings::default()
            }
        };

        Self {
            path,
            settings,
            persist_to_disk: true,
        }
    }

    /// Persist the current settings atomically to [`Self::path`], creating
    /// parent directories as needed.
    pub fn save(&self) -> Result<(), String> {
        if !self.persist_to_disk {
            return Ok(());
        }
        let mut normalized = self.settings.clone();
        normalized.normalize();
        let content = toml::to_string_pretty(&normalized)
            .map_err(|err| format!("failed to serialize settings: {err}"))?;

        write_file_atomically(&self.path, &content, "settings")
    }

    /// Whether this store reads from and writes to disk.
    #[cfg(test)]
    pub fn is_persistent(&self) -> bool {
        self.persist_to_disk
    }

    /// The file path this store reads from and persists to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Immutable view of the current settings.
    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    /// Mutable access to the in-memory settings without automatically saving.
    pub fn settings_mut(&mut self) -> &mut AppSettings {
        &mut self.settings
    }

    /// Apply a mutation to settings, normalize bounds, and persist atomically.
    pub fn update(&mut self, f: impl FnOnce(&mut AppSettings)) -> Result<(), String> {
        let s = self.settings_mut();
        f(s);
        s.normalize();
        self.save()
    }
}

pub(super) fn write_file_atomically(path: &Path, content: &str, label: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "failed to create {label} directory '{}': {err}",
                parent.display()
            )
        })?;
    }

    let tmp_path = temp_path_for(path);
    if let Err(err) = fs::write(&tmp_path, content) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to write temporary {label} file '{}': {err}",
            tmp_path.display()
        ));
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to save {label} file '{}': {err}",
            path.display()
        ));
    }

    Ok(())
}

fn temp_path_for(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("settings.toml");
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{file_name}.{}.{seq}.tmp", std::process::id());
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let n = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "termc_settings_test_{label}_{}_{n}",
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

    #[test]
    fn defaults_match_terminal_and_ui_conventions() {
        let settings = AppSettings::default();
        assert_eq!(settings.language, LanguagePreference::Auto);
        assert!(!settings.default_vertical_tabs);
        assert!(!settings.default_vertical_rail_collapsed);
        assert_eq!(settings.default_shell_id, None);
        assert_eq!(settings.font_size, 14.0);
        assert!(settings.cursor_blink);
        assert_eq!(settings.scrollback_lines, 10_000);
        assert!(!settings.sftp_show_hidden);
        assert!(!settings.restore_previous_session);
    }

    #[test]
    fn toml_roundtrip_preserves_all_fields() {
        let original = AppSettings {
            language: LanguagePreference::ZhCn,
            default_vertical_tabs: true,
            default_vertical_rail_collapsed: true,
            default_shell_id: Some("pwsh".to_string()),
            font_size: 16.5,
            cursor_blink: false,
            scrollback_lines: 25_000,
            sftp_show_hidden: true,
            restore_previous_session: true,
        };

        let encoded = toml::to_string_pretty(&original).expect("serialize AppSettings");
        assert!(
            encoded.contains(r#"language = "zh-CN""#),
            "expected language = \"zh-CN\" in TOML:\n{encoded}"
        );
        let decoded: AppSettings = toml::from_str(&encoded).expect("deserialize AppSettings");
        assert_eq!(decoded, original);
    }

    #[test]
    fn language_preference_serde_roundtrip_and_missing_field_default() {
        for (pref, expected_toml) in [
            (LanguagePreference::Auto, r#"language = "auto""#),
            (LanguagePreference::En, r#"language = "en""#),
            (LanguagePreference::ZhCn, r#"language = "zh-CN""#),
        ] {
            let settings = AppSettings {
                language: pref,
                ..AppSettings::default()
            };
            let encoded = toml::to_string_pretty(&settings).expect("serialize language");
            assert!(
                encoded.contains(expected_toml),
                "expected {expected_toml} in TOML:\n{encoded}"
            );
            let decoded: AppSettings = toml::from_str(&encoded).expect("deserialize language");
            assert_eq!(decoded.language, pref);
        }

        let missing: AppSettings = toml::from_str("font_size = 15.0").expect("parse missing");
        assert_eq!(missing.language, LanguagePreference::Auto);
    }

    #[test]
    fn partial_toml_uses_defaults_for_missing_fields() {
        let partial = r#"
font_size = 18.0
sftp_show_hidden = true
"#;
        let decoded: AppSettings = toml::from_str(partial).expect("parse partial TOML");
        assert_eq!(
            decoded,
            AppSettings {
                font_size: 18.0,
                sftp_show_hidden: true,
                ..AppSettings::default()
            }
        );
        assert!(!decoded.restore_previous_session);

        let empty: AppSettings = toml::from_str("").expect("parse empty TOML");
        assert_eq!(empty, AppSettings::default());
    }

    #[test]
    fn unknown_toml_fields_are_ignored_cleanly() {
        let toml_with_extra = r#"
default_vertical_tabs = true
future_setting = "ignored"
"#;
        let decoded: AppSettings =
            toml::from_str(toml_with_extra).expect("ignore unknown TOML keys");
        assert_eq!(
            decoded,
            AppSettings {
                default_vertical_tabs: true,
                ..AppSettings::default()
            }
        );
    }

    #[test]
    fn missing_file_falls_back_to_defaults() {
        let dir = TempDir::new("missing");
        let path = dir.path.join("settings.toml");
        let store = SettingsStore::load_from(path.clone());
        assert_eq!(store.path(), path.as_path());
        assert_eq!(store.settings(), &AppSettings::default());
    }

    #[test]
    fn corrupt_toml_falls_back_to_defaults() {
        let dir = TempDir::new("corrupt");
        let path = dir.path.join("settings.toml");
        fs::write(&path, "font_size = [not valid toml").expect("write corrupt TOML");

        let store = SettingsStore::load_from(path.clone());
        assert_eq!(store.path(), path.as_path());
        assert_eq!(store.settings(), &AppSettings::default());
    }

    #[test]
    fn normalize_clamps_numeric_fields_and_handles_nan_and_inf() {
        let mut settings = AppSettings {
            font_size: f32::NAN,
            scrollback_lines: 10,
            ..AppSettings::default()
        };
        settings.normalize();
        assert_eq!(settings.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(settings.scrollback_lines, MIN_SCROLLBACK_LINES);

        settings.font_size = f32::INFINITY;
        settings.scrollback_lines = 500_000;
        settings.normalize();
        assert_eq!(settings.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(settings.scrollback_lines, MAX_SCROLLBACK_LINES);

        settings.font_size = f32::NEG_INFINITY;
        settings.normalize();
        assert_eq!(settings.font_size, DEFAULT_FONT_SIZE);

        settings.font_size = 4.0;
        settings.normalize();
        assert_eq!(settings.font_size, MIN_FONT_SIZE);

        settings.font_size = 72.0;
        settings.normalize();
        assert_eq!(settings.font_size, MAX_FONT_SIZE);

        settings.font_size = 19.5;
        settings.scrollback_lines = 12_345;
        settings.normalize();
        assert_eq!(settings.font_size, 19.5);
        assert_eq!(settings.scrollback_lines, 12_345);
    }

    #[test]
    fn normalize_trims_and_clears_empty_default_shell_id() {
        let mut settings = AppSettings {
            default_shell_id: Some(String::new()),
            ..AppSettings::default()
        };
        settings.normalize();
        assert_eq!(settings.default_shell_id, None);

        settings.default_shell_id = Some("   \t\n ".to_string());
        settings.normalize();
        assert_eq!(settings.default_shell_id, None);

        settings.default_shell_id = Some("  wsl-ubuntu  ".to_string());
        settings.normalize();
        assert_eq!(settings.default_shell_id.as_deref(), Some("wsl-ubuntu"));
    }

    #[test]
    fn load_from_normalizes_out_of_range_values_on_disk() {
        let dir = TempDir::new("load_norm");
        let path = dir.path.join("settings.toml");
        fs::write(
            &path,
            r#"
default_shell_id = "   "
font_size = 999.0
scrollback_lines = 12
"#,
        )
        .expect("write unnormalized TOML");

        let store = SettingsStore::load_from(path);
        assert_eq!(store.settings().default_shell_id, None);
        assert_eq!(store.settings().font_size, MAX_FONT_SIZE);
        assert_eq!(store.settings().scrollback_lines, MIN_SCROLLBACK_LINES);
    }

    #[test]
    fn save_and_reload_creates_parent_dirs_and_leaves_no_temp_files() {
        let dir = TempDir::new("atomic_save");
        let nested_dir = dir.path.join("nested").join("config");
        let path = nested_dir.join("settings.toml");

        let mut store = SettingsStore::load_from(path.clone());
        store.settings_mut().default_vertical_tabs = true;
        store.settings_mut().default_shell_id = Some("cmd".to_string());
        store.settings_mut().font_size = 17.0;
        store.settings_mut().cursor_blink = false;
        store.settings_mut().scrollback_lines = 40_000;
        store.settings_mut().sftp_show_hidden = true;
        store.save().expect("save settings atomically");

        let entries: Vec<_> = fs::read_dir(&nested_dir)
            .expect("read settings dir")
            .map(|entry| entry.expect("dir entry").file_name())
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].to_string_lossy(), "settings.toml");

        let reloaded = SettingsStore::load_from(path);
        assert_eq!(reloaded.settings(), store.settings());
    }

    #[test]
    fn update_mutates_normalizes_and_persists_overwriting_existing_file() {
        let dir = TempDir::new("update_overwrite");
        let path = dir.path.join("settings.toml");

        let mut store = SettingsStore::load_from(path.clone());
        store
            .update(|s| {
                s.default_vertical_tabs = true;
                s.font_size = 16.0;
            })
            .expect("initial save");

        store
            .update(|s| {
                s.default_vertical_rail_collapsed = true;
                s.default_shell_id = Some("   ".to_string());
                s.font_size = 2.0;
                s.scrollback_lines = 999_999;
                s.sftp_show_hidden = true;
            })
            .expect("overwrite save");

        assert_eq!(store.settings().default_shell_id, None);
        assert_eq!(store.settings().font_size, MIN_FONT_SIZE);
        assert_eq!(store.settings().scrollback_lines, MAX_SCROLLBACK_LINES);
        assert!(store.settings().default_vertical_rail_collapsed);
        assert!(store.settings().sftp_show_hidden);

        let entries: Vec<_> = fs::read_dir(&dir.path)
            .expect("read dir")
            .map(|entry| entry.expect("dir entry").file_name())
            .collect();
        assert_eq!(entries.len(), 1);

        let reloaded = SettingsStore::load_from(path);
        assert_eq!(reloaded.settings(), store.settings());
    }

    #[test]
    fn default_path_points_to_termc_settings_toml() {
        let path = SettingsStore::default_path();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("settings.toml")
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
