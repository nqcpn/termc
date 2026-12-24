//! Pure POSIX path helpers, shell quoting, entry sorting/filtering, and
//! human-readable formatting helpers for SFTP entries.

use super::types::{SftpEntry, SftpEntryKind, SftpSortKey};

// ---------------------------------------------------------------------------
// Pure POSIX path helpers
// ---------------------------------------------------------------------------

/// Join a remote POSIX directory and an entry name.
///
/// * `("/", "etc")` -> `"/etc"`
/// * `("/home/u/", "a.txt")` -> `"/home/u/a.txt"`
/// * `("", "a")` -> `"a"`
pub fn join_remote_path(dir: &str, name: &str) -> String {
    if name.is_empty() {
        return dir.to_string();
    }
    if dir.is_empty() {
        return name.to_string();
    }
    if name.starts_with('/') {
        return name.to_string();
    }
    let dir_trimmed = dir.trim_end_matches('/');
    if dir_trimmed.is_empty() {
        // dir was "/" or "///"
        return format!("/{name}");
    }
    format!("{dir_trimmed}/{name}")
}

/// Return the POSIX parent directory of `path`.
///
/// * `"/"` -> `"/"`
/// * `"/etc"` -> `"/"`
/// * `"/a/b/c/"` -> `"/a/b"`
/// * `"foo/bar"` -> `"foo"`
/// * `"foo"` -> `""`
pub fn parent_remote_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        // "" or "/" or "///" - the root (or empty input) is its own parent.
        return "/".to_string();
    }
    match trimmed.rfind('/') {
        Some(0) => "/".to_string(),
        Some(idx) => {
            let parent = &trimmed[..idx];
            let parent = parent.trim_end_matches('/');
            if parent.is_empty() {
                "/".to_string()
            } else {
                parent.to_string()
            }
        }
        None => String::new(),
    }
}

/// Single-quote a path for a POSIX shell: wrap in `'...'` and escape any
/// embedded single quote as `'\''`. Safe for `cd <quoted>` on a remote shell
/// even when the path contains spaces or shell metacharacters.
pub fn shell_quote_single(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    out.push('\'');
    for ch in path.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

// ---------------------------------------------------------------------------
// Pure sorting & formatting helpers
// ---------------------------------------------------------------------------

/// Filter and sort directory entries for display.
///
/// * `.` and `..` are always dropped.
/// * Names starting with `.` are dropped when `!show_hidden`.
/// * Directories (`SftpEntryKind::Dir`) always sort before everything else.
/// * Within each group entries are ordered by `sort_key` in the requested
///   direction; equal keys fall back to a case-insensitive name comparison
///   (with an exact-name tie-break) so the order is deterministic.
pub fn sort_and_filter_entries(
    entries: &[SftpEntry],
    show_hidden: bool,
    sort_key: SftpSortKey,
    ascending: bool,
) -> Vec<SftpEntry> {
    let mut out: Vec<SftpEntry> = entries
        .iter()
        .filter(|e| {
            if e.name == "." || e.name == ".." {
                return false;
            }
            show_hidden || !e.name.starts_with('.')
        })
        .cloned()
        .collect();

    out.sort_by(|a, b| {
        // Directories first regardless of direction/key.
        let a_dir = a.kind == SftpEntryKind::Dir;
        let b_dir = b.kind == SftpEntryKind::Dir;
        if a_dir != b_dir {
            return if a_dir {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }

        let primary = match sort_key {
            SftpSortKey::Name => std::cmp::Ordering::Equal,
            SftpSortKey::Size => a.size.cmp(&b.size),
            SftpSortKey::Modified => a.mtime.unwrap_or(0).cmp(&b.mtime.unwrap_or(0)),
        };
        let primary = if ascending {
            primary
        } else {
            primary.reverse()
        };
        if primary != std::cmp::Ordering::Equal {
            return primary;
        }

        // Name tie-break (case-insensitive, exact-name tie-break) follows the
        // requested direction so equal sizes/mtimes stay symmetric.
        let name_order = a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name));
        if ascending {
            name_order
        } else {
            name_order.reverse()
        }
    });

    out
}

/// Format a byte count with binary-ish units (base 1000, one decimal place
/// above 1 KB) e.g. `"512 B"`, `"1.5 KB"`, `"12.3 MB"`, `"2.1 GB"`.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Format the low permission bits of a Unix mode as `rwxr-xr-x` style text.
/// `None` renders as `"---------"`.
pub fn format_permissions(mode: Option<u32>) -> String {
    let Some(mode) = mode else {
        return "---------".to_string();
    };
    let mut out = String::with_capacity(9);
    const BITS: [(u32, char); 9] = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    for (bit, ch) in BITS {
        out.push(if mode & bit != 0 { ch } else { '-' });
    }
    out
}

/// Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
/// Returns `(year, month, day)`.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m as u32, d as u32)
}

