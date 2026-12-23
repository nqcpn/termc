//! Local shell discovery.
//!
//! Detects the shells available on the current machine in priority order so
//! the app can populate its shell picker and pick a sensible default.

// This module is the public building block consumed by the app layer.
#![allow(dead_code)]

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
    use std::path::{Path, PathBuf};

    /// Returns true when `path` points at an existing regular file.
    fn file_exists(path: &Path) -> bool {
        path.is_file()
    }

    /// Resolve `name` against every directory in `PATH` (honouring `PATHEXT`
    /// for extension-less names such as `pwsh` or `bash`).
    fn find_in_path(name: &str) -> Option<PathBuf> {
        let path_var = env::var_os("PATH")?;
        let path = Path::new(name);

        // If the caller gave an explicit path, only check that path.
        if path.components().count() > 1 || path.is_absolute() {
            return file_exists(path).then(|| path.to_path_buf());
        }

        let mut extensions: Vec<String> = Vec::new();
        if path.extension().is_some() {
            extensions.push(String::new());
        } else {
            if let Some(pathext) = env::var_os("PATHEXT") {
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

        for dir in env::split_paths(&path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for ext in &extensions {
                let candidate = if ext.is_empty() {
                    dir.join(name)
                } else {
                    dir.join(format!("{name}{ext}"))
                };
                if file_exists(&candidate) {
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
                let system_root = env::var_os("SystemRoot")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
                locations.push(system_root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
            }
            "cmd.exe" => {
                let system_root = env::var_os("SystemRoot")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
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
                let system_root = env::var_os("SystemRoot")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
                locations.push(system_root.join(r"System32\wsl.exe"));
            }
            _ => {}
        }
        locations
    }

    /// Find `program` via PATH first, then via common install locations.
    fn locate(program: &str) -> Option<String> {
        if let Some(found) = find_in_path(program) {
            return Some(found.to_string_lossy().into_owned());
        }
        common_locations(program)
            .into_iter()
            .find(|p| file_exists(p))
            .map(|p| p.to_string_lossy().into_owned())
    }

    pub(super) fn detect_local_shells() -> Vec<ShellProfile> {
        let mut shells = Vec::new();

        // 1. PowerShell 7
        if let Some(pwsh) = locate("pwsh.exe") {
            shells.push(ShellProfile::new(
                "powershell",
                "PowerShell 7",
                pwsh,
                &["-NoLogo"],
            ));
        }

        // 2. Windows PowerShell
        if let Some(powershell) = locate("powershell.exe") {
            shells.push(ShellProfile::new(
                "windows-powershell",
                "Windows PowerShell",
                powershell,
                &["-NoLogo"],
            ));
        }

        // 3. Command Prompt
        if let Some(cmd) = locate("cmd.exe") {
            shells.push(ShellProfile::new("cmd", "Command Prompt", cmd, &[]));
        }

        // 4. Git Bash — prefer the Git-specific install locations, then fall
        //    back to a `bash.exe` found on PATH (some Git installs only add
        //    `usr\bin` to PATH). Checking Git's directories first avoids
        //    picking up the WSL launcher at `System32\bash.exe`.
        let git_bash = [
            r"C:\Program Files\Git\bin\bash.exe",
            r"C:\Program Files (x86)\Git\bin\bash.exe",
        ]
        .iter()
        .find(|p| Path::new(p).is_file())
        .map(|p| p.to_string())
        .or_else(|| locate("bash.exe"));
        if let Some(bash) = git_bash {
            shells.push(ShellProfile::new(
                "git-bash",
                "Git Bash",
                bash,
                &["--login", "-i"],
            ));
        }

        // 5. WSL
        if let Some(wsl) = locate("wsl.exe") {
            shells.push(ShellProfile::new("wsl", "WSL", wsl, &[]));
        }

        shells
    }

    pub(super) fn fallback_shell() -> ShellProfile {
        ShellProfile::new("cmd", "Command Prompt", "cmd.exe", &[])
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
