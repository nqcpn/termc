//! SSH profile store: persisted connection metadata, `~/.ssh/config` importer,
//! OS credential-store wrapper, and `known_hosts` verification.
//!
//! Secrets (passwords, private-key passphrases) are **never** stored in
//! [`SshProfile`] or the `profiles.toml` file. They live in a
//! [`CredentialStore`] keyed by the profile `id`.

// Narrow allowance for sibling module: `MemoryCredentialStore` and
// `KeyringCredentialStore::service` are public test/diagnostic APIs.
#[allow(dead_code)]
pub mod credentials;
pub mod known_hosts;
pub mod ssh_config;

pub use credentials::{CredentialStore, KeyringCredentialStore};
// Re-exported as part of the public `profile` facade (used by tests).
#[allow(unused_imports)]
pub use credentials::MemoryCredentialStore;

pub use known_hosts::{HostKeyCheck, check_known_host, default_known_hosts_path, trust_known_host};
// Re-exported as part of the public `profile` facade (used by tests).
#[allow(unused_imports)]
pub use known_hosts::format_host_pattern;

pub use ssh_config::load_default_ssh_config;
// Re-exported as part of the public `profile` facade (used by tests and in-memory config parsing).
#[allow(unused_imports)]
pub use ssh_config::{default_ssh_config_path, parse_ssh_config_str};

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Default SSH port.
const DEFAULT_SSH_PORT: u16 = 22;
/// Default TCP keepalive interval in seconds.
const DEFAULT_KEEPALIVE_SECS: u64 = 30;

fn default_port() -> u16 {
    DEFAULT_SSH_PORT
}

fn default_keepalive() -> u64 {
    DEFAULT_KEEPALIVE_SECS
}

/// How an SSH profile authenticates to the remote host.
///
/// Serialized with an internal `type` tag (`password` / `private_key`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SshAuthMethod {
    /// Password authentication; the password itself lives in a [`CredentialStore`].
    Password,
    /// Public-key authentication using the key at `key_path`.
    PrivateKey { key_path: PathBuf },
}

/// A saved SSH connection profile (non-secret connection metadata only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshProfile {
    /// Stable unique identifier, also the key for credentials in a [`CredentialStore`].
    pub id: String,
    /// Display name shown in the UI.
    pub name: String,
    /// Optional group/category label.
    #[serde(default)]
    pub group: Option<String>,
    /// Hostname or IP address to connect to.
    pub host: String,
    /// TCP port.
    #[serde(default = "default_port")]
    pub port: u16,
    /// Remote login username.
    pub username: String,
    /// Authentication method.
    pub auth: SshAuthMethod,
    /// Keepalive interval in seconds.
    #[serde(default = "default_keepalive")]
    pub keepalive_secs: u64,
}

