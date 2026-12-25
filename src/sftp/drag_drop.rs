//! Pure-Rust SFTP drag-and-drop helpers: remote-to-Windows filename
//! sanitization, case-insensitive collision resolution, Windows `FILETIME`
//! conversion, and local upload batch / recursive directory planning.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::types::{RemoteTreeEntry, SftpEntry, SftpEntryKind};

/// Maximum recursion depth when walking a dropped local directory.
pub(crate) const MAX_LOCAL_DIR_DEPTH: usize = 64;

/// Maximum total directories + files collected when walking a dropped local
/// directory (matches `MAX_REMOTE_TREE_ENTRIES` to bound runaway scans).
pub(crate) const MAX_LOCAL_UPLOAD_ENTRIES: usize = 4096;

/// Maximum UTF-16 code units allowed in a single Windows path component so
/// `FILEDESCRIPTORW.cFileName` (`[u16; 260]`) always has room for NUL and
/// parent directory prefixes.
const MAX_COMPONENT_UTF16: usize = 200;

/// Maximum UTF-16 code units allowed in `FILEDESCRIPTORW.cFileName` (excluding
/// the trailing NUL).
pub const MAX_DESCRIPTOR_PATH_UTF16: usize = 259;

/// Windows reserved DOS device names (case-insensitive, bare or before `.`).
const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Descriptor for one virtual file or directory exported to Windows Explorer
/// via `CFSTR_FILEDESCRIPTORW` + `CFSTR_FILECONTENTS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDragEntry {
    /// Windows-safe relative path using `\` separators (fits in `[u16; 260]`).
    pub windows_relative_path: String,
    /// Full remote POSIX path to stream from the SFTP server.
    pub remote_path: String,
    /// User-facing filename shown in the SFTP Transfers panel.
    pub display_name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<u64>,
}

/// Classification of local OS paths dropped onto the SFTP sidebar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UploadBatchPlan {
    pub files: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
    pub skipped: Vec<PathBuf>,
}

/// Flattened local directory walk plan for recursive SFTP upload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalUploadPlan {
    /// Root folder name (sanitized non-empty leaf name).
    pub root_name: String,
    /// Relative directory segment chains in parent-before-child order, starting
    /// with `[root_name]`.
    pub dirs: Vec<Vec<String>>,
    /// `(local_file_path, remote_parent_segments)` pairs for every regular file.
    pub files: Vec<(PathBuf, Vec<String>)>,
}

/// Sanitize a single remote POSIX path component into a valid Windows filename.
///
/// * Replaces Windows-illegal characters (`< > : " / \ | ? *`) and ASCII
///   control characters (`0x00..=0x1F`) with `_`.
/// * Trims trailing dots and spaces (Windows strips them silently).
/// * Rejects empty, `"."`, and `".."` components, falling back to `"unnamed"`.
/// * Prefixes Windows reserved DOS device names (`CON`, `NUL`, `COM1`, etc.,
///   with or without an extension) with `_`.
/// * Truncates long names safely at a UTF-8 boundary (preserving extension when
///   possible) to stay within [`MAX_COMPONENT_UTF16`] UTF-16 code units.
pub fn sanitize_windows_filename(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    for ch in name.chars() {
        let illegal = matches!(
            ch,
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0'..='\x1f'
        );
        cleaned.push(if illegal { '_' } else { ch });
    }

    let trimmed = cleaned.trim_end_matches([' ', '.']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "unnamed".to_string();
    }

    let mut out = trimmed.to_string();
    if is_windows_reserved_name(&out) {
        out.insert(0, '_');
    }

    truncate_utf16_preserving_ext(&out, MAX_COMPONENT_UTF16)
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    WINDOWS_RESERVED_NAMES
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
}

/// Split a filename into `(stem, dot_ext)` where `dot_ext` includes the leading
/// `.` (e.g. `("archive.tar", ".gz")`), keeping dotfiles like `".bashrc"` as a
/// stem with no extension.
fn split_stem_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}

