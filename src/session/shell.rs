//! Local shell discovery.
//!
//! Detects the shells available on the current machine in priority order so
//! the app can populate its shell picker and pick a sensible default.

use std::borrow::Cow;
use std::path::PathBuf;

/// A description of a shell that can be launched in a terminal session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellProfile {
    /// Stable identifier for the shell kind, e.g. `powershell`, `cmd`, `git-bash`.
    pub id: String,
    /// Human readable name shown in the UI.
    pub name: String,
    /// Program to execute (absolute path or a name resolved via PATH).
    pub program: String,
    /// Arguments passed to the program on startup.
    pub args: Vec<String>,
    /// Optional working directory for the spawned shell.
    pub cwd: Option<PathBuf>,
}

impl ShellProfile {
    fn new(id: &str, name: &str, program: impl Into<String>, args: &[&str]) -> Self {
        Self {
            id: id.to_string(),
            name: name.to_string(),
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            cwd: None,
        }
    }

    /// Localized display name for this shell profile, updating live when the UI locale changes.
    pub fn display_name(&self) -> Cow<'_, str> {
        if self.id == "cmd" && self.name == "Command Prompt" {
            crate::i18n::t!("shells.cmd")
        } else {
            Cow::Borrowed(&self.name)
        }
    }
}

/// Detect the shells available on this machine, in priority order.
///
/// Windows order: PowerShell 7, Windows PowerShell, Command Prompt, Git Bash, WSL.
/// Unix order: `$SHELL` (if set and executable), `/bin/bash`, `/bin/sh`.
pub fn detect_local_shells() -> Vec<ShellProfile> {
    imp::detect_local_shells()
}

/// Returns the first detected shell, or a safe fallback when detection finds
/// nothing (`cmd.exe` on Windows, `/bin/sh` on Unix).
pub fn default_local_shell() -> ShellProfile {
    detect_local_shells()
        .into_iter()
        .next()
        .unwrap_or_else(imp::fallback_shell)
}

