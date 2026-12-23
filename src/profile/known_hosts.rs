//! OpenSSH `known_hosts` verification and trust-on-first-use helpers.
//!
//! `known_hosts` lines have the shape `<patterns> <algorithm> <base64-key> [comment]`
//! where `<patterns>` is a comma-separated list of host patterns, either plain
//! (`host`, `[host]:port`) or hashed (`|1|<salt>|<hash>`). Lines may also be marked
//! with `@revoked` or `@cert-authority`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Outcome of checking a presented host key against a `known_hosts` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyCheck {
    /// The `(host, port, algorithm)` entry exists and carries the same public key.
    Trusted,
    /// No entry exists for this `(host, port, algorithm)` pair.
    Unknown {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
    },
    /// An entry exists for this `(host, port, algorithm)` but with a different key.
    Mismatch {
        host: String,
        port: u16,
        algorithm: String,
        expected_key_base64: String,
        actual_fingerprint: String,
    },
}

/// Default `known_hosts` location: `~/.ssh/known_hosts`.
pub fn default_known_hosts_path() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".ssh").join("known_hosts"))
}

/// Render the `known_hosts` host pattern for `host` reachable on `port`.
///
/// Port 22 (the SSH default) is written bare; any other port uses the
/// OpenSSH `[host]:port` form.
pub fn format_host_pattern(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    }
}

/// A parsed, usable `known_hosts` entry (decorated and hashed lines are skipped).
struct Entry<'a> {
    patterns: &'a str,
    algorithm: &'a str,
    key_base64: &'a str,
}

/// Parse one `known_hosts` line into an [`Entry`], or `None` if the line should be
/// ignored (blank, comment, `@revoked`/`@cert-authority`, hashed `|1|...`, malformed).
fn parse_line(line: &str) -> Option<Entry<'_>> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('@') {
        return None;
    }

    let mut fields = trimmed.split_whitespace();
    let patterns = fields.next()?;
    let algorithm = fields.next()?;
    let key_base64 = fields.next()?;

    // Hashed host names (`|1|<salt>|<hash>`) cannot be matched without the
    // hash state; skip them safely rather than guessing.
    if patterns.starts_with('|') {
        return None;
    }

    Some(Entry {
        patterns,
        algorithm,
        key_base64,
    })
}

/// Whether a `known_hosts` pattern list contains an exact (case-insensitive)
/// match for `host_pattern`.
fn pattern_matches(patterns: &str, host_pattern: &str) -> bool {
    let target = host_pattern.to_ascii_lowercase();
    patterns
        .split(',')
        .any(|pattern| pattern.eq_ignore_ascii_case(&target))
}

/// Check whether the presented host key is trusted, unknown, or a mismatch.
///
/// - A missing `known_hosts` file (or one without a matching entry) yields
///   [`HostKeyCheck::Unknown`].
/// - A matching `host + algorithm` entry with the same `key_base64` yields
///   [`HostKeyCheck::Trusted`].
/// - A matching `host + algorithm` entry with a different `key_base64` yields
///   [`HostKeyCheck::Mismatch`]; if several entries exist for the same pair and
///   any of them matches, the key is trusted.
pub fn check_known_host(
    path: &Path,
    host: &str,
    port: u16,
    algorithm: &str,
    key_base64: &str,
    fingerprint: &str,
) -> HostKeyCheck {
    let unknown = || HostKeyCheck::Unknown {
        host: host.to_string(),
        port,
        algorithm: algorithm.to_string(),
        fingerprint: fingerprint.to_string(),
    };

    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(_) => return unknown(),
    };

    let host_pattern = format_host_pattern(host, port);
    let algorithm_lower = algorithm.to_ascii_lowercase();
    let mut mismatch_key: Option<String> = None;

    for line in content.lines() {
        let Some(entry) = parse_line(line) else {
            continue;
        };
        if !entry.algorithm.eq_ignore_ascii_case(&algorithm_lower) {
            continue;
        }
        if !pattern_matches(entry.patterns, &host_pattern) {
            continue;
        }
        if entry.key_base64 == key_base64 {
            return HostKeyCheck::Trusted;
        }
        if mismatch_key.is_none() {
            mismatch_key = Some(entry.key_base64.to_string());
        }
    }

    match mismatch_key {
        Some(expected_key_base64) => HostKeyCheck::Mismatch {
            host: host.to_string(),
            port,
            algorithm: algorithm.to_string(),
            expected_key_base64,
            actual_fingerprint: fingerprint.to_string(),
        },
        None => unknown(),
    }
}