/// Format UNIX seconds as UTC `"YYYY-MM-DD HH:MM"`, or `"-"` when `None`.
pub fn format_mtime(mtime_secs: Option<u64>) -> String {
    let Some(secs) = mtime_secs else {
        return "-".to_string();
    };
    let secs = secs.min(i64::MAX as u64) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

// ---------------------------------------------------------------------------
// Tests (pure helpers)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: SftpEntryKind, size: u64, mtime: Option<u64>) -> SftpEntry {
        SftpEntry {
            name: name.to_string(),
            full_path: format!("/root/{name}"),
            kind,
            size,
            mtime,
            permissions: None,
        }
    }

    // -- join_remote_path ---------------------------------------------------

    #[test]
    fn join_root() {
        assert_eq!(join_remote_path("/", "etc"), "/etc");
        assert_eq!(join_remote_path("/", "a.txt"), "/a.txt");
    }

    #[test]
    fn join_trailing_slash() {
        assert_eq!(join_remote_path("/home/u/", "a.txt"), "/home/u/a.txt");
        assert_eq!(join_remote_path("/home/u///", "a.txt"), "/home/u/a.txt");
        assert_eq!(join_remote_path("/home/u", "a.txt"), "/home/u/a.txt");
    }

    #[test]
    fn join_empty_and_absolute_name() {
        assert_eq!(join_remote_path("", "a"), "a");
        assert_eq!(join_remote_path("/home/u", ""), "/home/u");
        assert_eq!(join_remote_path("", ""), "");
        assert_eq!(join_remote_path("/home/u", "/abs"), "/abs");
    }

    // -- parent_remote_path -------------------------------------------------

    #[test]
    fn parent_of_root() {
        assert_eq!(parent_remote_path("/"), "/");
        assert_eq!(parent_remote_path("///"), "/");
    }

    #[test]
    fn parent_of_top_level() {
        assert_eq!(parent_remote_path("/etc"), "/");
    }

    #[test]
    fn parent_trims_trailing_slashes() {
        assert_eq!(parent_remote_path("/a/b/c/"), "/a/b");
        assert_eq!(parent_remote_path("/a/b/c"), "/a/b");
        assert_eq!(parent_remote_path("/a/b/"), "/a");
    }

    #[test]
    fn parent_of_relative() {
        assert_eq!(parent_remote_path("foo/bar"), "foo");
        assert_eq!(parent_remote_path("foo"), "");
        assert_eq!(parent_remote_path("foo/"), "");
    }

    // -- shell_quote_single -------------------------------------------------

    #[test]
    fn quote_plain() {
        assert_eq!(shell_quote_single("/home/user"), "'/home/user'");
    }

    #[test]
    fn quote_spaces() {
        assert_eq!(shell_quote_single("/tmp/a b c"), "'/tmp/a b c'");
    }

    #[test]
    fn quote_single_quote() {
        assert_eq!(shell_quote_single("/tmp/a'b c"), "'/tmp/a'\\''b c'");
        assert_eq!(shell_quote_single("'"), "''\\'''");
    }

    #[test]
    fn quote_shell_metacharacters() {
        let path = "/tmp/$(rm -rf /); echo `id` & * ? [x] | > < \"q\"";
        let quoted = shell_quote_single(path);
        assert!(quoted.starts_with('\''));
        assert!(quoted.ends_with('\''));
        // Every internal quote is escaped as '\''
        assert_eq!(quoted.matches("'\\''").count(), 0);
        assert_eq!(quoted, format!("'{path}'"));
    }

    // -- sort_and_filter_entries -------------------------------------------

    #[test]
    fn filter_hidden_and_dot_entries() {
        let entries = vec![
            entry(".", SftpEntryKind::Dir, 0, None),
            entry("..", SftpEntryKind::Dir, 0, None),
            entry(".bashrc", SftpEntryKind::File, 10, None),
            entry("readme", SftpEntryKind::File, 20, None),
        ];
        let shown = sort_and_filter_entries(&entries, true, SftpSortKey::Name, true);
        let names: Vec<_> = shown.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec![".bashrc", "readme"]);

        let hidden = sort_and_filter_entries(&entries, false, SftpSortKey::Name, true);
        let names: Vec<_> = hidden.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["readme"]);
    }

    #[test]
    fn dirs_always_first() {
        let entries = vec![
            entry("a.txt", SftpEntryKind::File, 1, Some(10)),
            entry("zzz", SftpEntryKind::Dir, 0, Some(1)),
            entry("m.txt", SftpEntryKind::File, 100, Some(20)),
            entry("aaa", SftpEntryKind::Dir, 0, Some(5)),
            entry("link", SftpEntryKind::Symlink, 0, Some(3)),
        ];
        // Descending name: dirs still first, then non-dirs descending.
        let sorted = sort_and_filter_entries(&entries, true, SftpSortKey::Name, false);
        let names: Vec<_> = sorted.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["zzz", "aaa", "m.txt", "link", "a.txt"]);
    }

    #[test]
    fn name_sort_case_insensitive_with_tiebreak() {
        let entries = vec![
            entry("b", SftpEntryKind::File, 1, None),
            entry("A", SftpEntryKind::File, 1, None),
            entry("a", SftpEntryKind::File, 1, None),
            entry("C", SftpEntryKind::File, 1, None),
        ];
        let asc = sort_and_filter_entries(&entries, true, SftpSortKey::Name, true);
        let names: Vec<_> = asc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["A", "a", "b", "C"]);

        let desc = sort_and_filter_entries(&entries, true, SftpSortKey::Name, false);
        let names: Vec<_> = desc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["C", "b", "a", "A"]);
    }

    #[test]
    fn sort_by_size_asc_and_desc() {
        let entries = vec![
            entry("small", SftpEntryKind::File, 10, None),
            entry("big", SftpEntryKind::File, 1000, None),
            entry("mid", SftpEntryKind::File, 100, None),
        ];
        let asc = sort_and_filter_entries(&entries, true, SftpSortKey::Size, true);
        let names: Vec<_> = asc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["small", "mid", "big"]);

        let desc = sort_and_filter_entries(&entries, true, SftpSortKey::Size, false);
        let names: Vec<_> = desc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["big", "mid", "small"]);
    }

    #[test]
    fn sort_by_modified_asc_and_desc_with_none() {
        let entries = vec![
            entry("old", SftpEntryKind::File, 1, Some(100)),
            entry("new", SftpEntryKind::File, 1, Some(300)),
            entry("none", SftpEntryKind::File, 1, None),
            entry("mid", SftpEntryKind::File, 1, Some(200)),
        ];
        let asc = sort_and_filter_entries(&entries, true, SftpSortKey::Modified, true);
        let names: Vec<_> = asc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["none", "old", "mid", "new"]);

        let desc = sort_and_filter_entries(&entries, true, SftpSortKey::Modified, false);
        let names: Vec<_> = desc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["new", "mid", "old", "none"]);
    }

    #[test]
    fn dirs_first_preserved_by_size_and_modified() {
        let entries = vec![
            entry("file_big", SftpEntryKind::File, 9999, Some(9999)),
            entry("dir_big", SftpEntryKind::Dir, 500, Some(500)),
            entry("dir_small", SftpEntryKind::Dir, 10, Some(10)),
        ];
        let sorted = sort_and_filter_entries(&entries, true, SftpSortKey::Size, true);
        let names: Vec<_> = sorted.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["dir_small", "dir_big", "file_big"]);

        let sorted = sort_and_filter_entries(&entries, true, SftpSortKey::Modified, false);
        let names: Vec<_> = sorted.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["dir_big", "dir_small", "file_big"]);
    }

    // -- format_bytes -------------------------------------------------------

    #[test]
    fn format_bytes_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1500), "1.5 KB");
        assert_eq!(format_bytes(12_300_000), "12.3 MB");
        assert_eq!(format_bytes(2_100_000_000), "2.1 GB");
        assert_eq!(format_bytes(1_000), "1.0 KB");
    }

    // -- format_permissions -------------------------------------------------

    #[test]
    fn format_permissions_masks_type_bits() {
        assert_eq!(format_permissions(Some(0o100_755)), "rwxr-xr-x");
        assert_eq!(format_permissions(Some(0o644)), "rw-r--r--");
        assert_eq!(format_permissions(Some(0o000)), "---------");
        assert_eq!(format_permissions(Some(0o777)), "rwxrwxrwx");
        assert_eq!(format_permissions(Some(0o750)), "rwxr-x---");
    }

    #[test]
    fn format_permissions_none() {
        assert_eq!(format_permissions(None), "---------");
    }

    // -- format_mtime -------------------------------------------------------

    #[test]
    fn format_mtime_none() {
        assert_eq!(format_mtime(None), "-");
    }

    #[test]
    fn format_mtime_epoch() {
        assert_eq!(format_mtime(Some(0)), "1970-01-01 00:00");
        assert_eq!(format_mtime(Some(1)), "1970-01-01 00:00");
        assert_eq!(format_mtime(Some(59)), "1970-01-01 00:00");
        assert_eq!(format_mtime(Some(60)), "1970-01-01 00:01");
    }

    #[test]
    fn format_mtime_known_timestamps() {
        // 2024-02-29 12:34:56 UTC -> "2024-02-29 12:34"
        assert_eq!(format_mtime(Some(1_709_210_096)), "2024-02-29 12:34");
        // 2023-12-31 23:59 UTC
        assert_eq!(format_mtime(Some(1_704_067_140)), "2023-12-31 23:59");
        // 2020-02-29 00:00 UTC (leap day)
        assert_eq!(format_mtime(Some(1_582_934_400)), "2020-02-29 00:00");
        // 2000-02-29 (century leap year rule)
        assert_eq!(format_mtime(Some(951_782_400)), "2000-02-29 00:00");
        // 2100-03-01 00:00 UTC (2100 is not a leap year)
        assert_eq!(format_mtime(Some(4_107_542_400)), "2100-03-01 00:00");
    }

    #[test]
    fn format_mtime_uses_pure_calendar_math() {
        // Verify the civil date algorithm against a known reference:
        // 2025-07-04 15:30 UTC = 1_751_643_000
        assert_eq!(format_mtime(Some(1_751_643_000)), "2025-07-04 15:30");
    }
}
