//! Parser for OpenSSH client configuration files (`~/.ssh/config`).
//!
//! Supported directives:
//! - Block boundaries: `Host`, `Match`, `Include` (file-based recursive resolution)
//! - Connection parameters: `HostName`, `Port`, `User`, `IdentityFile`, `ServerAliveInterval`
//!
//! Syntax handled: UTF-8 BOM (`\u{FEFF}`), `#` comments, `Key Value` and
//! `Key=Value`, quoted values and multi-pattern `Host`/`Include` lines,
//! top-level defaults before the first `Host` block, `Match` block isolation,
//! OpenSSH pattern lists with `*`, `?`, and `!` negation, and first-match-wins
//! default inheritance. Wildcard and negated patterns never produce a profile;
//! they only contribute inherited defaults to matching concrete hosts.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use super::{SshAuthMethod, SshProfile};

/// Safety limit on nested `Include` recursion depth.
const MAX_INCLUDE_DEPTH: usize = 64;

/// Default OpenSSH client config location: `~/.ssh/config`.
pub fn default_ssh_config_path() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".ssh").join("config"))
}

/// Raw values collected for a single `Host` or top-level block.
#[derive(Debug, Default, Clone)]
struct RawBlock {
    /// All patterns listed on the `Host` line (empty for top-level blocks).
    patterns: Vec<String>,
    /// True for implicit directives appearing before any `Host` or `Match`.
    is_top_level: bool,
    host_name: Option<String>,
    port: Option<u16>,
    user: Option<String>,
    identity_file: Option<String>,
    server_alive_interval: Option<u64>,
}

impl RawBlock {
    fn top_level() -> Self {
        Self {
            is_top_level: true,
            ..Self::default()
        }
    }

    fn apply_directive(&mut self, key: &str, raw_value: &str) {
        let Some(value) = parse_single_value(raw_value) else {
            return;
        };
        match key {
            "hostname" => {
                if self.host_name.is_none() {
                    self.host_name = Some(value);
                }
            }
            "port" => {
                if self.port.is_none()
                    && let Ok(port) = value.parse::<u16>()
                {
                    self.port = Some(port);
                }
            }
            "user" => {
                if self.user.is_none() {
                    self.user = Some(value);
                }
            }
            "identityfile" => {
                if self.identity_file.is_none() {
                    self.identity_file = Some(value);
                }
            }
            "serveraliveinterval" => {
                if self.server_alive_interval.is_none()
                    && let Ok(secs) = value.parse::<u64>()
                {
                    self.server_alive_interval = Some(secs);
                }
            }
            _ => {}
        }
    }

    /// Whether this block supplies inherited defaults to matching concrete hosts.
    fn is_default_provider(&self) -> bool {
        self.is_top_level || self.patterns.iter().any(|p| is_wildcard_or_negated(p))
    }

    /// Whether a concrete `alias` matches this block's pattern list.
    fn matches_alias(&self, alias: &str) -> bool {
        if self.is_top_level {
            return true;
        }
        host_patterns_match(&self.patterns, alias)
    }
}

/// Active section while scanning a config file.
#[derive(Debug, Clone, Copy)]
enum Section {
    /// Before any `Host` or `Match` block; points to a top-level `RawBlock`.
    TopLevel(usize),
    /// Inside a `Host` block; points to that `RawBlock`.
    Host(usize),
    /// Inside a `Match` block; directives are ignored until the next `Host`.
    Match,
}

/// Context for optional file-based recursive `Include` resolution.
struct IncludeContext<'a> {
    home_dir: Option<&'a Path>,
    /// Fallback base directory for relative includes when `home_dir` is `None`.
    fallback_dir: Option<&'a Path>,
    visited: HashSet<PathBuf>,
}

impl<'a> IncludeContext<'a> {
    fn relative_base_dir(&self) -> Option<PathBuf> {
        self.home_dir
            .map(|home| home.join(".ssh"))
            .or_else(|| self.fallback_dir.map(Path::to_path_buf))
    }
}

/// A single logical directive line: `(key_lowercase, raw_value_without_comments)`.
///
/// The value is returned without stripping surrounding quotes so multi-token
/// directives (`Host`, `Include`) can tokenize quoted arguments accurately.
fn parse_directive(line: &str) -> Option<(String, String)> {
    // Strip `#` comments outside quotes.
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

    let raw_value = rest.trim();
    if raw_value.is_empty() {
        return None;
    }
    Some((key.to_ascii_lowercase(), raw_value.to_string()))
}