fn truncate_utf16(s: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        end = idx + ch.len_utf8();
    }
    &s[..end]
}

fn truncate_utf16_preserving_ext(name: &str, max_units: usize) -> String {
    if name.encode_utf16().count() <= max_units {
        return name.to_string();
    }
    let (stem, ext) = split_stem_ext(name);
    let ext_units = ext.encode_utf16().count();
    if !ext.is_empty() && ext_units + 1 < max_units {
        let stem_budget = max_units - ext_units;
        let truncated_stem = truncate_utf16(stem, stem_budget).trim_end_matches([' ', '.']);
        if !truncated_stem.is_empty() {
            return format!("{truncated_stem}{ext}");
        }
    }
    let truncated = truncate_utf16(name, max_units).trim_end_matches([' ', '.']);
    if truncated.is_empty() {
        "unnamed".to_string()
    } else {
        truncated.to_string()
    }
}

/// Build a single [`VirtualDragEntry`] directly from an in-memory [`SftpEntry`]
/// (zero network I/O).
pub fn single_file_virtual_entry(entry: &SftpEntry) -> VirtualDragEntry {
    let sanitized = sanitize_windows_filename(&entry.name);
    VirtualDragEntry {
        windows_relative_path: sanitized.clone(),
        remote_path: entry.full_path.clone(),
        display_name: sanitized,
        is_dir: entry.kind == SftpEntryKind::Dir,
        size: if entry.kind == SftpEntryKind::Dir {
            0
        } else {
            entry.size
        },
        mtime: entry.mtime,
    }
}

/// Convert a flat recursive list of [`RemoteTreeEntry`] items (in
/// parent-before-child order) into Windows-safe [`VirtualDragEntry`] items with
/// deterministic case-insensitive collision handling (`foo (2).txt`, etc.).
///
/// Entries whose full Windows relative path would exceed
/// [`MAX_DESCRIPTOR_PATH_UTF16`] UTF-16 code units are safely truncated or
/// skipped if their parent prefix leaves no room.
pub fn build_virtual_drag_entries(entries: &[RemoteTreeEntry]) -> Vec<VirtualDragEntry> {
    let mut out = Vec::with_capacity(entries.len());
    // Maps POSIX parent directory path -> resolved Windows relative parent path
    // so children of a deduplicated directory inherit the exact deduplicated
    // parent name.
    let mut resolved_dirs: HashMap<String, String> = HashMap::new();
    // Tracks lowercased Windows relative paths already claimed to prevent
    // case-insensitive collisions on NTFS/FAT.
    let mut used_lower: HashSet<String> = HashSet::new();

    for entry in entries {
        if entry.relative_segments.is_empty() {
            continue;
        }
        let raw_leaf = entry
            .relative_segments
            .last()
            .map(String::as_str)
            .unwrap_or("unnamed");
        let base_leaf = sanitize_windows_filename(raw_leaf);

        let parent_win = if entry.relative_segments.len() > 1 {
            let parent_key = entry.relative_segments[..entry.relative_segments.len() - 1].join("/");
            if let Some(mapped) = resolved_dirs.get(&parent_key) {
                Some(mapped.clone())
            } else {
                let fallback = entry.relative_segments[..entry.relative_segments.len() - 1]
                    .iter()
                    .map(|s| sanitize_windows_filename(s))
                    .collect::<Vec<_>>()
                    .join("\\");
                Some(fallback)
            }
        } else {
            None
        };

        let prefix_units = parent_win
            .as_ref()
            .map_or(0, |p| p.encode_utf16().count() + 1);
        if prefix_units >= MAX_DESCRIPTOR_PATH_UTF16 {
            continue;
        }
        let leaf_budget = MAX_DESCRIPTOR_PATH_UTF16 - prefix_units;

        let unique_leaf = claim_unique_windows_leaf(
            parent_win.as_deref(),
            &base_leaf,
            entry.is_dir,
            leaf_budget,
            &mut used_lower,
        );

        let full_win_rel = match &parent_win {
            Some(parent) => format!("{parent}\\{unique_leaf}"),
            None => unique_leaf.clone(),
        };

        if entry.is_dir {
            let key = entry.relative_segments.join("/");
            resolved_dirs.insert(key, full_win_rel.clone());
        }

        out.push(VirtualDragEntry {
            windows_relative_path: full_win_rel,
            remote_path: entry.remote_path.clone(),
            display_name: unique_leaf,
            is_dir: entry.is_dir,
            size: if entry.is_dir { 0 } else { entry.size },
            mtime: entry.mtime,
        });
    }

    out
}