/// Summary counts returned by importing entries from `~/.ssh/config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SshImportReport {
    /// Total concrete entries parsed from the SSH config input.
    pub parsed: usize,
    /// Newly added profiles inserted into the store.
    pub imported: usize,
    /// Entries skipped because an equivalent profile already existed.
    pub skipped: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum NormalizedAuth {
    Password,
    PrivateKey(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NormalizedTarget {
    host: String,
    port: u16,
    username: String,
    auth: NormalizedAuth,
}

impl NormalizedTarget {
    fn from_profile(profile: &SshProfile) -> Self {
        Self {
            host: profile.host.trim().to_ascii_lowercase(),
            port: profile.port,
            username: profile.username.trim().to_string(),
            auth: normalize_auth(&profile.auth),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct EquivalenceKey {
    name: String,
    target: NormalizedTarget,
}

impl EquivalenceKey {
    fn from_profile(profile: &SshProfile) -> Self {
        Self {
            name: normalize_name(&profile.name),
            target: NormalizedTarget::from_profile(profile),
        }
    }
}

#[derive(Debug, Clone)]
struct TargetSample {
    host: String,
    port: u16,
    username: String,
    auth: SshAuthMethod,
}

impl TargetSample {
    fn from_profile(profile: &SshProfile) -> Self {
        Self {
            host: profile.host.trim().to_string(),
            port: profile.port,
            username: profile.username.trim().to_string(),
            auth: profile.auth.clone(),
        }
    }
}

fn normalize_name(name: &str) -> String {
    name.trim().to_lowercase()
}

fn normalize_auth(auth: &SshAuthMethod) -> NormalizedAuth {
    match auth {
        SshAuthMethod::Password => NormalizedAuth::Password,
        SshAuthMethod::PrivateKey { key_path } => {
            NormalizedAuth::PrivateKey(normalize_key_path(key_path))
        }
    }
}

fn normalize_key_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let unified = trimmed.replace('\\', "/");
    let prefix = if unified.starts_with("//") {
        "//"
    } else if unified.starts_with('/') {
        "/"
    } else {
        ""
    };
    let segments: Vec<&str> = unified
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    let normalized = if prefix.is_empty() {
        segments.join("/")
    } else {
        format!("{prefix}{}", segments.join("/"))
    };
    if cfg!(windows) {
        normalized.to_ascii_lowercase()
    } else {
        normalized
    }
}

fn auth_short_label(auth: &SshAuthMethod) -> String {
    match auth {
        SshAuthMethod::Password => "password".to_string(),
        SshAuthMethod::PrivateKey { key_path } => key_path
            .to_string_lossy()
            .trim()
            .split(['/', '\\'])
            .rev()
            .find(|seg| !seg.is_empty())
            .unwrap_or("private_key")
            .to_string(),
    }
}

fn auth_full_label(auth: &SshAuthMethod) -> String {
    match auth {
        SshAuthMethod::Password => "password".to_string(),
        SshAuthMethod::PrivateKey { key_path } => {
            let unified = key_path.to_string_lossy().trim().replace('\\', "/");
            if unified.is_empty() {
                "private_key".to_string()
            } else {
                unified
            }
        }
    }
}

/// Build deterministic display-name suffixes for aliases shared by multiple
/// distinct connection targets across `existing` and `imported`.
fn build_disambiguation_suffixes(
    existing: &[SshProfile],
    imported: &[SshProfile],
) -> HashMap<(String, NormalizedTarget), String> {
    let mut alias_targets: HashMap<String, HashMap<NormalizedTarget, TargetSample>> =
        HashMap::new();

    for profile in imported {
        let alias_key = normalize_name(&profile.name);
        let target = NormalizedTarget::from_profile(profile);
        alias_targets
            .entry(alias_key)
            .or_default()
            .entry(target)
            .or_insert_with(|| TargetSample::from_profile(profile));
    }

    for profile in existing {
        let alias_key = normalize_name(&profile.name);
        if let Some(targets) = alias_targets.get_mut(&alias_key) {
            let target = NormalizedTarget::from_profile(profile);
            targets
                .entry(target)
                .or_insert_with(|| TargetSample::from_profile(profile));
        }
    }

    let mut suffixes = HashMap::new();
    for (alias_key, targets) in alias_targets {
        if targets.len() <= 1 {
            continue;
        }

        let entries: Vec<(NormalizedTarget, TargetSample)> = targets.into_iter().collect();
        let first_host = &entries[0].0.host;
        let all_same_host = entries.iter().all(|(target, _)| &target.host == first_host);

        let level1_labels: Vec<String> = entries
            .iter()
            .map(|(_, sample)| {
                if all_same_host {
                    format!("{}:{}", sample.username, sample.port)
                } else {
                    format!("{}@{}:{}", sample.username, sample.host, sample.port)
                }
            })
            .collect();

        let mut level1_counts: HashMap<String, usize> = HashMap::new();
        for label in &level1_labels {
            *level1_counts.entry(label.to_lowercase()).or_insert(0) += 1;
        }

        let mut level2_labels: Vec<Option<String>> = vec![None; entries.len()];
        let mut level2_counts: HashMap<String, usize> = HashMap::new();
        for (idx, (_, sample)) in entries.iter().enumerate() {
            if level1_counts[&level1_labels[idx].to_lowercase()] > 1 {
                let label = format!("{}, {}", level1_labels[idx], auth_short_label(&sample.auth));
                *level2_counts.entry(label.to_lowercase()).or_insert(0) += 1;
                level2_labels[idx] = Some(label);
            }
        }

        for (idx, (target, sample)) in entries.into_iter().enumerate() {
            let suffix = match &level2_labels[idx] {
                None => level1_labels[idx].clone(),
                Some(level2) if level2_counts[&level2.to_lowercase()] == 1 => level2.clone(),
                Some(_) => format!("{}, {}", level1_labels[idx], auth_full_label(&sample.auth)),
            };
            suffixes.insert((alias_key.clone(), target), suffix);
        }
    }

    suffixes
}

/// On-disk representation of `profiles.toml`.
#[derive(Debug, Default, Serialize, Deserialize)]
struct ProfilesFile {
    #[serde(default)]
    profiles: Vec<SshProfile>,
}

/// In-memory collection of [`SshProfile`]s backed by a TOML file.
#[derive(Debug)]
pub struct ProfileStore {
    path: PathBuf,
    profiles: Vec<SshProfile>,
}

impl ProfileStore {
    /// Default persistence location: `<config_dir>/Termc/profiles.toml`,
    /// falling back to `./profiles.toml` when no config directory exists.
    pub fn default_config_path() -> PathBuf {
        match dirs::config_dir() {
            Some(dir) => dir.join("Termc").join("profiles.toml"),
            None => PathBuf::from("profiles.toml"),
        }
    }

    /// Load profiles from `path`.
    ///
    /// Returns an empty store if the file does not exist. If the file exists
    /// but cannot be parsed, logs a warning and returns an empty store.
    pub fn load(path: PathBuf) -> Self {
        match fs::read_to_string(&path) {
            Ok(content) => match toml::from_str::<ProfilesFile>(&content) {
                Ok(file) => Self {
                    path,
                    profiles: file.profiles,
                },
                Err(err) => {
                    log::warn!(
                        "failed to parse profiles file '{}': {err}; starting with an empty store",
                        path.display()
                    );
                    Self {
                        path,
                        profiles: Vec::new(),
                    }
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self {
                path,
                profiles: Vec::new(),
            },
            Err(err) => {
                log::warn!(
                    "failed to read profiles file '{}': {err}; starting with an empty store",
                    path.display()
                );
                Self {
                    path,
                    profiles: Vec::new(),
                }
            }
        }
    }

    /// Persist the current profiles to [`Self::path`], creating parent
    /// directories as needed.
    pub fn save(&self) -> Result<(), String> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "failed to create profile directory '{}': {err}",
                    parent.display()
                )
            })?;
        }

        let file = ProfilesFile {
            profiles: self.profiles.clone(),
        };
        let content = toml::to_string_pretty(&file)
            .map_err(|err| format!("failed to serialize profiles: {err}"))?;

        fs::write(&self.path, content)
            .map_err(|err| format!("failed to write '{}': {err}", self.path.display()))
    }

    /// The file this store is (or would be) persisted to.
    // Reserved public store accessor for diagnostics/settings UI and tests.
    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// All profiles in insertion order.
    pub fn profiles(&self) -> &[SshProfile] {
        &self.profiles
    }

    /// Find a profile by its id.
    // Reserved public lookup API for profile editing/connection flows and tests.
    #[allow(dead_code)]
    pub fn get(&self, id: &str) -> Option<&SshProfile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    /// Sorted unique non-empty group names present in the store.
    pub fn groups(&self) -> Vec<String> {
        let mut groups: Vec<String> = self
            .profiles
            .iter()
            .filter_map(|profile| profile.group.as_deref())
            .filter(|group| !group.is_empty())
            .map(str::to_owned)
            .collect();
        groups.sort();
        groups.dedup();
        groups
    }

    /// Filter profiles by an optional exact group match and a case-insensitive
    /// substring `query` matched against `name`, `host`, `username`, and `group`.
    // Convenience wrapper over `filter_profiles` retained for store callers and tests.
    #[allow(dead_code)]
    pub fn filter(&self, query: &str, group: Option<&str>) -> Vec<&SshProfile> {
        filter_profiles(&self.profiles, query, group)
    }

    /// Insert a new profile or replace an existing one with the same id.
    ///
    /// If `profile.id` is empty, a unique slug id is generated. Returns the
    /// final id under which the profile is stored.
    pub fn upsert(&mut self, mut profile: SshProfile) -> String {
        if profile.id.is_empty() {
            profile.id = self.generate_unique_id(&profile.name);
        }
        if let Some(existing) = self
            .profiles
            .iter_mut()
            .find(|existing| existing.id == profile.id)
        {
            *existing = profile.clone();
        } else {
            self.profiles.push(profile.clone());
        }
        profile.id
    }

    /// Remove the profile with `id`, returning it if it was present.
    pub fn remove(&mut self, id: &str) -> Option<SshProfile> {
        let index = self.profiles.iter().position(|profile| profile.id == id)?;
        Some(self.profiles.remove(index))
    }

    /// Merge imported profiles (e.g. from `~/.ssh/config`) into the store.
    ///
    /// Returns the number of newly added profiles. See
    /// [`Self::import_ssh_config_report`] for full deduplication and
    /// disambiguation details.
    // Public convenience wrapper over `import_ssh_config_report` retained for API completeness and tests.
    #[allow(dead_code)]
    pub fn import_ssh_config(&mut self, imported: Vec<SshProfile>) -> usize {
        self.import_ssh_config_report(imported).imported
    }

    /// Merge imported profiles (e.g. from `~/.ssh/config`) into the store and
    /// return parsed, imported, and skipped counts.
    ///
    /// An imported profile is skipped only when an existing profile matches it
    /// by `name` AND normalized `(host, port, username)` AND authentication
    /// method. When multiple distinct targets share the same `Host` alias,
    /// their display names are disambiguated (e.g. `192.168.31.254 (git:2222)`)
    /// while unique aliases remain unchanged.
    pub fn import_ssh_config_report(&mut self, imported: Vec<SshProfile>) -> SshImportReport {
        let parsed = imported.len();
        let existing_count = self.profiles.len();
        let suffixes = build_disambiguation_suffixes(&self.profiles[..existing_count], &imported);
        let mut taken_ids: HashSet<String> = self.profiles.iter().map(|p| p.id.clone()).collect();
        let mut added = 0;
        let mut skipped = 0;

        for mut profile in imported {
            if self.contains_equivalent(&profile) {
                skipped += 1;
                continue;
            }
            let alias_key = normalize_name(&profile.name);
            let target_key = NormalizedTarget::from_profile(&profile);
            if let Some(suffix) = suffixes.get(&(alias_key, target_key)) {
                profile.name = format!("{} ({suffix})", profile.name.trim());
            }
            if self.contains_equivalent(&profile) {
                skipped += 1;
                continue;
            }
            profile.id = unique_id_avoiding(&profile.id, &profile.name, &taken_ids);
            taken_ids.insert(profile.id.clone());
            self.profiles.push(profile);
            added += 1;
        }

        SshImportReport {
            parsed,
            imported: added,
            skipped,
        }
    }

    fn contains_equivalent(&self, candidate: &SshProfile) -> bool {
        let candidate_key = EquivalenceKey::from_profile(candidate);
        self.profiles
            .iter()
            .any(|existing| EquivalenceKey::from_profile(existing) == candidate_key)
    }

    fn generate_unique_id(&self, name: &str) -> String {
        let taken: HashSet<String> = self.profiles.iter().map(|p| p.id.clone()).collect();
        unique_id_avoiding("", name, &taken)
    }
}

/// Filter `profiles` by an optional exact `group` match and a case-insensitive
/// substring `query` matched against `name`, `host`, `username`, and `group`.
pub(crate) fn filter_profiles<'a>(
    profiles: &'a [SshProfile],
    query: &str,
    group: Option<&str>,
) -> Vec<&'a SshProfile> {
    let needle = query.trim().to_lowercase();
    profiles
        .iter()
        .filter(|profile| match group {
            Some(wanted) => profile.group.as_deref() == Some(wanted),
            None => true,
        })
        .filter(|profile| {
            if needle.is_empty() {
                return true;
            }
            profile.name.to_lowercase().contains(&needle)
                || profile.host.to_lowercase().contains(&needle)
                || profile.username.to_lowercase().contains(&needle)
                || profile
                    .group
                    .as_deref()
                    .is_some_and(|g| g.to_lowercase().contains(&needle))
        })
        .collect()
}