/// Parse a single-value directive argument, removing matching outer quotes only
/// when the opening quote wraps the entire value.
fn parse_single_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let first = trimmed.chars().next()?;
    if first == '"' || first == '\'' {
        let inner = &trimmed[first.len_utf8()..];
        if let Some(close_pos) = inner.find(first)
            && close_pos + first.len_utf8() == inner.len()
        {
            let unquoted = &inner[..close_pos];
            return if unquoted.is_empty() {
                None
            } else {
                Some(unquoted.to_string())
            };
        }
        return tokenize_patterns(trimmed).into_iter().next();
    }
    Some(trimmed.to_string())
}

/// Split a multi-pattern directive value (`Host`, `Include`) into tokens while
/// respecting single- and double-quoted arguments containing spaces.
fn tokenize_patterns(value: &str) -> Vec<String> {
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

/// Match `text` against an OpenSSH wildcard pattern supporting `*` (zero or
/// more chars) and `?` (any single char) in O(N * M) worst-case time.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while t < txt.len() {
        if p < pat.len() && (pat[p] == '?' || pat[p] == txt[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star_idx = Some(p);
            match_idx = t;
            p += 1;
        } else if let Some(si) = star_idx {
            p = si + 1;
            match_idx += 1;
            t = match_idx;
        } else {
            return false;
        }
    }

    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}

/// Evaluate an OpenSSH `Host` pattern list against `alias`.
///
/// Any matching negated pattern (`!pat`) immediately rejects the match;
/// otherwise at least one positive pattern must match.
fn host_patterns_match(patterns: &[String], alias: &str) -> bool {
    let mut matched_positive = false;
    for pat in patterns {
        if let Some(negated) = pat.strip_prefix('!') {
            if wildcard_match(negated, alias) {
                return false;
            }
        } else if wildcard_match(pat, alias) {
            matched_positive = true;
        }
    }
    matched_positive
}

/// Whether a pattern is a wildcard (`*`, `?`) or negated (`!`).
fn is_wildcard_or_negated(pattern: &str) -> bool {
    pattern.starts_with('!') || pattern.contains('*') || pattern.contains('?')
}

/// Match a single filesystem path segment against a glob pattern (`*`, `?`).
fn glob_segment_match(pattern: &str, name: &str) -> bool {
    #[cfg(windows)]
    {
        wildcard_match(&pattern.to_lowercase(), &name.to_lowercase())
    }
    #[cfg(not(windows))]
    {
        wildcard_match(pattern, name)
    }
}

/// Resolve an `Include` pattern against `home_dir` / `~/.ssh/` and expand any
/// `*` or `?` wildcards into a sorted list of existing files.
fn resolve_include_pattern(pattern: &str, ctx: &IncludeContext<'_>) -> Vec<PathBuf> {
    let resolved = if let Some(rest) = pattern
        .strip_prefix("~/")
        .or_else(|| pattern.strip_prefix("~\\"))
    {
        let Some(home) = ctx.home_dir else {
            return Vec::new();
        };
        join_subpath(home, rest)
    } else if pattern == "~" {
        let Some(home) = ctx.home_dir else {
            return Vec::new();
        };
        home.to_path_buf()
    } else if Path::new(pattern).is_absolute() {
        PathBuf::from(pattern)
    } else if let Some(base) = ctx.relative_base_dir() {
        join_subpath(&base, pattern)
    } else {
        PathBuf::from(pattern)
    };

    expand_glob_path(&resolved)
}

/// Join a slash- or backslash-separated subpath onto `base`.
fn join_subpath(base: &Path, rest: &str) -> PathBuf {
    let mut path = base.to_path_buf();
    for segment in rest.split(['/', '\\']).filter(|s| !s.is_empty()) {
        path.push(segment);
    }
    path
}