fn claim_unique_windows_leaf(
    parent_win: Option<&str>,
    base_leaf: &str,
    is_dir: bool,
    leaf_budget: usize,
    used_lower: &mut HashSet<String>,
) -> String {
    let first = truncate_utf16_preserving_ext(base_leaf, leaf_budget);
    let candidate_key = |leaf: &str| match parent_win {
        Some(parent) => format!("{}\\{}", parent.to_lowercase(), leaf.to_lowercase()),
        None => leaf.to_lowercase(),
    };

    if used_lower.insert(candidate_key(&first)) {
        return first;
    }

    let (stem, ext) = if is_dir {
        (base_leaf, "")
    } else {
        split_stem_ext(base_leaf)
    };
    let ext_units = ext.encode_utf16().count();

    for suffix_num in 2u32..=10_000 {
        let suffix = format!(" ({suffix_num})");
        let suffix_units = suffix.encode_utf16().count();
        let candidate = if !ext.is_empty() && ext_units + suffix_units < leaf_budget {
            let stem_budget = leaf_budget - ext_units - suffix_units;
            let s = truncate_utf16(stem, stem_budget).trim_end_matches([' ', '.']);
            let s = if s.is_empty() { "file" } else { s };
            format!("{s}{suffix}{ext}")
        } else if suffix_units < leaf_budget {
            let stem_budget = leaf_budget - suffix_units;
            let s = truncate_utf16(base_leaf, stem_budget).trim_end_matches([' ', '.']);
            let s = if s.is_empty() { "item" } else { s };
            format!("{s}{suffix}")
        } else {
            truncate_utf16(&format!("f{suffix_num}"), leaf_budget).to_string()
        };

        if used_lower.insert(candidate_key(&candidate)) {
            return candidate;
        }
    }

    first
}

/// Convert UNIX epoch seconds to a Windows `FILETIME` `(dwLowDateTime, dwHighDateTime)`
/// representing 100-nanosecond intervals since `1601-01-01T00:00:00Z`.
pub fn unix_secs_to_windows_filetime(unix_secs: u64) -> (u32, u32) {
    const EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    const TICKS_PER_SEC: u64 = 10_000_000;
    let ticks = unix_secs
        .saturating_add(EPOCH_DIFF_SECS)
        .saturating_mul(TICKS_PER_SEC);
    (ticks as u32, (ticks >> 32) as u32)
}

/// Classify a batch of OS-dropped local paths into files, directories, and
/// skipped/nonexistent paths (deduplicating exact path repeats while preserving
/// drop order).
pub fn plan_local_upload_batch(paths: &[PathBuf]) -> UploadBatchPlan {
    let mut plan = UploadBatchPlan::default();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    for path in paths {
        if path.as_os_str().is_empty() || !seen.insert(path.clone()) {
            continue;
        }
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_file() => plan.files.push(path.clone()),
            Ok(meta) if meta.is_dir() => plan.dirs.push(path.clone()),
            _ => plan.skipped.push(path.clone()),
        }
    }

    plan
}