/// Trust `key_base64` for `(host, port, algorithm)`, writing it into `path`.
///
/// Creates parent directories as needed. Any existing entry for the exact same
/// host pattern and algorithm is removed first (so re-trusting a changed key
/// replaces the stale one rather than accumulating conflicts), and the new
/// `<pattern> <algorithm> <key_base64>\n` line is appended. Unrelated lines are
/// preserved verbatim.
pub fn trust_known_host(
    path: &Path,
    host: &str,
    port: u16,
    algorithm: &str,
    key_base64: &str,
) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "failed to create known_hosts directory '{}': {err}",
                parent.display()
            )
        })?;
    }

    let pattern = format_host_pattern(host, port);
    let existing = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(format!(
                "failed to read known_hosts '{}': {err}",
                path.display()
            ));
        }
    };

    // Keep every line that is not an entry for this exact (pattern, algorithm).
    let mut kept = String::with_capacity(existing.len() + 64);
    for line in existing.lines() {
        // Lines carrying an entry for this exact `(pattern, algorithm)` pair
        // are dropped and re-added below; unrelated entries are preserved.
        let replace = parse_line(line).is_some_and(|entry| {
            entry.algorithm.eq_ignore_ascii_case(algorithm)
                && entry
                    .patterns
                    .split(',')
                    .any(|p| p.eq_ignore_ascii_case(&pattern))
        });
        if !replace {
            kept.push_str(line);
            kept.push('\n');
        }
    }

    kept.push_str(&pattern);
    kept.push(' ');
    kept.push_str(algorithm);
    kept.push(' ');
    kept.push_str(key_base64);
    kept.push('\n');

    // Truncate-and-write in place: atomic enough for a single-user config file
    // and avoids cross-platform rename-over-existing quirks on Windows.
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|err| format!("failed to open known_hosts '{}': {err}", path.display()))?;
    file.write_all(kept.as_bytes())
        .map_err(|err| format!("failed to write known_hosts '{}': {err}", path.display()))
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
                "termc_known_hosts_test_{label}_{}_{n}",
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

    const ALGO: &str = "ssh-ed25519";
    const KEY_A: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIExampleKeyA";
    const KEY_B: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIExampleKeyB";

    #[test]
    fn format_host_pattern_default_port_is_bare() {
        assert_eq!(format_host_pattern("example.com", 22), "example.com");
        assert_eq!(format_host_pattern("Example.Com", 22), "Example.Com");
    }

    #[test]
    fn format_host_pattern_custom_port_is_bracketed() {
        assert_eq!(
            format_host_pattern("example.com", 2222),
            "[example.com]:2222"
        );
        assert_eq!(format_host_pattern("127.0.0.1", 2200), "[127.0.0.1]:2200");
    }

    #[test]
    fn missing_file_is_unknown() {
        let dir = TempDir::new("missing");
        let path = dir.path.join("known_hosts");
        let check = check_known_host(&path, "example.com", 22, ALGO, KEY_A, "SHA256:abc");
        assert_eq!(
            check,
            HostKeyCheck::Unknown {
                host: "example.com".into(),
                port: 22,
                algorithm: ALGO.into(),
                fingerprint: "SHA256:abc".into(),
            }
        );
    }

    #[test]
    fn empty_file_is_unknown() {
        let dir = TempDir::new("empty");
        fs::create_dir_all(&dir.path).unwrap();
        let path = dir.path.join("known_hosts");
        fs::write(&path, "").unwrap();
        let check = check_known_host(&path, "example.com", 22, ALGO, KEY_A, "SHA256:abc");
        assert!(matches!(check, HostKeyCheck::Unknown { .. }));
    }

    #[test]
    fn trust_then_check_is_trusted() {
        let dir = TempDir::new("trust");
        let path = dir.path.join(".ssh").join("known_hosts");
        trust_known_host(&path, "example.com", 22, ALGO, KEY_A).unwrap();
        let check = check_known_host(&path, "example.com", 22, ALGO, KEY_A, "SHA256:abc");
        assert_eq!(check, HostKeyCheck::Trusted);
    }

    #[test]
    fn trust_creates_parent_directories() {
        let dir = TempDir::new("parents");
        let path = dir.path.join("nested").join("deeper").join("known_hosts");
        trust_known_host(&path, "example.com", 22, ALGO, KEY_A).unwrap();
        assert!(path.exists());
        assert_eq!(
            check_known_host(&path, "example.com", 22, ALGO, KEY_A, "fp"),
            HostKeyCheck::Trusted
        );
    }

    #[test]
    fn changed_key_is_mismatch() {
        let dir = TempDir::new("mismatch");
        let path = dir.path.join("known_hosts");
        trust_known_host(&path, "example.com", 22, ALGO, KEY_A).unwrap();

        let check = check_known_host(&path, "example.com", 22, ALGO, KEY_B, "SHA256:new");
        assert_eq!(
            check,
            HostKeyCheck::Mismatch {
                host: "example.com".into(),
                port: 22,
                algorithm: ALGO.into(),
                expected_key_base64: KEY_A.into(),
                actual_fingerprint: "SHA256:new".into(),
            }
        );
    }

    #[test]
    fn different_algorithm_same_host_is_unknown() {
        let dir = TempDir::new("algo");
        let path = dir.path.join("known_hosts");
        trust_known_host(&path, "example.com", 22, ALGO, KEY_A).unwrap();

        let check = check_known_host(&path, "example.com", 22, "ssh-rsa", KEY_B, "SHA256:rsa");
        assert!(matches!(check, HostKeyCheck::Unknown { .. }));
    }

    #[test]
    fn non_default_port_roundtrips_bracketed_pattern() {
        let dir = TempDir::new("port");
        let path = dir.path.join("known_hosts");
        trust_known_host(&path, "example.com", 2222, ALGO, KEY_A).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.starts_with("[example.com]:2222 ssh-ed25519 "));

        // Same host on port 22 is a different entry and must not match.
        assert!(matches!(
            check_known_host(&path, "example.com", 22, ALGO, KEY_A, "fp"),
            HostKeyCheck::Unknown { .. }
        ));
        assert_eq!(
            check_known_host(&path, "example.com", 2222, ALGO, KEY_A, "fp"),
            HostKeyCheck::Trusted
        );
    }

    #[test]
    fn matching_is_case_insensitive() {
        let dir = TempDir::new("case");
        let path = dir.path.join("known_hosts");
        fs::write(&path, format!("EXAMPLE.COM {ALGO} {KEY_A}\n")).unwrap();

        assert_eq!(
            check_known_host(&path, "example.com", 22, ALGO, KEY_A, "fp"),
            HostKeyCheck::Trusted
        );
    }

    #[test]
    fn comma_separated_patterns_match_any() {
        let dir = TempDir::new("multi");
        let path = dir.path.join("known_hosts");
        fs::write(&path, format!("a.example,b.example {ALGO} {KEY_A}\n")).unwrap();

        assert_eq!(
            check_known_host(&path, "b.example", 22, ALGO, KEY_A, "fp"),
            HostKeyCheck::Trusted
        );
        assert!(matches!(
            check_known_host(&path, "c.example", 22, ALGO, KEY_A, "fp"),
            HostKeyCheck::Unknown { .. }
        ));
    }

    #[test]
    fn ignores_comments_blank_lines_and_decorated_entries() {
        let dir = TempDir::new("decorated");
        let path = dir.path.join("known_hosts");
        let content = format!(
            "# a comment\nexample.com {ALGO} {KEY_A}\n\n\
             @revoked example.com {ALGO} {KEY_B}\n\
             @cert-authority example.com {ALGO} {KEY_B}\n"
        );
        fs::write(&path, content).unwrap();

        // The plain entry is trusted.
        assert_eq!(
            check_known_host(&path, "example.com", 22, ALGO, KEY_A, "fp"),
            HostKeyCheck::Trusted
        );

        // The @revoked / @cert-authority lines are ignored: unknown alg on host.
        assert!(matches!(
            check_known_host(&path, "example.com", 22, "ssh-rsa", KEY_B, "fp"),
            HostKeyCheck::Unknown { .. }
        ));
    }

    #[test]
    fn revoked_only_host_is_unknown_not_mismatch() {
        let dir = TempDir::new("revoked_only");
        let path = dir.path.join("known_hosts");
        fs::write(&path, format!("@revoked example.com {ALGO} {KEY_A}\n")).unwrap();

        let check = check_known_host(&path, "example.com", 22, ALGO, KEY_A, "fp");
        assert!(matches!(check, HostKeyCheck::Unknown { .. }));
    }

    #[test]
    fn hashed_lines_are_skipped_safely() {
        let dir = TempDir::new("hashed");
        let path = dir.path.join("known_hosts");
        fs::write(
            &path,
            format!("|1|abcdefghijklmnopqrstuvwxyz=|1234567890abcdef {ALGO} {KEY_A}\n"),
        )
        .unwrap();

        let check = check_known_host(&path, "example.com", 22, ALGO, KEY_A, "fp");
        assert!(matches!(check, HostKeyCheck::Unknown { .. }));
    }

    #[test]
    fn comments_and_optional_comment_field_are_tolerated() {
        let dir = TempDir::new("comment_field");
        let path = dir.path.join("known_hosts");
        fs::write(
            &path,
            format!("example.com {ALGO} {KEY_A} user@host key comment\n"),
        )
        .unwrap();

        assert_eq!(
            check_known_host(&path, "example.com", 22, ALGO, KEY_A, "fp"),
            HostKeyCheck::Trusted
        );
    }

    #[test]
    fn malformed_lines_are_ignored() {
        let dir = TempDir::new("malformed");
        let path = dir.path.join("known_hosts");
        fs::write(
            &path,
            format!("just-one-field\nexample.com {ALGO}\nexample.com {ALGO} {KEY_A}\n"),
        )
        .unwrap();

        assert_eq!(
            check_known_host(&path, "example.com", 22, ALGO, KEY_A, "fp"),
            HostKeyCheck::Trusted
        );
    }

    #[test]
    fn retrust_replaces_conflicting_entry_and_preserves_others() {
        let dir = TempDir::new("retrust");
        let path = dir.path.join("known_hosts");
        trust_known_host(&path, "other.example", 22, ALGO, KEY_B).unwrap();
        trust_known_host(&path, "example.com", 22, ALGO, KEY_A).unwrap();
        trust_known_host(&path, "example.com", 2222, ALGO, KEY_B).unwrap();

        // Re-trust example.com:22 with the new key.
        trust_known_host(&path, "example.com", 22, ALGO, KEY_B).unwrap();

        // New key is now trusted and old key mismatches.
        assert_eq!(
            check_known_host(&path, "example.com", 22, ALGO, KEY_B, "fp"),
            HostKeyCheck::Trusted
        );
        assert!(matches!(
            check_known_host(&path, "example.com", 22, ALGO, KEY_A, "fp"),
            HostKeyCheck::Mismatch { .. }
        ));

        // Unrelated entries are preserved.
        assert_eq!(
            check_known_host(&path, "other.example", 22, ALGO, KEY_B, "fp"),
            HostKeyCheck::Trusted
        );
        assert_eq!(
            check_known_host(&path, "example.com", 2222, ALGO, KEY_B, "fp"),
            HostKeyCheck::Trusted
        );

        let content = fs::read_to_string(&path).unwrap();
        let example_lines = content
            .lines()
            .filter(|l| l.starts_with("example.com "))
            .count();
        assert_eq!(
            example_lines, 1,
            "stale entry should be replaced: {content}"
        );
    }

    #[test]
    fn multiple_entries_for_same_host_and_algo_trust_if_any_matches() {
        let dir = TempDir::new("dup");
        let path = dir.path.join("known_hosts");
        fs::write(
            &path,
            format!("example.com {ALGO} {KEY_A}\nexample.com {ALGO} {KEY_B}\n"),
        )
        .unwrap();

        assert_eq!(
            check_known_host(&path, "example.com", 22, ALGO, KEY_A, "fp"),
            HostKeyCheck::Trusted
        );
        assert_eq!(
            check_known_host(&path, "example.com", 22, ALGO, KEY_B, "fp"),
            HostKeyCheck::Trusted
        );
    }

    #[test]
    fn default_known_hosts_path_ends_with_ssh_known_hosts() {
        if let Some(path) = default_known_hosts_path() {
            assert!(path.ends_with(Path::new(".ssh").join("known_hosts")));
        }
    }
}
