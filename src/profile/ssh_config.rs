//! Parser for OpenSSH client configuration files (`~/.ssh/config`).
//!
//! Supported directives inside `Host` blocks:
//! - `HostName`, `Port`, `User`, `IdentityFile`, `ServerAliveInterval`
//!
//! Syntax handled: `#` comments, `Key Value` and `Key=Value`, quoted values,
//! multiple patterns per `Host` line, and global defaults declared in `Host *`
//! blocks. Wildcard and negated patterns (`*`, `?`, `!`) never produce a
//! profile; a `Host *` block only contributes defaults to concrete blocks.

use std::path::{Path, PathBuf};

use super::{SshAuthMethod, SshProfile};

/// Default OpenSSH client config location: `~/.ssh/config`.
pub fn default_ssh_config_path() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".ssh").join("config"))
}

/// Raw values collected for a single `Host` block.
#[derive(Debug, Default, Clone)]
struct RawBlock {
    /// All patterns listed on the `Host` line.
    patterns: Vec<String>,
    host_name: Option<String>,
    port: Option<u16>,
    user: Option<String>,
    identity_file: Option<String>,
    server_alive_interval: Option<u64>,
}

/// Values inherited from `Host *` blocks (and anything outside a block).
#[derive(Debug, Default, Clone)]
struct Defaults {
    port: Option<u16>,
    user: Option<String>,
    identity_file: Option<String>,
    server_alive_interval: Option<u64>,
}

/// A single logical directive line: `(key_lowercase, value)`.
fn parse_directive(line: &str) -> Option<(String, String)> {
    // Strip a comment only when `#` begins a token outside quotes. OpenSSH treats
    // `#` as a comment start anywhere outside quotes; a simple quote-aware scan
    // matches that behavior for realistic configs.
    let mut uncommented = String::with_capacity(line.len());
    let mut quote: Option<char> = None;
    for ch in line.chars() {
        match (quote, ch) {
            (None, '#') => break,
            (None, '"' | '\'') => {
                quote = Some(ch);
                uncommented.push(ch);
            }
            (Some(q), c) if c == q => {
                quote = None;
                uncommented.push(c);
            }
            _ => uncommented.push(ch),
        }
    }

    let trimmed = uncommented.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Split into keyword and value on the first `=` or run of whitespace.
    let split_at = trimmed
        .find(|c: char| c == '=' || c.is_whitespace())
        .unwrap_or(trimmed.len());
    let key = trimmed[..split_at].trim();
    if key.is_empty() {
        return None;
    }

    let mut rest = trimmed[split_at..].trim_start();
    if let Some(after_eq) = rest.strip_prefix('=') {
        rest = after_eq.trim_start();
    }

    let value = unquote(rest.trim());
    if value.is_empty() {
        return None;
    }
    Some((key.to_ascii_lowercase(), value))
}

/// Remove surrounding matching quotes from a value (if present).
fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0] as char;
        let last = bytes[bytes.len() - 1] as char;
        if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

/// A `Host` line may carry several patterns, some quoted.
fn parse_host_patterns(value: &str) -> Vec<String> {
    let mut patterns = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for ch in value.chars() {
        match (quote, ch) {
            (None, '"' | '\'') => quote = Some(ch),
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => current.push(c),
            (None, c) if c.is_whitespace() => {
                if !current.is_empty() {
                    patterns.push(std::mem::take(&mut current));
                }
            }
            (None, c) => current.push(c),
        }
    }
    if !current.is_empty() {
        patterns.push(current);
    }
    patterns
}

/// Whether a pattern is a wildcard (`*`, `?`) or negated (`!`).
fn is_wildcard_or_negated(pattern: &str) -> bool {
    pattern.starts_with('!') || pattern.contains('*') || pattern.contains('?')
}

/// Whether a pattern is the catch-all `Host *` default block.
fn is_global_default(pattern: &str) -> bool {
    pattern == "*" || pattern == "!"
}

/// Expand a leading `~/` or `~\` against `home_dir`.
fn expand_identity_path(raw: &str, home_dir: Option<&Path>) -> String {
    if let Some(home) = home_dir
        && let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
    {
        return home.join(rest).to_string_lossy().into_owned();
    }
    raw.to_string()
}

/// Effective username when no `User` directive applies.
fn fallback_username() -> String {
    if let Ok(user) = std::env::var("USERNAME")
        && !user.trim().is_empty()
    {
        return user;
    }
    if let Ok(user) = std::env::var("USER")
        && !user.trim().is_empty()
    {
        return user;
    }
    "root".to_string()
}

/// Produce a lowercase slug suitable as a profile id from `alias`.
fn slugify(alias: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in alias.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "profile".to_string()
    } else {
        trimmed
    }
}