/// On Windows, check whether a directory entry has `FILE_ATTRIBUTE_REPARSE_POINT`
/// (`0x0400`), catching NTFS directory junctions (`mklink /J`) and mount points
/// without touching regular OneDrive placeholder files.
#[cfg(windows)]
fn is_windows_reparse_point_dir(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    std::fs::symlink_metadata(path)
        .map(|meta| (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
        .unwrap_or(true)
}

/// Recursively walk a dropped local directory on a blocking thread, returning
/// directories in parent-before-child order and regular files paired with their
/// relative remote parent segment chain.
///
/// Symlinks (and Windows NTFS directory junctions / reparse-point directories)
/// are skipped to avoid directory cycles, and total discovered entries are
/// capped at [`MAX_LOCAL_UPLOAD_ENTRIES`].
pub fn collect_local_dir_plan(local_root: &Path) -> Result<LocalUploadPlan, String> {
    collect_local_dir_plan_with_cap(local_root, MAX_LOCAL_UPLOAD_ENTRIES)
}

fn collect_local_dir_plan_with_cap(
    local_root: &Path,
    max_entries: usize,
) -> Result<LocalUploadPlan, String> {
    let root_name = local_root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty() && s != "." && s != "..")
        .ok_or_else(|| format!("Invalid folder path: {}", local_root.display()))?;

    let mut plan = LocalUploadPlan {
        root_name: root_name.clone(),
        dirs: vec![vec![root_name.clone()]],
        files: Vec::new(),
    };
    let mut total_entries = 1usize;

    let mut stack: Vec<(PathBuf, Vec<String>, usize)> =
        vec![(local_root.to_path_buf(), vec![root_name], 0)];

    while let Some((dir_path, segments, depth)) = stack.pop() {
        if depth >= MAX_LOCAL_DIR_DEPTH || total_entries >= max_entries {
            continue;
        }
        let read_dir = std::fs::read_dir(&dir_path)
            .map_err(|err| format!("Failed to read {}: {err}", dir_path.display()))?;

        let mut child_dirs: Vec<(PathBuf, Vec<String>)> = Vec::new();
        let mut child_files: Vec<PathBuf> = Vec::new();

        for entry_res in read_dir {
            let entry = match entry_res {
                Ok(e) => e,
                Err(_) => continue,
            };
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.is_empty() || name == "." || name == ".." {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                #[cfg(windows)]
                if is_windows_reparse_point_dir(&path) {
                    continue;
                }
                let mut child_segments = segments.clone();
                child_segments.push(name);
                child_dirs.push((path, child_segments));
            } else if ft.is_file() {
                child_files.push(path);
            }
        }

        // Sort deterministically for predictable transfer order and tests.
        child_files.sort();
        child_dirs.sort_by(|a, b| a.1.cmp(&b.1));

        for file_path in child_files {
            if total_entries >= max_entries {
                break;
            }
            plan.files.push((file_path, segments.clone()));
            total_entries += 1;
        }
        for (subdir_path, subdir_segments) in child_dirs.into_iter().rev() {
            if total_entries >= max_entries {
                break;
            }
            plan.dirs.push(subdir_segments.clone());
            total_entries += 1;
            stack.push((subdir_path, subdir_segments, depth + 1));
        }
    }

    // Ensure dirs are ordered shallow-before-deep so parent directories are
    // always created before their children.
    plan.dirs
        .sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));

    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_windows_filename_replaces_illegal_chars_and_reserved_names() {
        assert_eq!(sanitize_windows_filename("normal.txt"), "normal.txt");
        assert_eq!(
            sanitize_windows_filename("a<b>c:d\"e/f\\g|h?i*j.log"),
            "a_b_c_d_e_f_g_h_i_j.log"
        );
        assert_eq!(sanitize_windows_filename("ctrl\x01\x1fname"), "ctrl__name");
        assert_eq!(sanitize_windows_filename("trailing. . ."), "trailing");
        assert_eq!(sanitize_windows_filename("..."), "unnamed");
        assert_eq!(sanitize_windows_filename(".."), "unnamed");
        assert_eq!(sanitize_windows_filename("."), "unnamed");
        assert_eq!(sanitize_windows_filename(""), "unnamed");

        // Windows DOS reserved names (bare, with extension, or trailing spaces before dot).
        assert_eq!(sanitize_windows_filename("CON"), "_CON");
        assert_eq!(sanitize_windows_filename("con.txt"), "_con.txt");
        assert_eq!(sanitize_windows_filename("CON .txt"), "_CON .txt");
        assert_eq!(sanitize_windows_filename("PRN"), "_PRN");
        assert_eq!(sanitize_windows_filename("aux.log"), "_aux.log");
        assert_eq!(sanitize_windows_filename("nul.tar.gz"), "_nul.tar.gz");
        assert_eq!(sanitize_windows_filename("COM9"), "_COM9");
        assert_eq!(sanitize_windows_filename("lpt1.log"), "_lpt1.log");
        // Dotfiles and non-reserved prefixes stay untouched.
        assert_eq!(sanitize_windows_filename(".bashrc"), ".bashrc");
        assert_eq!(sanitize_windows_filename(".gitignore"), ".gitignore");
        assert_eq!(sanitize_windows_filename("console.log"), "console.log");
        assert_eq!(sanitize_windows_filename("COM10.txt"), "COM10.txt");
    }

    #[test]
    fn sanitize_windows_filename_truncates_long_names_preserving_extension() {
        let long_name = format!("{}.tar.gz", "a".repeat(260));
        let sanitized = sanitize_windows_filename(&long_name);
        assert!(sanitized.encode_utf16().count() <= MAX_COMPONENT_UTF16);
        assert!(sanitized.ends_with(".gz"));

        // Multi-byte UTF-8 characters (emoji = 2 UTF-16 code units) truncate cleanly.
        let emoji_name = format!("{}.txt", "🚀".repeat(150));
        let sanitized_emoji = sanitize_windows_filename(&emoji_name);
        assert!(sanitized_emoji.encode_utf16().count() <= MAX_COMPONENT_UTF16);
        assert!(sanitized_emoji.ends_with(".txt"));
    }

    #[test]
    fn build_virtual_drag_entries_resolves_case_and_sanitization_collisions() {
        let tree = vec![
            RemoteTreeEntry {
                relative_segments: vec!["proj".into()],
                remote_path: "/proj".into(),
                is_dir: true,
                size: 0,
                mtime: None,
            },
            RemoteTreeEntry {
                relative_segments: vec!["proj".into(), "Makefile".into()],
                remote_path: "/proj/Makefile".into(),
                is_dir: false,
                size: 100,
                mtime: Some(1_700_000_000),
            },
            RemoteTreeEntry {
                relative_segments: vec!["proj".into(), "makefile".into()],
                remote_path: "/proj/makefile".into(),
                is_dir: false,
                size: 200,
                mtime: None,
            },
            RemoteTreeEntry {
                relative_segments: vec!["proj".into(), "MAKEFILE".into()],
                remote_path: "/proj/MAKEFILE".into(),
                is_dir: false,
                size: 300,
                mtime: None,
            },
            RemoteTreeEntry {
                relative_segments: vec!["proj".into(), "a:b.txt".into()],
                remote_path: "/proj/a:b.txt".into(),
                is_dir: false,
                size: 10,
                mtime: None,
            },
            RemoteTreeEntry {
                relative_segments: vec!["proj".into(), "a_b.txt".into()],
                remote_path: "/proj/a_b.txt".into(),
                is_dir: false,
                size: 20,
                mtime: None,
            },
            // Case-colliding subdirectories whose children must inherit the deduplicated name.
            RemoteTreeEntry {
                relative_segments: vec!["proj".into(), "Docs".into()],
                remote_path: "/proj/Docs".into(),
                is_dir: true,
                size: 0,
                mtime: None,
            },
            RemoteTreeEntry {
                relative_segments: vec!["proj".into(), "docs".into()],
                remote_path: "/proj/docs".into(),
                is_dir: true,
                size: 0,
                mtime: None,
            },
            RemoteTreeEntry {
                relative_segments: vec!["proj".into(), "docs".into(), "readme.md".into()],
                remote_path: "/proj/docs/readme.md".into(),
                is_dir: false,
                size: 42,
                mtime: None,
            },
        ];

        let built = build_virtual_drag_entries(&tree);
        let paths: Vec<&str> = built
            .iter()
            .map(|e| e.windows_relative_path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec![
                "proj",
                "proj\\Makefile",
                "proj\\makefile (2)",
                "proj\\MAKEFILE (3)",
                "proj\\a_b.txt",
                "proj\\a_b (2).txt",
                "proj\\Docs",
                "proj\\docs (2)",
                "proj\\docs (2)\\readme.md",
            ]
        );
        // Remote paths stay exact POSIX paths!
        assert_eq!(built[2].remote_path, "/proj/makefile");
        assert_eq!(built[3].remote_path, "/proj/MAKEFILE");
        assert_eq!(built[4].remote_path, "/proj/a:b.txt");
        assert_eq!(built[8].remote_path, "/proj/docs/readme.md");
    }

    #[test]
    fn build_virtual_drag_entries_enforces_descriptor_utf16_limit() {
        let seg1 = "a".repeat(120);
        let seg2 = "b".repeat(120);
        let leaf = format!("{}.log", "c".repeat(40));
        let deep_leaf = "too_deep.txt".to_string();
        let seg3 = "d".repeat(120);

        let tree = vec![
            RemoteTreeEntry {
                relative_segments: vec![seg1.clone()],
                remote_path: format!("/{seg1}"),
                is_dir: true,
                size: 0,
                mtime: None,
            },
            RemoteTreeEntry {
                relative_segments: vec![seg1.clone(), seg2.clone()],
                remote_path: format!("/{seg1}/{seg2}"),
                is_dir: true,
                size: 0,
                mtime: None,
            },
            // Fits within 259 UTF-16 units once leaf is truncated preserving `.log`.
            RemoteTreeEntry {
                relative_segments: vec![seg1.clone(), seg2.clone(), leaf.clone()],
                remote_path: format!("/{seg1}/{seg2}/{leaf}"),
                is_dir: false,
                size: 12,
                mtime: None,
            },
            // Parent prefix alone exceeds MAX_DESCRIPTOR_PATH_UTF16 -> safely skipped.
            RemoteTreeEntry {
                relative_segments: vec![seg1.clone(), seg2.clone(), seg3.clone(), deep_leaf],
                remote_path: format!("/{seg1}/{seg2}/{seg3}/too_deep.txt"),
                is_dir: false,
                size: 5,
                mtime: None,
            },
        ];

        let built = build_virtual_drag_entries(&tree);
        assert_eq!(built.len(), 3);
        for item in &built {
            assert!(
                item.windows_relative_path.encode_utf16().count() <= MAX_DESCRIPTOR_PATH_UTF16,
                "descriptor path exceeded 259 UTF-16 units: {}",
                item.windows_relative_path.encode_utf16().count()
            );
        }
        assert!(built[2].windows_relative_path.ends_with(".log"));
    }

    #[test]
    fn unix_secs_to_windows_filetime_matches_known_epoch_values() {
        // 1970-01-01T00:00:00Z = 0x019DB1DE_D53E8000
        let (lo, hi) = unix_secs_to_windows_filetime(0);
        assert_eq!(((hi as u64) << 32) | (lo as u64), 116_444_736_000_000_000);

        // 2023-11-14T22:13:20Z = unix 1_700_000_000
        let (lo2, hi2) = unix_secs_to_windows_filetime(1_700_000_000);
        assert_eq!(((hi2 as u64) << 32) | (lo2 as u64), 133_444_736_000_000_000);
    }

    #[test]
    fn plan_local_upload_batch_and_recursive_dir_walk() {
        let base = std::env::temp_dir().join(format!(
            "termc-sftp-drag-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let folder = base.join("bundle");
        let sub = folder.join("nested");
        let empty_sub = folder.join("empty_dir");
        std::fs::create_dir_all(&sub).expect("create temp dirs");
        std::fs::create_dir_all(&empty_sub).expect("create empty dir");
        let top_file = base.join("solo.txt");
        let f1 = folder.join("a.txt");
        let f2 = sub.join("b.txt");
        std::fs::write(&top_file, b"solo").unwrap();
        std::fs::write(&f1, b"a").unwrap();
        std::fs::write(&f2, b"b").unwrap();

        let missing = base.join("does-not-exist.bin");
        let batch = plan_local_upload_batch(&[
            PathBuf::new(),
            top_file.clone(),
            folder.clone(),
            top_file.clone(), // duplicate should be deduplicated
            missing.clone(),
        ]);
        assert_eq!(batch.files, vec![top_file.clone()]);
        assert_eq!(batch.dirs, vec![folder.clone()]);
        assert_eq!(batch.skipped, vec![missing]);

        let dir_plan = collect_local_dir_plan(&folder).expect("walk folder");
        assert_eq!(dir_plan.root_name, "bundle");
        assert_eq!(
            dir_plan.dirs,
            vec![
                vec!["bundle".to_string()],
                vec!["bundle".to_string(), "empty_dir".to_string()],
                vec!["bundle".to_string(), "nested".to_string()],
            ]
        );
        assert_eq!(dir_plan.files.len(), 2);
        assert!(dir_plan.files.contains(&(f1, vec!["bundle".to_string()])));
        assert!(
            dir_plan
                .files
                .contains(&(f2, vec!["bundle".to_string(), "nested".to_string()]))
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn collect_local_dir_plan_enforces_entry_cap() {
        let base = std::env::temp_dir().join(format!(
            "termc-sftp-cap-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let root = base.join("many");
        std::fs::create_dir_all(&root).expect("create root");
        for i in 0..20 {
            std::fs::write(root.join(format!("file_{i:02}.txt")), b"x").unwrap();
        }

        let capped = collect_local_dir_plan_with_cap(&root, 6).expect("walk capped");
        assert_eq!(capped.dirs.len() + capped.files.len(), 6);
        assert_eq!(capped.dirs.len(), 1);
        assert_eq!(capped.files.len(), 5);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn collect_local_dir_plan_skips_windows_ntfs_junction_cycles() {
        let base = std::env::temp_dir().join(format!(
            "termc-sftp-junction-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let root = base.join("tree");
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).expect("create dirs");
        let real_file = root.join("keep.txt");
        std::fs::write(&real_file, b"ok").unwrap();

        // Create an NTFS directory junction inside `sub` pointing back to `root` (a cycle!).
        let junction = sub.join("loop_back");
        let output = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junction.to_string_lossy(),
                &root.to_string_lossy(),
            ])
            .output()
            .expect("run mklink /J");
        assert!(output.status.success(), "mklink /J must succeed on NTFS");
        assert!(is_windows_reparse_point_dir(&junction));

        let plan = collect_local_dir_plan(&root).expect("walk tree with junction");
        assert_eq!(
            plan.dirs,
            vec![
                vec!["tree".to_string()],
                vec!["tree".to_string(), "sub".to_string()],
            ],
            "NTFS directory junction must be skipped"
        );
        assert_eq!(plan.files, vec![(real_file, vec!["tree".to_string()])]);

        // Clean up the junction first, then the temp directory.
        let _ = std::fs::remove_dir(&junction);
        let _ = std::fs::remove_dir_all(&base);
    }
}