/// Produce a slug id from `name` (or `preferred` when non-empty) that is not in
/// `taken`, appending `-2`, `-3`, ... on collision.
fn unique_id_avoiding(preferred: &str, name: &str, taken: &HashSet<String>) -> String {
    let seed = if preferred.trim().is_empty() {
        name
    } else {
        preferred
    };
    let base = slugify(seed);
    if !taken.contains(&base) {
        return base;
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{base}-{suffix}");
        if !taken.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Lowercase ASCII slug suitable as a profile id; non-alphanumeric runs collapse
/// to a single `-`, falling back to `"profile"` when empty.
pub(crate) fn slugify(input: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "profile".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// A unique scratch directory under the OS temp dir, removed on drop.
    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "termc_profile_test_{label}_{}_{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            let _ = fs::create_dir_all(&path);
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn sample_profile(id: &str, name: &str, host: &str) -> SshProfile {
        SshProfile {
            id: id.to_string(),
            name: name.to_string(),
            group: Some("Work".to_string()),
            host: host.to_string(),
            port: 22,
            username: "alice".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        }
    }

    #[test]
    fn profile_toml_never_contains_secrets_and_roundtrips() {
        let store_src = SshProfile {
            id: "p1".into(),
            name: "Prod".into(),
            group: Some("Ops".into()),
            host: "prod.example.com".into(),
            port: 2222,
            username: "deploy".into(),
            auth: SshAuthMethod::PrivateKey {
                key_path: PathBuf::from("/home/deploy/.ssh/id_ed25519"),
            },
            keepalive_secs: 45,
        };
        let toml_text = toml::to_string_pretty(&ProfilesFile {
            profiles: vec![store_src.clone()],
        })
        .unwrap();

        let back: ProfilesFile = toml::from_str(&toml_text).unwrap();
        assert_eq!(back.profiles, vec![store_src]);

        // Auth tag shape is as documented.
        assert!(toml_text.contains("type = \"private_key\""));
        assert!(toml_text.contains("key_path"));

        let password_src = sample_profile("p2", "Plain", "plain.example.com");
        let toml_pw = toml::to_string_pretty(&ProfilesFile {
            profiles: vec![password_src.clone()],
        })
        .unwrap();
        assert!(toml_pw.contains("type = \"password\""));
        let back_pw: ProfilesFile = toml::from_str(&toml_pw).unwrap();
        assert_eq!(back_pw.profiles, vec![password_src]);
    }

    #[test]
    fn defaults_applied_when_port_and_keepalive_omitted() {
        let text = r#"
[[profiles]]
id = "x"
name = "X"
host = "x.example.com"
username = "u"
auth = { type = "password" }
"#;
        let parsed: ProfilesFile = toml::from_str(text).unwrap();
        let p = &parsed.profiles[0];
        assert_eq!(p.port, 22);
        assert_eq!(p.keepalive_secs, 30);
        assert_eq!(p.group, None);
    }

    #[test]
    fn load_missing_file_is_empty_store() {
        let dir = TempDir::new("missing");
        let path = dir.path.join("profiles.toml");
        let store = ProfileStore::load(path.clone());
        assert!(store.profiles().is_empty());
        assert_eq!(store.path(), path.as_path());
    }

    #[test]
    fn load_malformed_file_logs_and_returns_empty_store() {
        let dir = TempDir::new("malformed");
        fs::create_dir_all(&dir.path).unwrap();
        let path = dir.path.join("profiles.toml");
        fs::write(&path, "this is not = valid toml [[[").unwrap();

        let store = ProfileStore::load(path.clone());
        assert!(store.profiles().is_empty());
        assert_eq!(store.path(), path.as_path());
    }

    #[test]
    fn save_and_load_roundtrip_creates_parent_dirs() {
        let dir = TempDir::new("roundtrip");
        let path = dir.path.join("nested").join("deeper").join("profiles.toml");

        let mut store = ProfileStore::load(path.clone());
        assert_eq!(
            store.upsert(sample_profile("", "Prod", "prod.example.com")),
            "prod"
        );
        store.save().unwrap();

        let reloaded = ProfileStore::load(path.clone());
        assert_eq!(reloaded.profiles(), store.profiles());
        assert_eq!(reloaded.profiles().len(), 1);
        assert_eq!(reloaded.profiles()[0].name, "Prod");
    }

    #[test]
    fn save_overwrites_cleanly() {
        let dir = TempDir::new("overwrite");
        let path = dir.path.join("profiles.toml");

        let mut store = ProfileStore::load(path.clone());
        store.upsert(sample_profile("a", "A", "a.example.com"));
        store.save().unwrap();
        store.upsert(sample_profile("b", "B", "b.example.com"));
        store.remove("a");
        store.save().unwrap();

        let reloaded = ProfileStore::load(path);
        assert_eq!(reloaded.profiles().len(), 1);
        assert_eq!(reloaded.profiles()[0].id, "b");
    }

    #[test]
    fn upsert_generates_unique_non_empty_ids() {
        let dir = TempDir::new("idgen");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let id1 = store.upsert(sample_profile("", "My Server", "one.example.com"));
        let id2 = store.upsert(sample_profile("", "My Server", "two.example.com"));
        let id3 = store.upsert(sample_profile("", "!!!", "three.example.com"));

        assert!(!id1.is_empty());
        assert!(!id2.is_empty());
        assert!(!id3.is_empty());
        assert_ne!(id1, id2);
        assert_ne!(id1, id3);
        assert_ne!(id2, id3);
        assert_eq!(id1, "my-server");
        assert_eq!(id2, "my-server-2");
    }

    #[test]
    fn upsert_replaces_existing_id_in_place() {
        let dir = TempDir::new("upsert");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));
        store.upsert(sample_profile("p1", "One", "one.example.com"));
        store.upsert(sample_profile("p2", "Two", "two.example.com"));

        let mut updated = sample_profile("p1", "One Renamed", "new.example.com");
        updated.port = 2200;
        let id = store.upsert(updated.clone());
        assert_eq!(id, "p1");
        assert_eq!(store.profiles().len(), 2);
        assert_eq!(store.get("p1"), Some(&updated));
        // Order preserved: replacement stays in the first slot.
        assert_eq!(store.profiles()[0].id, "p1");
        assert_eq!(store.profiles()[1].id, "p2");
    }

    #[test]
    fn remove_returns_removed_profile_or_none() {
        let dir = TempDir::new("remove");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));
        store.upsert(sample_profile("p1", "One", "one.example.com"));

        let removed = store.remove("p1").expect("profile should be removed");
        assert_eq!(removed.id, "p1");
        assert!(store.get("p1").is_none());
        assert!(store.remove("p1").is_none());
        assert!(store.remove("never-existed").is_none());
    }

    #[test]
    fn groups_are_sorted_and_unique_and_skip_empty() {
        let dir = TempDir::new("groups");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let mut a = sample_profile("a", "A", "a.example.com");
        a.group = Some("Zeta".into());
        let mut b = sample_profile("b", "B", "b.example.com");
        b.group = Some("Alpha".into());
        let mut c = sample_profile("c", "C", "c.example.com");
        c.group = Some("Alpha".into());
        let mut d = sample_profile("d", "D", "d.example.com");
        d.group = None;
        let mut e = sample_profile("e", "E", "e.example.com");
        e.group = Some(String::new());

        store.upsert(a);
        store.upsert(b);
        store.upsert(c);
        store.upsert(d);
        store.upsert(e);

        assert_eq!(
            store.groups(),
            vec!["Alpha".to_string(), "Zeta".to_string()]
        );
    }

    #[test]
    fn filter_by_query_and_group() {
        let dir = TempDir::new("filter");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let mut a = sample_profile("a", "Production Web", "web.example.com");
        a.group = Some("Prod".into());
        a.username = "deploy".into();
        let mut b = sample_profile("b", "Staging DB", "db.staging.example.com");
        b.group = Some("Prod".into());
        b.username = "admin".into();
        let mut c = sample_profile("c", "Personal", "home.example.com");
        c.group = Some("Lab".into());
        c.username = "root".into();

        store.upsert(a);
        store.upsert(b);
        store.upsert(c);

        let all: Vec<&str> = store
            .filter("", None)
            .into_iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(all, vec!["a", "b", "c"]);

        // Case-insensitive substring against name.
        assert_eq!(
            store
                .filter("production", None)
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
        // Against host.
        assert_eq!(
            store
                .filter("STAGING.EXAMPLE", None)
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b"]
        );
        // Against username.
        assert_eq!(
            store
                .filter("ROOT", None)
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c"]
        );
        // Against group.
        let matched: Vec<&str> = store
            .filter("prod", None)
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(matched, vec!["a", "b"]);

        // Exact group filter.
        let prod_group: Vec<&str> = store
            .filter("", Some("Prod"))
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(prod_group, vec!["a", "b"]);

        // Group filter combined with query.
        assert_eq!(
            store
                .filter("db", Some("Prod"))
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b"]
        );

        // Group filter is exact, not substring.
        assert!(store.filter("", Some("Pro")).is_empty());

        // No match.
        assert!(store.filter("nonexistent", None).is_empty());
    }

    #[test]
    fn import_keeps_different_alias_same_endpoint_and_skips_exact_duplicate() {
        let dir = TempDir::new("import_dedupe");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));
        let mut existing = sample_profile("existing", "raspihub", "Example.COM");
        existing.username = "alice".into();
        existing.port = 22;
        store.upsert(existing);

        let mut same_name_and_endpoint = sample_profile("imp0", "RASPIHUB", "example.com");
        same_name_and_endpoint.username = "alice".into();
        same_name_and_endpoint.port = 22;

        let mut diff_alias_same_endpoint = sample_profile("imp1", "192.168.31.254", "example.com");
        diff_alias_same_endpoint.username = "alice".into();
        diff_alias_same_endpoint.port = 22;

        let mut different_port = sample_profile("imp2", "Diff Port", "example.com");
        different_port.username = "alice".into();
        different_port.port = 2222;

        let mut different_user = sample_profile("imp3", "Diff User", "example.com");
        different_user.username = "bob".into();
        different_user.port = 22;

        let report = store.import_ssh_config_report(vec![
            same_name_and_endpoint,
            diff_alias_same_endpoint,
            different_port,
            different_user,
        ]);
        assert_eq!(
            report,
            SshImportReport {
                parsed: 4,
                imported: 3,
                skipped: 1,
            }
        );
        assert_eq!(store.profiles().len(), 4);
        assert!(store.get("imp0").is_none());
        assert_eq!(store.get("imp1").unwrap().name, "192.168.31.254");
        assert_eq!(store.get("imp2").unwrap().name, "Diff Port");
        assert_eq!(store.get("imp3").unwrap().name, "Diff User");
    }

    #[test]
    fn import_keeps_same_alias_with_different_host_and_disambiguates() {
        let dir = TempDir::new("import_name");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));
        store.upsert(sample_profile("existing", "Production", "old.example.com"));

        let mut same_name = sample_profile("imp1", "PRODUCTION", "new.example.com");
        same_name.username = "other".into();
        same_name.port = 2200;

        let report = store.import_ssh_config_report(vec![same_name.clone()]);
        assert_eq!(
            report,
            SshImportReport {
                parsed: 1,
                imported: 1,
                skipped: 0,
            }
        );
        assert_eq!(store.profiles().len(), 2);
        assert_eq!(store.get("existing").unwrap().name, "Production");
        assert_eq!(
            store.get("imp1").unwrap().name,
            "PRODUCTION (other@new.example.com:2200)"
        );

        let reimport = store.import_ssh_config_report(vec![same_name]);
        assert_eq!(
            reimport,
            SshImportReport {
                parsed: 1,
                imported: 0,
                skipped: 1,
            }
        );
        assert_eq!(store.profiles().len(), 2);
    }

    #[test]
    fn import_skips_exact_duplicate_with_normalized_host_name_and_key_path() {
        let dir = TempDir::new("import_exact_norm");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));
        let mut existing = sample_profile("existing", "  Lab Box ", "Example.COM");
        existing.auth = SshAuthMethod::PrivateKey {
            key_path: PathBuf::from(r"C:\Users\alice\.ssh\id_ed25519"),
        };
        store.upsert(existing);

        let mut dup = sample_profile("dup", "lab box", " example.com ");
        dup.auth = SshAuthMethod::PrivateKey {
            key_path: PathBuf::from("C:/Users/alice/.ssh/./id_ed25519/"),
        };

        let report = store.import_ssh_config_report(vec![dup]);
        assert_eq!(
            report,
            SshImportReport {
                parsed: 1,
                imported: 0,
                skipped: 1,
            }
        );
        assert_eq!(store.profiles().len(), 1);
    }

    #[test]
    fn import_keeps_and_disambiguates_same_alias_different_user_and_port() {
        let dir = TempDir::new("import_same_alias_endpoint");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let mut git = sample_profile("p1", "192.168.31.254", "192.168.31.254");
        git.username = "git".into();
        git.port = 2222;
        let mut nqcpn = sample_profile("p2", "192.168.31.254", "192.168.31.254");
        nqcpn.username = "nqcpn".into();
        nqcpn.port = 49999;

        let report = store.import_ssh_config_report(vec![git.clone(), nqcpn.clone()]);
        assert_eq!(
            report,
            SshImportReport {
                parsed: 2,
                imported: 2,
                skipped: 0,
            }
        );
        let names: Vec<&str> = store.profiles().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["192.168.31.254 (git:2222)", "192.168.31.254 (nqcpn:49999)"]
        );

        let reimport = store.import_ssh_config_report(vec![git, nqcpn]);
        assert_eq!(
            reimport,
            SshImportReport {
                parsed: 2,
                imported: 0,
                skipped: 2,
            }
        );
        assert_eq!(store.profiles().len(), 2);
    }

    #[test]
    fn import_keeps_raspihub_and_disambiguated_ip_aliases_and_is_idempotent() {
        let dir = TempDir::new("import_combined");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let mut raspihub = sample_profile("r", "raspihub", "192.168.31.254");
        raspihub.username = "nqcpn".into();
        raspihub.port = 49999;
        let mut ip_git = sample_profile("g", "192.168.31.254", "192.168.31.254");
        ip_git.username = "git".into();
        ip_git.port = 2222;
        let mut ip_nqcpn = sample_profile("n", "192.168.31.254", "192.168.31.254");
        ip_nqcpn.username = "nqcpn".into();
        ip_nqcpn.port = 49999;

        let batch = vec![raspihub, ip_git, ip_nqcpn];
        let first = store.import_ssh_config_report(batch.clone());
        assert_eq!(
            first,
            SshImportReport {
                parsed: 3,
                imported: 3,
                skipped: 0,
            }
        );
        let names: Vec<&str> = store.profiles().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "raspihub",
                "192.168.31.254 (git:2222)",
                "192.168.31.254 (nqcpn:49999)",
            ]
        );

        let second = store.import_ssh_config_report(batch);
        assert_eq!(
            second,
            SshImportReport {
                parsed: 3,
                imported: 0,
                skipped: 3,
            }
        );
    }

    #[test]
    fn import_disambiguates_same_alias_and_endpoint_with_different_auth() {
        let dir = TempDir::new("import_auth_pw_vs_key");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let pw = sample_profile("a", "box", "box.local");
        let mut key = sample_profile("b", "box", "box.local");
        key.auth = SshAuthMethod::PrivateKey {
            key_path: PathBuf::from("/home/alice/.ssh/id_ed25519"),
        };

        let batch = vec![pw, key];
        assert_eq!(
            store.import_ssh_config_report(batch.clone()),
            SshImportReport {
                parsed: 2,
                imported: 2,
                skipped: 0,
            }
        );
        let names: Vec<&str> = store.profiles().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["box (alice:22, password)", "box (alice:22, id_ed25519)"]
        );
        assert_eq!(
            store.import_ssh_config_report(batch),
            SshImportReport {
                parsed: 2,
                imported: 0,
                skipped: 2,
            }
        );
    }

    #[test]
    fn import_disambiguates_different_identity_file_basenames_and_same_basename_paths() {
        let dir = TempDir::new("import_auth_keys");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let mut work_key = sample_profile("w", "gitbox", "git.local");
        work_key.auth = SshAuthMethod::PrivateKey {
            key_path: PathBuf::from("/home/alice/.ssh/id_work"),
        };
        let mut personal_key = sample_profile("p", "gitbox", "git.local");
        personal_key.auth = SshAuthMethod::PrivateKey {
            key_path: PathBuf::from("/home/alice/.ssh/id_personal"),
        };

        let batch1 = vec![work_key, personal_key];
        assert_eq!(
            store.import_ssh_config_report(batch1.clone()),
            SshImportReport {
                parsed: 2,
                imported: 2,
                skipped: 0,
            }
        );
        let names1: Vec<&str> = store.profiles().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names1,
            vec![
                "gitbox (alice:22, id_work)",
                "gitbox (alice:22, id_personal)",
            ]
        );
        assert_eq!(
            store.import_ssh_config_report(batch1),
            SshImportReport {
                parsed: 2,
                imported: 0,
                skipped: 2,
            }
        );

        let mut dir_a = sample_profile("da", "mirror", "mirror.local");
        dir_a.auth = SshAuthMethod::PrivateKey {
            key_path: PathBuf::from("/work/id_ed25519"),
        };
        let mut dir_b = sample_profile("db", "mirror", "mirror.local");
        dir_b.auth = SshAuthMethod::PrivateKey {
            key_path: PathBuf::from("/personal/id_ed25519"),
        };

        let batch2 = vec![dir_a, dir_b];
        assert_eq!(
            store.import_ssh_config_report(batch2.clone()),
            SshImportReport {
                parsed: 2,
                imported: 2,
                skipped: 0,
            }
        );
        let names2: Vec<&str> = store.profiles()[2..]
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(
            names2,
            vec![
                "mirror (alice:22, /work/id_ed25519)",
                "mirror (alice:22, /personal/id_ed25519)",
            ]
        );
        assert_eq!(
            store.import_ssh_config_report(batch2),
            SshImportReport {
                parsed: 2,
                imported: 0,
                skipped: 2,
            }
        );
    }

    #[test]
    fn import_keeps_different_aliases_with_same_endpoint_and_different_identity_file() {
        let dir = TempDir::new("import_diff_alias_diff_key");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let mut a = sample_profile("a", "gh-work", "github.com");
        a.username = "git".into();
        a.auth = SshAuthMethod::PrivateKey {
            key_path: PathBuf::from("/home/alice/.ssh/id_work"),
        };
        let mut b = sample_profile("b", "gh-personal", "github.com");
        b.username = "git".into();
        b.auth = SshAuthMethod::PrivateKey {
            key_path: PathBuf::from("/home/alice/.ssh/id_personal"),
        };

        assert_eq!(
            store.import_ssh_config_report(vec![a, b]),
            SshImportReport {
                parsed: 2,
                imported: 2,
                skipped: 0,
            }
        );
        let names: Vec<&str> = store.profiles().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["gh-work", "gh-personal"]);
    }

    #[test]
    fn import_dedupes_intra_batch_exact_duplicates_without_disambiguating() {
        let dir = TempDir::new("import_intrabatch_dup");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let p1 = sample_profile("a", "unique", "unique.example.com");
        let p2 = sample_profile("b", "UNIQUE", "UNIQUE.EXAMPLE.COM");

        assert_eq!(
            store.import_ssh_config_report(vec![p1, p2]),
            SshImportReport {
                parsed: 2,
                imported: 1,
                skipped: 1,
            }
        );
        assert_eq!(store.profiles().len(), 1);
        assert_eq!(store.profiles()[0].name, "unique");
    }

    #[test]
    fn import_with_existing_raw_alias_skips_matching_and_disambiguates_new() {
        let dir = TempDir::new("import_existing_raw");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let mut raw = sample_profile("raw", "192.168.31.254", "192.168.31.254");
        raw.username = "git".into();
        raw.port = 2222;
        store.upsert(raw.clone());

        let mut second = sample_profile("second", "192.168.31.254", "192.168.31.254");
        second.username = "nqcpn".into();
        second.port = 49999;

        let batch = vec![raw, second];
        assert_eq!(
            store.import_ssh_config_report(batch.clone()),
            SshImportReport {
                parsed: 2,
                imported: 1,
                skipped: 1,
            }
        );
        let names: Vec<&str> = store.profiles().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["192.168.31.254", "192.168.31.254 (nqcpn:49999)"]
        );

        assert_eq!(
            store.import_ssh_config_report(batch),
            SshImportReport {
                parsed: 2,
                imported: 0,
                skipped: 2,
            }
        );
    }

    #[test]
    fn import_adding_third_entry_to_disambiguated_alias_skips_first_two() {
        let dir = TempDir::new("import_third_entry");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));

        let mut git = sample_profile("p1", "192.168.31.254", "192.168.31.254");
        git.username = "git".into();
        git.port = 2222;
        let mut nqcpn = sample_profile("p2", "192.168.31.254", "192.168.31.254");
        nqcpn.username = "nqcpn".into();
        nqcpn.port = 49999;
        let mut root = sample_profile("p3", "192.168.31.254", "192.168.31.254");
        root.username = "root".into();
        root.port = 22;

        assert_eq!(
            store.import_ssh_config_report(vec![git.clone(), nqcpn.clone()]),
            SshImportReport {
                parsed: 2,
                imported: 2,
                skipped: 0,
            }
        );
        assert_eq!(
            store.import_ssh_config_report(vec![git, nqcpn, root]),
            SshImportReport {
                parsed: 3,
                imported: 1,
                skipped: 2,
            }
        );
        let names: Vec<&str> = store.profiles().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "192.168.31.254 (git:2222)",
                "192.168.31.254 (nqcpn:49999)",
                "192.168.31.254 (root:22)",
            ]
        );
    }

    #[test]
    fn import_end_to_end_from_parse_ssh_config_str_and_reimport() {
        let dir = TempDir::new("import_e2e");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));
        let config = "\
Host raspihub
  HostName 192.168.31.254
  User nqcpn
  Port 49999