/// Parse OpenSSH config text into concrete SSH profiles.
///
/// `home_dir` is used to expand a leading `~/` or `~\` in `IdentityFile`
/// values. Wildcard and negated patterns never produce profiles, and defaults
/// from `Host *` blocks are inherited by concrete hosts without overriding
/// host-specific values.
pub fn parse_ssh_config_str(content: &str, home_dir: Option<&Path>) -> Vec<SshProfile> {
    let mut blocks: Vec<RawBlock> = Vec::new();
    let mut current: Option<RawBlock> = None;

    for line in content.lines() {
        let Some((key, value)) = parse_directive(line) else {
            continue;
        };
        match key.as_str() {
            "host" => {
                if let Some(block) = current.take() {
                    blocks.push(block);
                }
                current = Some(RawBlock {
                    patterns: parse_host_patterns(&value),
                    ..RawBlock::default()
                });
            }
            "hostname" => {
                if let Some(block) = current.as_mut() {
                    block.host_name = Some(value);
                }
            }
            "port" => {
                if let Some(block) = current.as_mut()
                    && let Ok(port) = value.parse::<u16>()
                {
                    block.port = Some(port);
                }
            }
            "user" => {
                if let Some(block) = current.as_mut() {
                    block.user = Some(value);
                }
            }
            "identityfile" => {
                if let Some(block) = current.as_mut() {
                    block.identity_file = Some(value);
                }
            }
            "serveraliveinterval" => {
                if let Some(block) = current.as_mut()
                    && let Ok(secs) = value.parse::<u64>()
                {
                    block.server_alive_interval = Some(secs);
                }
            }
            _ => {}
        }
    }
    if let Some(block) = current.take() {
        blocks.push(block);
    }

    // Collect global defaults from `Host *` blocks (first value seen wins, which
    // mirrors OpenSSH's first-match semantics for the common single-global case).
    let mut defaults = Defaults::default();
    for block in &blocks {
        let is_default_block =
            !block.patterns.is_empty() && block.patterns.iter().all(|p| is_global_default(p));
        if !is_default_block {
            continue;
        }
        if defaults.port.is_none() {
            defaults.port = block.port;
        }
        if defaults.user.is_none() {
            defaults.user = block.user.clone();
        }
        if defaults.identity_file.is_none() {
            defaults.identity_file = block.identity_file.clone();
        }
        if defaults.server_alive_interval.is_none() {
            defaults.server_alive_interval = block.server_alive_interval;
        }
    }

    let fallback_user = fallback_username();
    let mut profiles: Vec<SshProfile> = Vec::new();
    let mut used_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    for block in &blocks {
        let is_default_block =
            !block.patterns.is_empty() && block.patterns.iter().all(|p| is_global_default(p));
        if is_default_block {
            continue;
        }

        // Concrete patterns: skip wildcard/negated ones. A block with several
        // concrete aliases yields one profile per alias.
        for alias in &block.patterns {
            if is_wildcard_or_negated(alias) {
                continue;
            }

            let host = block.host_name.clone().unwrap_or_else(|| alias.clone());
            let port = block.port.or(defaults.port).unwrap_or(22);
            let username = block
                .user
                .clone()
                .or_else(|| defaults.user.clone())
                .unwrap_or_else(|| fallback_user.clone());
            let raw_identity = block
                .identity_file
                .clone()
                .or_else(|| defaults.identity_file.clone());
            let auth = match raw_identity {
                Some(raw) => {
                    let expanded = expand_identity_path(&raw, home_dir);
                    SshAuthMethod::PrivateKey {
                        key_path: PathBuf::from(expanded),
                    }
                }
                None => SshAuthMethod::Password,
            };
            let keepalive_secs = block
                .server_alive_interval
                .or(defaults.server_alive_interval)
                .unwrap_or(30);

            let base_id = slugify(alias);
            let mut id = base_id.clone();
            let mut suffix = 2u32;
            while used_ids.contains(&id) {
                id = format!("{base_id}-{suffix}");
                suffix += 1;
            }
            used_ids.insert(id.clone());

            profiles.push(SshProfile {
                id,
                name: alias.clone(),
                group: Some("SSH Config".into()),
                host,
                port,
                username,
                auth,
                keepalive_secs,
            });
        }
    }

    profiles
}