#[cfg(windows)]
mod imp {
    use super::ShellProfile;
    use std::env;
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegEnumKeyExW,
        RegOpenKeyExW, RegQueryValueExW,
    };
    use windows_sys::w;

    /// Returns true when `path` points at an existing regular file.
    fn file_exists(path: &Path) -> bool {
        path.is_file()
    }

    fn system_root_dir() -> PathBuf {
        env::var_os("SystemRoot")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
    }

    /// Normalize a Windows path for case-insensitive, slash-normalized comparison.
    fn normalize_win_path_for_cmp(path: &Path) -> String {
        let raw = path.to_string_lossy().replace('/', "\\");
        let path = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        Path::new(path)
            .components()
            .collect::<PathBuf>()
            .to_string_lossy()
            .to_lowercase()
    }

    /// Returns true if `path` points to Windows's legacy WSL `bash.exe` stub
    /// under `%SystemRoot%\System32\bash.exe`, `%SystemRoot%\SysWOW64\bash.exe`,
    /// or `%SystemRoot%\Sysnative\bash.exe`.
    fn is_wsl_bash_stub(path: &Path, system_root: &Path) -> bool {
        let candidate = normalize_win_path_for_cmp(path);
        let sys32 = normalize_win_path_for_cmp(&system_root.join(r"System32\bash.exe"));
        let syswow64 = normalize_win_path_for_cmp(&system_root.join(r"SysWOW64\bash.exe"));
        let sysnative = normalize_win_path_for_cmp(&system_root.join(r"Sysnative\bash.exe"));
        candidate == sys32 || candidate == syswow64 || candidate == sysnative
    }

    /// Resolve `name` against every directory in `path_var` (honouring `pathext_var`
    /// for extension-less names such as `pwsh` or `bash`) and returning the first
    /// candidate accepted by `accept`.
    fn find_in_path_with(
        name: &str,
        path_var: Option<&OsStr>,
        pathext_var: Option<&OsStr>,
        mut accept: impl FnMut(&Path) -> bool,
    ) -> Option<PathBuf> {
        let path_var = path_var?;
        let path = Path::new(name);

        // If the caller gave an explicit path, only check that path.
        if path.components().count() > 1 || path.is_absolute() {
            return accept(path).then(|| path.to_path_buf());
        }

        let mut extensions: Vec<String> = Vec::new();
        if path.extension().is_some() {
            extensions.push(String::new());
        } else {
            if let Some(pathext) = pathext_var {
                for ext in pathext.to_string_lossy().split(';') {
                    let ext = ext.trim();
                    if !ext.is_empty() {
                        extensions.push(ext.to_string());
                    }
                }
            }
            if extensions.is_empty() {
                extensions.extend(
                    [".COM", ".EXE", ".BAT", ".CMD"]
                        .iter()
                        .map(|s| s.to_string()),
                );
            }
        }

        for dir in env::split_paths(path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for ext in &extensions {
                let candidate = if ext.is_empty() {
                    dir.join(name)
                } else {
                    dir.join(format!("{name}{ext}"))
                };
                if accept(&candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    }

    /// Common absolute install locations for a program name, checked after PATH.
    fn common_locations(program: &str) -> Vec<PathBuf> {
        let mut locations = Vec::new();
        match program {
            "pwsh.exe" => {
                if let Some(pf) = env::var_os("ProgramFiles") {
                    locations.push(PathBuf::from(&pf).join(r"PowerShell\7\pwsh.exe"));
                    locations.push(PathBuf::from(&pf).join(r"PowerShell\7-preview\pwsh.exe"));
                }
                if let Some(pf86) = env::var_os("ProgramFiles(x86)") {
                    locations.push(PathBuf::from(&pf86).join(r"PowerShell\7\pwsh.exe"));
                }
                if let Some(local) = env::var_os("LOCALAPPDATA") {
                    locations.push(PathBuf::from(&local).join(r"Microsoft\WindowsApps\pwsh.exe"));
                }
            }
            "powershell.exe" => {
                let system_root = system_root_dir();
                locations.push(system_root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
            }
            "cmd.exe" => {
                let system_root = system_root_dir();
                locations.push(system_root.join(r"System32\cmd.exe"));
            }
            "bash.exe" => {
                locations.push(PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"));
                locations.push(PathBuf::from(r"C:\Program Files\Git\usr\bin\bash.exe"));
                locations.push(PathBuf::from(r"C:\Program Files (x86)\Git\bin\bash.exe"));
                locations.push(PathBuf::from(
                    r"C:\Program Files (x86)\Git\usr\bin\bash.exe",
                ));
                if let Some(local) = env::var_os("LOCALAPPDATA") {
                    let local = PathBuf::from(local);
                    locations.push(local.join(r"Programs\Git\bin\bash.exe"));
                    locations.push(local.join(r"Programs\Git\usr\bin\bash.exe"));
                }
            }
            "wsl.exe" => {
                let system_root = system_root_dir();
                locations.push(system_root.join(r"System32\wsl.exe"));
            }
            _ => {}
        }
        locations
    }

    /// Find `program` via PATH first, then via common install locations.
    fn locate(program: &str) -> Option<String> {
        let path_var = env::var_os("PATH");
        let pathext_var = env::var_os("PATHEXT");
        if let Some(found) = find_in_path_with(
            program,
            path_var.as_deref(),
            pathext_var.as_deref(),
            file_exists,
        ) {
            return Some(found.to_string_lossy().into_owned());
        }
        common_locations(program)
            .into_iter()
            .find(|p| file_exists(p))
            .map(|p| p.to_string_lossy().into_owned())
    }

    /// Locate Git Bash, preferring Git's standard install locations and
    /// rejecting Windows's WSL stub paths (`System32\bash.exe` / `SysWOW64\bash.exe`).
    fn locate_git_bash(system_root: &Path) -> Option<String> {
        let path_var = env::var_os("PATH");
        let pathext_var = env::var_os("PATHEXT");
        locate_git_bash_with(
            system_root,
            path_var.as_deref(),
            pathext_var.as_deref(),
            &common_locations("bash.exe"),
            file_exists,
        )
    }

    fn locate_git_bash_with(
        system_root: &Path,
        path_var: Option<&OsStr>,
        pathext_var: Option<&OsStr>,
        fallback_locations: &[PathBuf],
        mut exists: impl FnMut(&Path) -> bool,
    ) -> Option<String> {
        let preferred = [
            r"C:\Program Files\Git\bin\bash.exe",
            r"C:\Program Files (x86)\Git\bin\bash.exe",
        ];
        if let Some(found) = preferred.iter().find(|p| exists(Path::new(p))) {
            return Some((*found).to_string());
        }

        let mut accept = |p: &Path| !is_wsl_bash_stub(p, system_root) && exists(p);
        if let Some(found) = find_in_path_with("bash.exe", path_var, pathext_var, &mut accept) {
            return Some(found.to_string_lossy().into_owned());
        }
        fallback_locations
            .iter()
            .find(|p| accept(p))
            .map(|p| p.to_string_lossy().into_owned())
    }

    /// RAII wrapper for an open Win32 registry `HKEY`.
    struct RegKey(HKEY);

    impl RegKey {
        fn open(parent: HKEY, subkey: *const u16) -> Option<Self> {
            let mut handle: HKEY = std::ptr::null_mut();
            // SAFETY: `subkey` is a NUL-terminated UTF-16 string and `handle` is a valid out pointer.
            let status = unsafe { RegOpenKeyExW(parent, subkey, 0, KEY_READ, &mut handle) };
            if status == ERROR_SUCCESS && !handle.is_null() {
                Some(Self(handle))
            } else {
                None
            }
        }
    }

    impl Drop for RegKey {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was opened by `RegOpenKeyExW` and has not been closed yet.
                unsafe {
                    RegCloseKey(self.0);
                }
            }
        }
    }

    fn is_supported_reg_string_type(reg_type: u32) -> bool {
        matches!(reg_type, REG_SZ | REG_EXPAND_SZ)
    }

    fn is_non_empty_reg_sz_utf16(units: &[u16]) -> bool {
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        !String::from_utf16_lossy(&units[..end]).trim().is_empty()
    }

    fn has_non_empty_reg_sz(key: &RegKey, value_name: *const u16) -> bool {
        let mut reg_type: u32 = 0;
        let mut byte_len: u32 = 0;
        // SAFETY: `key.0` is an open HKEY and `value_name` is a NUL-terminated UTF-16 string.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                value_name,
                std::ptr::null_mut(),
                &mut reg_type,
                std::ptr::null_mut(),
                &mut byte_len,
            )
        };
        if status != ERROR_SUCCESS || !is_supported_reg_string_type(reg_type) || byte_len == 0 {
            return false;
        }

        let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
        let mut actual_bytes = (buf.len() * 2) as u32;
        let mut actual_type: u32 = 0;
        // SAFETY: `buf` is aligned for `u16` and provides `actual_bytes` bytes of writable storage.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                value_name,
                std::ptr::null_mut(),
                &mut actual_type,
                buf.as_mut_ptr().cast::<u8>(),
                &mut actual_bytes,
            )
        };
        if status != ERROR_SUCCESS || !is_supported_reg_string_type(actual_type) {
            return false;
        }

        let word_count = (actual_bytes as usize / 2).min(buf.len());
        is_non_empty_reg_sz_utf16(&buf[..word_count])
    }

    fn has_registered_wsl_distro_at(lxss_subkey: *const u16) -> bool {
        let Some(lxss) = RegKey::open(HKEY_CURRENT_USER, lxss_subkey) else {
            return false;
        };

        // Windows registry key names are at most 255 UTF-16 characters (+1 for NUL).
        let mut name_buf = [0u16; 256];
        let mut index: u32 = 0;
        loop {
            let mut name_len = name_buf.len() as u32;
            // SAFETY: `lxss.0` is an open HKEY and `name_buf` can hold `name_len` UTF-16 units.
            let status = unsafe {
                RegEnumKeyExW(
                    lxss.0,
                    index,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            // End of enumeration or an unreadable key. Do not retry persistent errors.
            if status != ERROR_SUCCESS {
                break;
            }
            index += 1;

            let Some(distro_key) = RegKey::open(lxss.0, name_buf.as_ptr()) else {
                continue;
            };
            if has_non_empty_reg_sz(&distro_key, w!("DistributionName")) {
                return true;
            }
        }
        false
    }

    /// Returns true when `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`
    /// contains at least one subkey with a non-empty `REG_SZ` `DistributionName`.
    fn has_registered_wsl_distro() -> bool {
        has_registered_wsl_distro_at(w!(r"Software\Microsoft\Windows\CurrentVersion\Lxss"))
    }

    fn detect_windows_shells_with(
        locate_fn: impl Fn(&str) -> Option<String>,
        locate_git_bash_fn: impl Fn() -> Option<String>,
        has_wsl_distro_fn: impl Fn() -> bool,
    ) -> Vec<ShellProfile> {
        let mut shells = Vec::new();

        // 1. PowerShell 7
        if let Some(pwsh) = locate_fn("pwsh.exe") {
            shells.push(ShellProfile::new(
                "powershell",
                "PowerShell 7",
                pwsh,
                &["-NoLogo"],
            ));
        }

        // 2. Windows PowerShell
        if let Some(powershell) = locate_fn("powershell.exe") {
            shells.push(ShellProfile::new(
                "windows-powershell",
                "Windows PowerShell",
                powershell,
                &["-NoLogo"],
            ));
        }

        // 3. Command Prompt
        if let Some(cmd) = locate_fn("cmd.exe") {
            shells.push(ShellProfile::new("cmd", "Command Prompt", cmd, &[]));
        }

        // 4. Git Bash — prefer the Git-specific install locations, then fall
        //    back to `bash.exe` on PATH / common locations while rejecting the
        //    Windows WSL stub at `System32\bash.exe` / `SysWOW64\bash.exe`.
        if let Some(bash) = locate_git_bash_fn() {
            shells.push(ShellProfile::new(
                "git-bash",
                "Git Bash",
                bash,
                &["--login", "-i"],
            ));
        }

        // 5. WSL — only expose when both `wsl.exe` exists and at least one
        //    Linux distribution is registered in the Lxss registry key.
        if let Some(wsl) = locate_fn("wsl.exe")
            && has_wsl_distro_fn()
        {
            shells.push(ShellProfile::new("wsl", "WSL", wsl, &[]));
        }

        shells
    }

    pub(super) fn detect_local_shells() -> Vec<ShellProfile> {
        let system_root = system_root_dir();
        detect_windows_shells_with(
            locate,
            || locate_git_bash(&system_root),
            has_registered_wsl_distro,
        )
    }

    pub(super) fn fallback_shell() -> ShellProfile {
        ShellProfile::new("cmd", "Command Prompt", "cmd.exe", &[])
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::collections::HashSet;
        use std::ffi::OsString;

        fn path_set(paths: &[&str]) -> HashSet<String> {
            paths
                .iter()
                .map(|p| normalize_win_path_for_cmp(Path::new(p)))
                .collect()
        }

        #[test]
        fn wsl_skipped_when_no_distro_registered() {
            let shells = detect_windows_shells_with(
                |prog| match prog {
                    "powershell.exe" => {
                        Some(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into())
                    }
                    "cmd.exe" => Some(r"C:\Windows\System32\cmd.exe".into()),
                    "wsl.exe" => Some(r"C:\Windows\System32\wsl.exe".into()),
                    _ => None,
                },
                || None,
                || false,
            );
            assert!(
                !shells.iter().any(|s| s.id == "wsl"),
                "WSL must be omitted when no distro is registered"
            );
            assert_eq!(
                shells.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
                vec!["windows-powershell", "cmd"]
            );
        }

        #[test]
        fn wsl_included_when_distro_registered() {
            let shells = detect_windows_shells_with(
                |prog| match prog {
                    "cmd.exe" => Some(r"C:\Windows\System32\cmd.exe".into()),
                    "wsl.exe" => Some(r"C:\Windows\System32\wsl.exe".into()),
                    _ => None,
                },
                || None,
                || true,
            );
            let wsl = shells
                .iter()
                .find(|s| s.id == "wsl")
                .expect("WSL should be included when a distro is registered");
            assert_eq!(wsl.name, "WSL");
            assert_eq!(wsl.program, r"C:\Windows\System32\wsl.exe");
            assert!(wsl.args.is_empty());
        }

        #[test]
        fn system32_and_syswow64_bash_stubs_are_rejected() {
            let root = Path::new(r"C:\Windows\");
            assert!(is_wsl_bash_stub(
                Path::new(r"C:\Windows\System32\bash.exe"),
                root
            ));
            assert!(is_wsl_bash_stub(
                Path::new("c:/windows/system32/bash.exe"),
                root
            ));
            assert!(is_wsl_bash_stub(
                Path::new(r"C:\WINDOWS\SysWOW64\BASH.EXE"),
                root
            ));
            assert!(is_wsl_bash_stub(
                Path::new(r"\\?\C:\Windows\SysWOW64\bash.exe"),
                root
            ));
            assert!(is_wsl_bash_stub(
                Path::new(r"C:\Windows\Sysnative\bash.exe"),
                root
            ));

            let existing = path_set(&[
                r"C:\Windows\System32\bash.exe",
                r"C:\Windows\SysWOW64\bash.exe",
                r"C:\Windows\Sysnative\bash.exe",
            ]);
            let path_var =
                OsString::from(r"C:\Windows\System32;C:\Windows\SysWOW64;C:\Windows\Sysnative");
            let found = locate_git_bash_with(
                Path::new(r"C:\Windows"),
                Some(path_var.as_os_str()),
                None,
                &[PathBuf::from(r"C:\Program Files\Git\bin\bash.exe")],
                |p| existing.contains(&normalize_win_path_for_cmp(p)),
            );
            assert_eq!(
                found, None,
                "WSL System32/SysWOW64 bash.exe stubs must never be accepted as Git Bash"
            );

            let shells = detect_windows_shells_with(
                |prog| (prog == "cmd.exe").then(|| r"C:\Windows\System32\cmd.exe".into()),
                || found.clone(),
                || false,
            );
            assert!(!shells.iter().any(|s| s.id == "git-bash"));
        }

        #[test]
        fn real_git_bash_paths_are_accepted() {
            let root = Path::new(r"C:\Windows");
            for real in [
                r"C:\Program Files\Git\bin\bash.exe",
                r"C:\Program Files\Git\usr\bin\bash.exe",
                r"C:\Program Files (x86)\Git\bin\bash.exe",
                r"C:\Users\alice\AppData\Local\Programs\Git\bin\bash.exe",
                r"D:\PortableGit\bin\bash.exe",
            ] {
                assert!(
                    !is_wsl_bash_stub(Path::new(real), root),
                    "real Git Bash path should not be flagged as stub: {real}"
                );
            }

            // Even if System32\bash.exe appears earlier on PATH, skip it and pick the real Git Bash later on PATH.
            let existing = path_set(&[
                r"C:\Windows\System32\bash.exe",
                r"D:\PortableGit\bin\bash.exe",
            ]);
            let path_var = OsString::from(r"C:\Windows\System32;D:\PortableGit\bin");
            let found = locate_git_bash_with(root, Some(path_var.as_os_str()), None, &[], |p| {
                existing.contains(&normalize_win_path_for_cmp(p))
            });
            assert_eq!(found.as_deref(), Some(r"D:\PortableGit\bin\bash.exe"));

            // Fallback common location (e.g. LOCALAPPDATA Git install) is accepted when PATH has only stub.
            let existing_fallback = path_set(&[
                r"C:\Windows\SysWOW64\bash.exe",
                r"C:\Users\alice\AppData\Local\Programs\Git\bin\bash.exe",
            ]);
            let path_var_stub = OsString::from(r"C:\Windows\SysWOW64");
            let found_fallback = locate_git_bash_with(
                root,
                Some(path_var_stub.as_os_str()),
                None,
                &[PathBuf::from(
                    r"C:\Users\alice\AppData\Local\Programs\Git\bin\bash.exe",
                )],
                |p| existing_fallback.contains(&normalize_win_path_for_cmp(p)),
            );
            assert_eq!(
                found_fallback.as_deref(),
                Some(r"C:\Users\alice\AppData\Local\Programs\Git\bin\bash.exe")
            );
        }

        #[test]
        fn reg_sz_non_empty_and_missing_lxss_key_behave_cleanly() {
            assert!(is_supported_reg_string_type(REG_SZ));
            assert!(is_supported_reg_string_type(REG_EXPAND_SZ));
            assert!(!is_supported_reg_string_type(0));
            assert!(!is_non_empty_reg_sz_utf16(&[]));
            assert!(!is_non_empty_reg_sz_utf16(&[0]));
            assert!(!is_non_empty_reg_sz_utf16(&[' ' as u16, '\t' as u16, 0]));
            let ubuntu: Vec<u16> = "Ubuntu\0".encode_utf16().collect();
            assert!(is_non_empty_reg_sz_utf16(&ubuntu));
            let no_nul: Vec<u16> = "Debian".encode_utf16().collect();
            assert!(is_non_empty_reg_sz_utf16(&no_nul));

            assert!(!has_registered_wsl_distro_at(w!(
                r"Software\TermcUnitTestDoesNotExist\Lxss"
            )));
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::ShellProfile;
    use std::env;
    use std::path::Path;

    fn is_executable(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(path) {
            Ok(meta) => meta.is_file() && meta.permissions().mode() & 0o111 != 0,
            Err(_) => false,
        }
    }

    fn name_for(path: &Path) -> (String, String) {
        let file = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let id = match file.as_str() {
            "bash" => "bash".to_string(),
            "zsh" => "zsh".to_string(),
            "fish" => "fish".to_string(),
            "sh" | "dash" => "sh".to_string(),
            _ => file.clone(),
        };
        (id, file)
    }

    pub(super) fn detect_local_shells() -> Vec<ShellProfile> {
        let mut shells = Vec::new();
        let mut seen: Vec<String> = Vec::new();

        let mut push = |path: &Path| {
            let key = path.to_string_lossy().into_owned();
            if !is_executable(path) || seen.iter().any(|s| s == &key) {
                return;
            }
            seen.push(key.clone());
            let (id, name) = name_for(path);
            shells.push(ShellProfile::new(&id, &name, key, &["-l"]));
        };

        if let Some(shell) = env::var_os("SHELL") {
            let path = std::path::PathBuf::from(shell);
            if !path.as_os_str().is_empty() {
                push(&path);
            }
        }
        push(Path::new("/bin/bash"));
        push(Path::new("/bin/sh"));

        shells
    }

    pub(super) fn fallback_shell() -> ShellProfile {
        ShellProfile::new("sh", "sh", "/bin/sh", &["-l"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_local_shells_is_non_empty() {
        let shells = detect_local_shells();
        assert!(!shells.is_empty(), "expected at least one local shell");
        for shell in &shells {
            assert!(!shell.id.is_empty(), "shell id must not be empty");
            assert!(!shell.name.is_empty(), "shell name must not be empty");
            assert!(!shell.program.is_empty(), "shell program must not be empty");
        }
    }

    #[test]
    fn default_local_shell_works() {
        let default = default_local_shell();
        assert!(!default.id.is_empty());
        assert!(!default.name.is_empty());
        assert!(!default.program.is_empty());
        // The default must be the first detected shell when any exist.
        if let Some(first) = detect_local_shells().first() {
            assert_eq!(&default, first);
        }
    }

    #[test]
    fn detected_shell_ids_are_unique() {
        let shells = detect_local_shells();
        let mut ids: Vec<&str> = shells.iter().map(|s| s.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), shells.len(), "shell ids should be unique");
    }
}
