//! SSH profile store: persisted connection metadata, `~/.ssh/config` importer,
//! OS credential-store wrapper, and `known_hosts` verification.
//!
//! Secrets (passwords, private-key passphrases) are **never** stored in
//! [`SshProfile`] or the `profiles.toml` file. They live in a
//! [`CredentialStore`] keyed by the profile `id`.
#![allow(dead_code)]

pub mod credentials;
pub mod known_hosts;
pub mod ssh_config;

#[allow(unused_imports)]
pub use credentials::{CredentialStore, KeyringCredentialStore, MemoryCredentialStore};
#[allow(unused_imports)]
pub use known_hosts::{
    HostKeyCheck, check_known_host, default_known_hosts_path, format_host_pattern, trust_known_host,
};
#[allow(unused_imports)]
pub use ssh_config::{default_ssh_config_path, load_default_ssh_config, parse_ssh_config_str};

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
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// All profiles in insertion order.
    pub fn profiles(&self) -> &[SshProfile] {
        &self.profiles
    }

    /// Find a profile by its id.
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
    pub fn filter(&self, query: &str, group: Option<&str>) -> Vec<&SshProfile> {
        let needle = query.trim().to_lowercase();
        self.profiles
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
    /// An imported profile is skipped when an existing profile already matches
    /// it by `(host, port, username)` (host compared case-insensitively) or by
    /// `name` (case-insensitive). Newly added profiles receive an id guaranteed
    /// not to collide with any existing id. Returns the number added.
    pub fn import_ssh_config(&mut self, imported: Vec<SshProfile>) -> usize {
        let mut added = 0;
        for mut profile in imported {
            if self.contains_equivalent(&profile) {
                continue;
            }
            let taken: std::collections::HashSet<String> =
                self.profiles.iter().map(|p| p.id.clone()).collect();
            profile.id = unique_id_avoiding(&profile.id, &profile.name, &taken);
            self.profiles.push(profile);
            added += 1;
        }
        added
    }

    fn contains_equivalent(&self, candidate: &SshProfile) -> bool {
        let candidate_name = candidate.name.to_ascii_lowercase();
        let candidate_host = candidate.host.to_ascii_lowercase();
        self.profiles.iter().any(|existing| {
            (existing.host.eq_ignore_ascii_case(&candidate_host)
                && existing.port == candidate.port
                && existing.username == candidate.username)
                || existing.name.eq_ignore_ascii_case(&candidate_name)
        })
    }

    fn generate_unique_id(&self, name: &str) -> String {
        let taken: std::collections::HashSet<String> =
            self.profiles.iter().map(|p| p.id.clone()).collect();
        unique_id_avoiding("", name, &taken)
    }
}

/// Produce a slug id from `name` (or `preferred` when non-empty) that is not in
/// `taken`, appending `-2`, `-3`, ... on collision.
fn unique_id_avoiding(
    preferred: &str,
    name: &str,
    taken: &std::collections::HashSet<String>,
) -> String {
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

/// Lowercase ASCII slug; non-alphanumeric runs collapse to a single `-`.
fn slugify(input: &str) -> String {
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
    fn import_dedupes_by_host_port_username_case_insensitively() {
        let dir = TempDir::new("import_dedupe");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));
        let mut existing = sample_profile("existing", "Existing", "Example.COM");
        existing.username = "alice".into();
        existing.port = 22;
        store.upsert(existing);

        let mut same_endpoint = sample_profile("imp1", "Different Name", "example.com");
        same_endpoint.username = "alice".into();
        same_endpoint.port = 22;

        let mut different_port = sample_profile("imp2", "Diff Port", "example.com");
        different_port.username = "alice".into();
        different_port.port = 2222;

        let mut different_user = sample_profile("imp3", "Diff User", "example.com");
        different_user.username = "bob".into();
        different_user.port = 22;

        let added = store.import_ssh_config(vec![same_endpoint, different_port, different_user]);
        assert_eq!(added, 2);
        assert_eq!(store.profiles().len(), 3);
        assert!(store.get("imp1").is_none());
        assert!(store.get("imp2").is_some());
        assert!(store.get("imp3").is_some());
    }

    #[test]
    fn import_dedupes_by_name_case_insensitively() {
        let dir = TempDir::new("import_name");
        let mut store = ProfileStore::load(dir.path.join("profiles.toml"));
        store.upsert(sample_profile("existing", "Production", "old.example.com"));

        let mut same_name = sample_profile("imp1", "PRODUCTION", "new.example.com");
        same_name.username = "other".into();
        same_name.port = 2200;

        let added = store.import_ssh_config(vec![same_name]);
        assert_eq!(added, 0);
        assert_eq!(store.profiles().len(), 1);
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