/// Read and parse the default `~/.ssh/config` into profiles.
pub fn load_default_ssh_config() -> Result<Vec<SshProfile>, String> {
    let path = default_ssh_config_path()
        .ok_or_else(|| "could not determine the home directory for ~/.ssh/config".to_string())?;
    let content = std::fs::read_to_string(&path)
        .map_err(|err| format!("failed to read '{}': {err}", path.display()))?;
    Ok(parse_ssh_config_str(&content, dirs::home_dir().as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config() -> &'static str {
        r#"
# global defaults
Host *
    ServerAliveInterval 60
    IdentityFile ~/.ssh/id_global

Host prod
    HostName prod.example.com
    User deploy
    Port 2222

Host staging
    HostName=staging.example.com
    User=ubuntu
    IdentityFile=/etc/ssh/staging_key
    ServerAliveInterval=15

Host plain
    Hostname "plain.example.com"
    User "alice"

Host wild*
    HostName wildcard.example.com
    User nobody

Host !negated
    HostName negated.example.com

Host multi1 multi2
    HostName shared.example.com
    User shared
"#
    }

    fn find<'a>(profiles: &'a [SshProfile], name: &str) -> &'a SshProfile {
        profiles
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("profile '{name}' not found"))
    }

    #[test]
    fn parses_concrete_hosts_and_skips_wildcards() {
        let home = Path::new("/home/tester");
        let profiles = parse_ssh_config_str(sample_config(), Some(home));
        let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["prod", "staging", "plain", "multi1", "multi2"]);
    }

    #[test]
    fn applies_host_specific_values() {
        let home = Path::new("/home/tester");
        let profiles = parse_ssh_config_str(sample_config(), Some(home));
        let prod = find(&profiles, "prod");
        assert_eq!(prod.host, "prod.example.com");
        assert_eq!(prod.port, 2222);
        assert_eq!(prod.username, "deploy");
        assert_eq!(prod.group.as_deref(), Some("SSH Config"));
        // Inherited from Host * (expanded against home_dir).
        assert_eq!(prod.keepalive_secs, 60);
        assert_eq!(
            prod.auth,
            SshAuthMethod::PrivateKey {
                key_path: PathBuf::from("/home/tester/.ssh/id_global")
            }
        );
    }

    #[test]
    fn parses_key_equals_value_and_quoted_values() {
        let profiles = parse_ssh_config_str(sample_config(), None);

        let staging = find(&profiles, "staging");
        assert_eq!(staging.host, "staging.example.com");
        assert_eq!(staging.username, "ubuntu");
        assert_eq!(staging.port, 22); // inherited default (none set -> 22)
        assert_eq!(staging.keepalive_secs, 15); // overrides Host *'s 60
        assert_eq!(
            staging.auth,
            SshAuthMethod::PrivateKey {
                key_path: PathBuf::from("/etc/ssh/staging_key")
            }
        );

        let plain = find(&profiles, "plain");
        assert_eq!(plain.host, "plain.example.com");
        assert_eq!(plain.username, "alice");
    }

    #[test]
    fn identityfile_tilde_expansion_supports_both_separators() {
        let home = Path::new("C:/Users/tester");
        let config = "Host a\n  HostName a.example.com\n  IdentityFile ~/.ssh/id_a\n\
                      Host b\n  HostName b.example.com\n  IdentityFile ~\\ssh\\id_b\n";
        let profiles = parse_ssh_config_str(config, Some(home));
        assert_eq!(
            find(&profiles, "a").auth,
            SshAuthMethod::PrivateKey {
                key_path: home.join(".ssh/id_a")
            }
        );
        assert_eq!(
            find(&profiles, "b").auth,
            SshAuthMethod::PrivateKey {
                key_path: home.join("ssh\\id_b")
            }
        );
    }

    #[test]
    fn tilde_identity_without_home_is_left_as_is() {
        let profiles = parse_ssh_config_str(
            "Host a\n  HostName a.example.com\n  IdentityFile ~/.ssh/id_a\n",
            None,
        );
        assert_eq!(
            profiles[0].auth,
            SshAuthMethod::PrivateKey {
                key_path: PathBuf::from("~/.ssh/id_a")
            }
        );
    }

    #[test]
    fn hostname_falls_back_to_alias() {
        let profiles = parse_ssh_config_str("Host myserver\n  Port 2222\n", None);
        let p = find(&profiles, "myserver");
        assert_eq!(p.host, "myserver");
        assert_eq!(p.port, 2222);
        assert_eq!(p.auth, SshAuthMethod::Password);
        assert_eq!(p.keepalive_secs, 30);
    }

    #[test]
    fn defaults_when_user_unset_are_non_empty() {
        let profiles = parse_ssh_config_str("Host freshenv\n  HostName f.example.com\n", None);
        let p = find(&profiles, "freshenv");
        assert!(!p.username.is_empty());
        assert_eq!(p.port, 22);
        assert_eq!(p.keepalive_secs, 30);
    }

    #[test]
    fn global_defaults_do_not_override_host_specific() {
        let config = "\
Host *
  User globaluser
  Port 2200
  IdentityFile ~/.ssh/default_key
  ServerAliveInterval 45

Host special
  HostName s.example.com
  User specialuser
  Port 2022
  IdentityFile ~/.ssh/special_key
  ServerAliveInterval 10

Host inherited
  HostName i.example.com
";
        let home = Path::new("/home/u");
        let profiles = parse_ssh_config_str(config, Some(home));

        let special = find(&profiles, "special");
        assert_eq!(special.username, "specialuser");
        assert_eq!(special.port, 2022);
        assert_eq!(special.keepalive_secs, 10);
        assert_eq!(
            special.auth,
            SshAuthMethod::PrivateKey {
                key_path: PathBuf::from("/home/u/.ssh/special_key")
            }
        );

        let inherited = find(&profiles, "inherited");
        assert_eq!(inherited.username, "globaluser");
        assert_eq!(inherited.port, 2200);
        assert_eq!(inherited.keepalive_secs, 45);
        assert_eq!(
            inherited.auth,
            SshAuthMethod::PrivateKey {
                key_path: PathBuf::from("/home/u/.ssh/default_key")
            }
        );
    }

    #[test]
    fn defaults_block_with_mixed_wildcards_is_not_a_profile() {
        let config = "Host * foo*\n  User x\nHost concrete\n  HostName c.example.com\n";
        let profiles = parse_ssh_config_str(config, None);
        let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["concrete"]);
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let config = "\
# leading comment