/// Expand `*` and `?` wildcards across path components into existing files in
/// deterministic lexical order.
fn expand_glob_path(resolved: &Path) -> Vec<PathBuf> {
    let mut current_paths = vec![PathBuf::new()];

    for component in resolved.components() {
        match component {
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => {
                for p in &mut current_paths {
                    p.push(component.as_os_str());
                }
            }
            Component::Normal(seg) => {
                let seg_str = seg.to_string_lossy();
                if !seg_str.contains('*') && !seg_str.contains('?') {
                    for p in &mut current_paths {
                        p.push(seg);
                    }
                } else {
                    let mut next_paths = Vec::new();
                    for dir in &current_paths {
                        let search_dir = if dir.as_os_str().is_empty() {
                            Path::new(".")
                        } else {
                            dir.as_path()
                        };
                        let Ok(entries) = std::fs::read_dir(search_dir) else {
                            continue;
                        };
                        let mut matched_in_dir: Vec<PathBuf> = entries
                            .flatten()
                            .filter_map(|entry| {
                                let name = entry.file_name();
                                let name_str = name.to_string_lossy();
                                // Match POSIX glob: wildcards skip leading `.` unless explicit.
                                if name_str.starts_with('.') && !seg_str.starts_with('.') {
                                    return None;
                                }
                                if glob_segment_match(&seg_str, &name_str) {
                                    Some(dir.join(name))
                                } else {
                                    None
                                }
                            })
                            .collect();
                        matched_in_dir.sort();
                        next_paths.extend(matched_in_dir);
                    }
                    current_paths = next_paths;
                    if current_paths.is_empty() {
                        break;
                    }
                }
            }
        }
    }

    current_paths.retain(|p| p.is_file());
    current_paths.sort();
    current_paths.dedup();
    current_paths
}

/// Normalize path separators on Windows so expanded identity paths never mix
/// `/` and `\`.
fn normalize_path_separators(path: &str) -> String {
    #[cfg(windows)]
    {
        path.replace('/', "\\")
    }
    #[cfg(not(windows))]
    {
        path.to_string()
    }
}