Host 192.168.31.254
  HostName 192.168.31.254
  User git
  Port 2222

Host 192.168.31.254
  HostName 192.168.31.254
  User nqcpn
  Port 49999

Host standalone
  HostName standalone.example.com
  User deploy
  Port 22
";
        let first_parsed = parse_ssh_config_str(config, None);
        assert_eq!(
            store.import_ssh_config_report(first_parsed),
            SshImportReport {
                parsed: 4,
                imported: 4,
                skipped: 0,
            }
        );
        let names: Vec<&str> = store.profiles().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "raspihub",
                "192.168.31.254 (git:2222)",
                "192.168.31.254 (nqcpn:49999)",
                "standalone",
            ]
        );

        let second_parsed = parse_ssh_config_str(config, None);
        assert_eq!(
            store.import_ssh_config_report(second_parsed),
            SshImportReport {
                parsed: 4,
                imported: 0,
                skipped: 4,
            }
        );
    }

    #[test]
    fn import_assigns_unique_ids_even_when_provided_ids_collide() {
        let dir = TempDir::new("import_ids");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));
        store.upsert(sample_profile("prod", "Prod", "prod.example.com"));

        let new1 = sample_profile("prod", "Prod Staging", "staging.example.com");
        let new2 = sample_profile("", "Fresh Box", "fresh.example.com");
        let new3 = sample_profile("", "Fresh Box Two", "fresh2.example.com");

        let added = store.import_ssh_config(vec![new1, new2, new3]);
        assert_eq!(added, 3);
        assert_eq!(store.profiles().len(), 4);
        let ids: std::collections::HashSet<&str> =
            store.profiles().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids.len(), 4, "all ids must be unique: {ids:?}");
        assert!(ids.iter().all(|id| !id.is_empty()));
        // Original entry untouched.
        assert_eq!(store.get("prod").unwrap().name, "Prod");
    }

    #[test]
    fn import_persists_after_save() {
        let dir = TempDir::new("import_save");
        let path = dir.path.join("profiles.toml");
        let mut store = ProfileStore::load(path.clone());
        let added = store.import_ssh_config(vec![sample_profile("", "Fresh", "fresh.example.com")]);
        assert_eq!(added, 1);
        store.save().unwrap();

        let reloaded = ProfileStore::load(path);
        assert_eq!(reloaded.profiles().len(), 1);
        assert_eq!(reloaded.profiles()[0].host, "fresh.example.com");
    }

    #[test]
    fn default_config_path_ends_with_termc_profiles_toml() {
        let path = ProfileStore::default_config_path();
        assert!(path.ends_with(Path::new("Termc").join("profiles.toml")));
    }

    #[test]
    fn reexports_are_reachable() {
        // Compile-time reachability check for the public re-exports.
        let _ = default_known_hosts_path();
        let _ = default_ssh_config_path();
        let _ = format_host_pattern("h", 22);
        let _ = std::any::type_name::<HostKeyCheck>();
        let _ = std::any::type_name::<KeyringCredentialStore>();
        let _ = std::any::type_name::<MemoryCredentialStore>();
        let _ = check_known_host as fn(&Path, &str, u16, &str, &str, &str) -> HostKeyCheck;
        let _ = trust_known_host as fn(&Path, &str, u16, &str, &str) -> Result<(), String>;
        let _ = load_default_ssh_config as fn() -> Result<Vec<SshProfile>, String>;
        let _ = parse_ssh_config_str as fn(&str, Option<&Path>) -> Vec<SshProfile>;
    }
}