Host alpha   # trailing comment
    # indented comment
    HostName alpha.example.com # host comment
    User bob
";
        let profiles = parse_ssh_config_str(config, None);
        assert_eq!(profiles.len(), 1);
        let p = &profiles[0];
        assert_eq!(p.name, "alpha");
        assert_eq!(p.host, "alpha.example.com");
        assert_eq!(p.username, "bob");
    }

    #[test]
    fn multiple_patterns_on_host_line_yield_multiple_profiles_with_unique_ids() {
        let config = "Host one two\n  HostName shared.example.com\n  User u\n";
        let profiles = parse_ssh_config_str(config, None);
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].name, "one");
        assert_eq!(profiles[1].name, "two");
        assert_eq!(profiles[0].host, "shared.example.com");
        assert_eq!(profiles[1].host, "shared.example.com");
        assert_ne!(profiles[0].id, profiles[1].id);
        assert!(!profiles[0].id.is_empty());
        assert!(!profiles[1].id.is_empty());
    }

    #[test]
    fn duplicate_aliases_get_unique_ids() {
        let config = "\
Host dup
  HostName first.example.com
Host dup
  HostName second.example.com
";
        let profiles = parse_ssh_config_str(config, None);
        assert_eq!(profiles.len(), 2);
        assert_ne!(profiles[0].id, profiles[1].id);
    }

    #[test]
    fn invalid_port_and_interval_fall_back_to_defaults() {
        let config =
            "Host bad\n  HostName bad.example.com\n  Port notaport\n  ServerAliveInterval nope\n";
        let profiles = parse_ssh_config_str(config, None);
        let p = find(&profiles, "bad");
        assert_eq!(p.port, 22);
        assert_eq!(p.keepalive_secs, 30);
    }

    #[test]
    fn quoted_host_patterns_are_parsed() {
        let config = "Host \"quoted host\" simple\n  HostName q.example.com\n  User u\n";
        let profiles = parse_ssh_config_str(config, None);
        let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["quoted host", "simple"]);
    }

    #[test]
    fn empty_and_comment_only_config_yields_no_profiles() {
        assert!(parse_ssh_config_str("", None).is_empty());
        assert!(parse_ssh_config_str("# only a comment\n\n", None).is_empty());
        assert!(parse_ssh_config_str("Host *\n  User x\n", None).is_empty());
    }

    #[test]
    fn unknown_directives_are_ignored() {
        let config = "\
Host web
  HostName web.example.com
  User www
  ProxyJump bastion
  Include ~/.ssh/other
  ForwardAgent yes
";
        let profiles = parse_ssh_config_str(config, None);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].host, "web.example.com");
        assert_eq!(profiles[0].username, "www");
    }

    #[test]
    fn default_ssh_config_path_ends_with_ssh_config() {
        if let Some(path) = default_ssh_config_path() {
            assert!(path.ends_with(Path::new(".ssh").join("config")));
        }
    }

    #[test]
    fn directives_before_any_host_block_are_ignored() {
        let config = "User orphan\nHost real\n  HostName r.example.com\n  User u\n";
        let profiles = parse_ssh_config_str(config, None);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].username, "u");
    }

    #[test]
    fn host_name_is_case_insensitive_directive() {
        let config = "HOST CaseTest\n  HOSTNAME c.example.com\n  user mixed\n  PORT 2020\n";
        let profiles = parse_ssh_config_str(config, None);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].host, "c.example.com");
        assert_eq!(profiles[0].username, "mixed");
        assert_eq!(profiles[0].port, 2020);
    }
}