/// Expand a leading `~/` or `~\` against `home_dir` and normalize path
/// separators on Windows.
fn expand_identity_path(raw: &str, home_dir: Option<&Path>) -> String {
    let expanded = if let Some(home) = home_dir
        && let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
    {
        join_subpath(home, rest).to_string_lossy().into_owned()
    } else {
        raw.to_string()
    };
    normalize_path_separators(&expanded)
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

/// Parse OpenSSH config lines into `blocks`, resolving `Include` directives
/// recursively when `include_ctx` is provided.
fn parse_config_lines(
    content: &str,
    blocks: &mut Vec<RawBlock>,
    mut section: Section,
    mut include_ctx: Option<&mut IncludeContext<'_>>,
    depth: usize,
) {
    // Strip leading UTF-8 BOM (common on Windows-edited files).
    let content = content.strip_prefix('\u{FEFF}').unwrap_or(content);

    for line in content.lines() {
        let Some((key, raw_value)) = parse_directive(line) else {
            continue;
        };
        match key.as_str() {
            "host" => {
                let patterns = tokenize_patterns(&raw_value);
                blocks.push(RawBlock {
                    patterns,
                    ..RawBlock::default()
                });
                section = Section::Host(blocks.len() - 1);
            }
            "match" => {
                section = Section::Match;
            }
            "include" => {
                if matches!(section, Section::Match) || depth >= MAX_INCLUDE_DEPTH {
                    continue;
                }
                let Some(ctx) = include_ctx.as_deref_mut() else {
                    continue;
                };
                let patterns = tokenize_patterns(&raw_value);
                let mut cur_section = section;

                for pat in patterns {
                    let matched_files = resolve_include_pattern(&pat, ctx);
                    for file_path in matched_files {
                        let canonical =
                            std::fs::canonicalize(&file_path).unwrap_or_else(|_| file_path.clone());
                        if !ctx.visited.insert(canonical) {
                            continue;
                        }
                        let Ok(included_content) = std::fs::read_to_string(&file_path) else {
                            continue;
                        };
                        let blocks_before = blocks.len();
                        parse_config_lines(
                            &included_content,
                            blocks,
                            cur_section,
                            Some(ctx),
                            depth + 1,
                        );
                        // Preserve file-order precedence when top-level includes
                        // append blocks so subsequent top-level directives (in
                        // later included files or the caller) appear after them.
                        if matches!(cur_section, Section::TopLevel(_))
                            && blocks.len() > blocks_before
                        {
                            blocks.push(RawBlock::top_level());
                            cur_section = Section::TopLevel(blocks.len() - 1);
                        }
                    }
                }

                // Restore parent section so blocks or `Match` inside included
                // files never leak into subsequent directives of the caller.
                section = cur_section;
            }
            _ => match section {
                Section::TopLevel(idx) | Section::Host(idx) => {
                    blocks[idx].apply_directive(&key, &raw_value);
                }
                Section::Match => {}
            },
        }
    }
}

/// Convert parsed `RawBlock`s into concrete [`SshProfile`] entries using
/// OpenSSH pattern-list matching and first-match-wins default inheritance.
fn blocks_to_profiles(blocks: &[RawBlock], home_dir: Option<&Path>) -> Vec<SshProfile> {
    let fallback_user = fallback_username();
    let mut profiles: Vec<SshProfile> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();

    for (block_idx, block) in blocks.iter().enumerate() {
        if block.is_top_level {
            continue;
        }

        // Concrete patterns: skip wildcard/negated ones. A block with several
        // concrete aliases yields one profile per alias.
        for alias in &block.patterns {
            if is_wildcard_or_negated(alias) {
                continue;
            }
            // Respect negations on the same `Host` line (e.g. `Host foo !foo`).
            if !host_patterns_match(&block.patterns, alias) {
                continue;
            }

            // Start from this concrete block's explicit values, then fill any
            // unset fields from matching default blocks in first-match-wins order.
            let mut host_name = block.host_name.clone();
            let mut port = block.port;
            let mut user = block.user.clone();
            let mut identity_file = block.identity_file.clone();
            let mut server_alive_interval = block.server_alive_interval;

            for (other_idx, candidate) in blocks.iter().enumerate() {
                if other_idx == block_idx
                    || !candidate.is_default_provider()
                    || !candidate.matches_alias(alias)
                {
                    continue;
                }
                if host_name.is_none() {
                    host_name = candidate.host_name.clone();
                }
                if port.is_none() {
                    port = candidate.port;
                }
                if user.is_none() {
                    user = candidate.user.clone();
                }
                if identity_file.is_none() {
                    identity_file = candidate.identity_file.clone();
                }
                if server_alive_interval.is_none() {
                    server_alive_interval = candidate.server_alive_interval;
                }
            }

            let host = host_name.unwrap_or_else(|| alias.clone());
            let port = port.unwrap_or(22);
            let username = user.unwrap_or_else(|| fallback_user.clone());
            let auth = match identity_file {
                Some(raw) => {
                    let expanded = expand_identity_path(&raw, home_dir);
                    SshAuthMethod::PrivateKey {
                        key_path: PathBuf::from(expanded),
                    }
                }
                None => SshAuthMethod::Password,
            };
            let keepalive_secs = server_alive_interval.unwrap_or(30);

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

/// Parse OpenSSH config text into concrete SSH profiles.
///
/// `home_dir` is used to expand a leading `~/` or `~\` in `IdentityFile`
/// values. Wildcard and negated patterns never produce profiles; defaults from
/// top-level directives, `Host *` (including `!negation`), and matching
/// wildcard `Host` blocks are inherited using first-match-wins semantics
/// without overriding explicit values on concrete hosts.
pub fn parse_ssh_config_str(content: &str, home_dir: Option<&Path>) -> Vec<SshProfile> {
    let mut blocks = vec![RawBlock::top_level()];
    parse_config_lines(content, &mut blocks, Section::TopLevel(0), None, 0);
    blocks_to_profiles(&blocks, home_dir)
}

/// Read and parse an OpenSSH config file into concrete SSH profiles, resolving
/// `Include` directives recursively with cycle detection.
///
/// Relative `Include` paths are resolved against `<home_dir>/.ssh/` (falling
/// back to `path`'s parent directory if `home_dir` is `None`).
pub fn parse_ssh_config_file(
    path: &Path,
    home_dir: Option<&Path>,
) -> Result<Vec<SshProfile>, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|err| format!("failed to read '{}': {err}", path.display()))?;

    let mut visited = HashSet::new();
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    visited.insert(canonical);

    let mut ctx = IncludeContext {
        home_dir,
        fallback_dir: path.parent(),
        visited,
    };
    let mut blocks = vec![RawBlock::top_level()];
    parse_config_lines(
        &content,
        &mut blocks,
        Section::TopLevel(0),
        Some(&mut ctx),
        0,
    );
    Ok(blocks_to_profiles(&blocks, home_dir))
}

/// Read and parse the default `~/.ssh/config` into profiles, resolving
/// `Include` directives recursively.
pub fn load_default_ssh_config() -> Result<Vec<SshProfile>, String> {
    let path = default_ssh_config_path()
        .ok_or_else(|| "could not determine the home directory for ~/.ssh/config".to_string())?;
    let home = dirs::home_dir();
    parse_ssh_config_file(&path, home.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "termc_ssh_config_test_{label}_{}_{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }

        fn write(&self, rel: &str, content: &str) -> PathBuf {
            let full = join_subpath(&self.path, rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("create parent dirs");
            }
            fs::write(&full, content).expect("write test config file");
            full
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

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
                key_path: home.join(".ssh").join("id_a")
            }
        );
        assert_eq!(
            find(&profiles, "b").auth,
            SshAuthMethod::PrivateKey {
                key_path: home.join("ssh").join("id_b")
            }
        );
    }

    #[test]
    fn expand_identity_path_normalizes_separators_on_windows() {
        let expanded_fwd =
            expand_identity_path("~/.ssh/id_ed25519", Some(Path::new("C:/Users/alice")));
        let expanded_back =
            expand_identity_path("~/.ssh/id_ed25519", Some(Path::new(r"C:\Users\alice")));
        let expanded_mixed =
            expand_identity_path(r"~\.ssh/sub/id_rsa", Some(Path::new(r"C:\Users\alice")));
        let direct = expand_identity_path("C:/Users/alice/.ssh/id_custom", None);

        #[cfg(windows)]
        {
            assert_eq!(expanded_fwd, r"C:\Users\alice\.ssh\id_ed25519");
            assert_eq!(expanded_back, r"C:\Users\alice\.ssh\id_ed25519");
            assert_eq!(expanded_mixed, r"C:\Users\alice\.ssh\sub\id_rsa");
            assert_eq!(direct, r"C:\Users\alice\.ssh\id_custom");
            assert!(!expanded_fwd.contains('/'));
            assert!(!expanded_back.contains('/'));
            assert!(!expanded_mixed.contains('/'));
            assert!(!direct.contains('/'));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(expanded_fwd, "C:/Users/alice/.ssh/id_ed25519");
            assert_eq!(expanded_back, r"C:\Users\alice/.ssh/id_ed25519");
            assert_eq!(expanded_mixed, r"C:\Users\alice/.ssh/sub/id_rsa");
            assert_eq!(direct, "C:/Users/alice/.ssh/id_custom");
        }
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
    fn multiple_quoted_host_patterns_preserve_boundaries() {
        let config = "\
Host \"foo bar\" \"baz qux\"
  HostName multi.example.com
  User alice

Host='single one' 'single two' plain
  HostName single.example.com
  User bob
";
        let profiles = parse_ssh_config_str(config, None);
        let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["foo bar", "baz qux", "single one", "single two", "plain"]
        );
        assert_eq!(find(&profiles, "foo bar").host, "multi.example.com");
        assert_eq!(find(&profiles, "baz qux").host, "multi.example.com");
        assert_eq!(find(&profiles, "single one").username, "bob");
        assert_eq!(find(&profiles, "single two").username, "bob");
    }

    #[test]
    fn utf8_bom_at_start_is_stripped() {
        let config =
            "\u{FEFF}Host winbox\r\n  HostName win.example.com\r\n  User admin\r\n  Port 2222\r\n";
        let profiles = parse_ssh_config_str(config, None);
        assert_eq!(profiles.len(), 1);
        let p = &profiles[0];
        assert_eq!(p.name, "winbox");
        assert_eq!(p.host, "win.example.com");
        assert_eq!(p.username, "admin");
        assert_eq!(p.port, 2222);
    }

    #[test]
    fn utf8_bom_before_top_level_defaults_is_stripped() {
        let config = "\u{FEFF}User bomuser\nPort 2201\nHost box\n  HostName box.example.com\n";
        let profiles = parse_ssh_config_str(config, None);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].username, "bomuser");
        assert_eq!(profiles[0].port, 2201);
    }

    #[test]
    fn match_block_does_not_bleed_into_preceding_or_following_host() {
        let config = "\
Host app
  HostName app.example.com
  User deploy
  Port 2200

Match host app exec \"test -f /tmp/override\"
  HostName bastion.example.com
  User root
  Port 9999
  IdentityFile ~/.ssh/match_key
  ServerAliveInterval 5

Host db
  HostName db.example.com
  User postgres
";
        let profiles = parse_ssh_config_str(config, Some(Path::new("/home/u")));
        assert_eq!(profiles.len(), 2);

        let app = find(&profiles, "app");
        assert_eq!(app.host, "app.example.com");
        assert_eq!(app.username, "deploy");
        assert_eq!(app.port, 2200);
        assert_eq!(app.auth, SshAuthMethod::Password);
        assert_eq!(app.keepalive_secs, 30);

        let db = find(&profiles, "db");
        assert_eq!(db.host, "db.example.com");
        assert_eq!(db.username, "postgres");
        assert_eq!(db.port, 22);
        assert_eq!(db.auth, SshAuthMethod::Password);
        assert_eq!(db.keepalive_secs, 30);
    }

    #[test]
    fn match_block_before_first_host_does_not_leak_as_top_level_defaults() {
        let config = "\
MATCH all
  User matchuser
  Port 2299

Host app
  HostName app.example.com
";
        let profiles = parse_ssh_config_str(config, None);
        assert_eq!(profiles.len(), 1);
        assert_ne!(profiles[0].username, "matchuser");
        assert_eq!(profiles[0].port, 22);
    }

    #[test]
    fn top_level_directives_apply_as_defaults_without_overriding_explicit_values() {
        let config = "\
User topuser
Port 2222
ServerAliveInterval 45

Host explicit
  HostName e.example.com
  User explicituser
  Port 2022

Host inherits
  HostName i.example.com
";
        let profiles = parse_ssh_config_str(config, None);

        let explicit = find(&profiles, "explicit");
        assert_eq!(explicit.username, "explicituser");
        assert_eq!(explicit.port, 2022);
        assert_eq!(explicit.keepalive_secs, 45);

        let inherits = find(&profiles, "inherits");
        assert_eq!(inherits.username, "topuser");
        assert_eq!(inherits.port, 2222);
        assert_eq!(inherits.keepalive_secs, 45);
    }

    #[test]
    fn wildcard_and_negation_host_blocks_inherit_correctly() {
        let config = "\
Host bastion
  HostName bastion.example.com

Host web.prod
  HostName 10.0.1.10

Host jump.prod
  HostName 10.0.1.1

Host 192.168.1.50
  User pi

Host web-1
  HostName 10.0.2.1

Host *.prod !jump.prod
  User produser
  Port 2222
  IdentityFile ~/.ssh/id_prod

Host 192.168.*
  Port 2200
  ServerAliveInterval 15

Host web-?
  User webuser

Host * !bastion
  User standard
  Port 2201
  ServerAliveInterval 60
";
        let home = Path::new("/home/u");
        let profiles = parse_ssh_config_str(config, Some(home));
        let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["bastion", "web.prod", "jump.prod", "192.168.1.50", "web-1"]
        );

        // Excluded from `Host * !bastion`.
        let bastion = find(&profiles, "bastion");
        assert_ne!(bastion.username, "standard");
        assert_eq!(bastion.port, 22);
        assert_eq!(bastion.keepalive_secs, 30);

        // Matches `*.prod !jump.prod` first, then `* !bastion` for keepalive.
        let web_prod = find(&profiles, "web.prod");
        assert_eq!(web_prod.username, "produser");
        assert_eq!(web_prod.port, 2222);
        assert_eq!(web_prod.keepalive_secs, 60);
        assert_eq!(
            web_prod.auth,
            SshAuthMethod::PrivateKey {
                key_path: PathBuf::from("/home/u/.ssh/id_prod")
            }
        );

        // Excluded from `*.prod !jump.prod`, falls through to `* !bastion`.
        let jump_prod = find(&profiles, "jump.prod");
        assert_eq!(jump_prod.username, "standard");
        assert_eq!(jump_prod.port, 2201);
        assert_eq!(jump_prod.keepalive_secs, 60);
        assert_eq!(jump_prod.auth, SshAuthMethod::Password);

        // Explicit `User pi` kept; `192.168.*` provides Port and keepalive.
        let lan = find(&profiles, "192.168.1.50");
        assert_eq!(lan.host, "192.168.1.50");
        assert_eq!(lan.username, "pi");
        assert_eq!(lan.port, 2200);
        assert_eq!(lan.keepalive_secs, 15);

        // Single-char `?` wildcard matches `web-1`, plus `* !bastion` fills rest.
        let web1 = find(&profiles, "web-1");
        assert_eq!(web1.username, "webuser");
        assert_eq!(web1.port, 2201);
        assert_eq!(web1.keepalive_secs, 60);
    }

    #[test]
    fn negated_pattern_order_does_not_matter() {
        let config = "\
Host excluded
  HostName ex.example.com

Host included
  HostName in.example.com

Host !excluded *
  User shared
  Port 2244
";
        let profiles = parse_ssh_config_str(config, None);
        assert_eq!(find(&profiles, "excluded").port, 22);
        assert_eq!(find(&profiles, "included").port, 2244);
        assert_eq!(find(&profiles, "included").username, "shared");
    }

    #[test]
    fn first_match_wins_within_block_and_across_wildcards() {
        let config = "\
Host api.eu.prod
  HostName first.example.com
  HostName second.example.com
  Port 2210
  Port 2299

Host *.eu.prod
  User eu-user
  User ignored-eu-user
  Port 2220
  IdentityFile ~/.ssh/id_eu
  IdentityFile ~/.ssh/id_eu_second

Host *.prod
  User prod-user
  Port 2230
  ServerAliveInterval 20

Host *
  User fallback-user
  Port 2240
  ServerAliveInterval 60
";
        let home = Path::new("/home/u");
        let profiles = parse_ssh_config_str(config, Some(home));
        let api = find(&profiles, "api.eu.prod");
        assert_eq!(api.host, "first.example.com");
        assert_eq!(api.port, 2210);
        assert_eq!(api.username, "eu-user");
        assert_eq!(api.keepalive_secs, 20);
        assert_eq!(
            api.auth,
            SshAuthMethod::PrivateKey {
                key_path: PathBuf::from("/home/u/.ssh/id_eu")
            }
        );
    }

    #[test]
    fn include_resolves_relative_tilde_and_glob_files() {
        let tmp = TempDir::new("include_basic");
        let root_cfg = tmp.write(
            ".ssh/config",
            "\
Include conf.d/*.conf
Include ~/extra/host-?.conf
Include \"conf.d/spaced dir/team a.conf\" \"conf.d/spaced dir/team b.conf\"

Host main
  HostName main.example.com
",
        );
        // Lexicographically first -> its User default wins over 20-global.conf.
        tmp.write(
            ".ssh/conf.d/10-defaults.conf",
            "User from-10\nServerAliveInterval 40\n",
        );
        tmp.write(
            ".ssh/conf.d/20-global.conf",
            "Host *\n  User from-20\n  Port 2222\n",
        );
        // Should NOT match `*.conf` (hidden dotfile) and subdirectory should be skipped.
        tmp.write(".ssh/conf.d/.hidden.conf", "Host hidden\n  HostName h\n");
        fs::create_dir_all(tmp.path.join(".ssh").join("conf.d").join("sub.conf"))
            .expect("create subdir matching glob");
        // Matches `~/extra/host-?.conf`, while `host-10.conf` should NOT match `?`.
        tmp.write(
            "extra/host-1.conf",
            "\u{FEFF}Host box1\n  HostName box1.example.com\n",
        );
        tmp.write(
            "extra/host-10.conf",
            "Host box10\n  HostName box10.example.com\n",
        );
        tmp.write(
            ".ssh/conf.d/spaced dir/team a.conf",
            "Host team-a\n  HostName a.example.com\n",
        );
        tmp.write(
            ".ssh/conf.d/spaced dir/team b.conf",
            "Host team-b\n  HostName b.example.com\n",
        );

        let profiles = parse_ssh_config_file(&root_cfg, Some(&tmp.path)).expect("parse file");
        let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["box1", "team-a", "team-b", "main"]);

        let main = find(&profiles, "main");
        assert_eq!(main.username, "from-10");
        assert_eq!(main.port, 2222);
        assert_eq!(main.keepalive_secs, 40);

        let box1 = find(&profiles, "box1");
        assert_eq!(box1.host, "box1.example.com");
        assert_eq!(box1.username, "from-10");
        assert_eq!(box1.port, 2222);
    }

    #[test]
    fn include_resolves_nested_relative_paths_against_dot_ssh() {
        let tmp = TempDir::new("include_nested");
        let root_cfg = tmp.write(
            ".ssh/config",
            "Include sub/level1.conf\nHost root\n  HostName root.example.com\n",
        );
        // Relative Include inside `sub/level1.conf` resolves against `~/.ssh/`.
        tmp.write(
            ".ssh/sub/level1.conf",
            "Include sub/level2.conf\nHost l1\n  HostName l1.example.com\n",
        );
        tmp.write(
            ".ssh/sub/level2.conf",
            "Host l2\n  HostName l2.example.com\n  User deep\n",
        );

        let profiles = parse_ssh_config_file(&root_cfg, Some(&tmp.path)).expect("parse nested");
        let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["l2", "l1", "root"]);
        assert_eq!(find(&profiles, "l2").username, "deep");
    }

    #[test]
    fn include_detects_direct_and_indirect_cycles() {
        let tmp = TempDir::new("include_cycle");
        let root_cfg = tmp.write(
            ".ssh/config",
            "\
Include config
Include a.conf
Include *

Host root
  HostName root.example.com
",
        );
        tmp.write(
            ".ssh/a.conf",
            "\
Include b.conf
Host from-a
  HostName a.example.com
",
        );
        tmp.write(
            ".ssh/b.conf",
            "\
Include a.conf
Include sub/../config
Host from-b
  HostName b.example.com
",
        );
        fs::create_dir_all(tmp.path.join(".ssh").join("sub")).expect("create sub dir");

        let profiles = parse_ssh_config_file(&root_cfg, Some(&tmp.path)).expect("parse cycle");
        let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["from-b", "from-a", "root"]);
    }

    #[test]
    fn include_preserves_first_match_wins_across_host_star_and_top_level_files() {
        let tmp = TempDir::new("include_order");
        let root_cfg = tmp.write(
            ".ssh/config",
            "\
Include conf.d/*.conf

Host app
  HostName app.example.com
",
        );
        tmp.write(".ssh/conf.d/10-star.conf", "Host *\n  User from-10-star\n");
        tmp.write(".ssh/conf.d/20-top.conf", "User from-20-top\nPort 2244\n");

        let profiles = parse_ssh_config_file(&root_cfg, Some(&tmp.path)).expect("parse order");
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].username, "from-10-star");
        assert_eq!(profiles[0].port, 2244);
    }

    #[test]
    fn include_inside_match_is_ignored_and_match_in_include_does_not_leak() {
        let tmp = TempDir::new("include_match");
        let root_cfg = tmp.write(
            ".ssh/config",
            "\
Host primary
  HostName primary.example.com
  Include ending_with_match.conf
  Port 2255

Match exec \"true\"
  Include skipped_match.conf
  User baduser
",
        );
        tmp.write(
            ".ssh/ending_with_match.conf",
            "\
User from-include

Match all
  User match-leak
  Port 9999
",
        );
        tmp.write(
            ".ssh/skipped_match.conf",
            "Host should-not-exist\n  HostName nope.example.com\n",
        );

        let profiles = parse_ssh_config_file(&root_cfg, Some(&tmp.path)).expect("parse");
        assert_eq!(profiles.len(), 1);
        let p = &profiles[0];
        assert_eq!(p.name, "primary");
        assert_eq!(p.username, "from-include");
        assert_eq!(p.port, 2255);
    }

    #[test]
    fn include_missing_pattern_is_silently_ignored_and_missing_root_errors() {
        let tmp = TempDir::new("include_missing");
        let root_cfg = tmp.write(
            ".ssh/config",
            "Include does_not_exist/*.conf\nHost ok\n  HostName ok.example.com\n",
        );
        let profiles = parse_ssh_config_file(&root_cfg, Some(&tmp.path)).expect("parse");
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "ok");

        let missing = tmp.path.join(".ssh").join("missing_config");
        assert!(parse_ssh_config_file(&missing, Some(&tmp.path)).is_err());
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
    fn directives_before_any_host_block_do_not_override_explicit_host() {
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
