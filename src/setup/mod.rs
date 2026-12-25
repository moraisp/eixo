//! One-shot multiplexer setup (`eixo --setup=<target>`).
//!
//! Each supported multiplexer lives in its own submodule so adding future targets
//! (e.g. tmux, zellij) stays isolated from the rest of the codebase.

mod herdr;

use std::fmt;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::state::files::write_atomic;

pub const TARGETS: &[&str] = &["herdr"];

#[derive(Debug, Clone, Default)]
pub struct SetupReport {
    pub target: String,
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
}

impl SetupReport {
    pub fn new(target: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            lines: Vec::new(),
            warnings: Vec::new(),
        }
    }

    pub fn line(&mut self, msg: impl Into<String>) {
        self.lines.push(msg.into());
    }

    pub fn warn(&mut self, msg: impl Into<String>) {
        self.warnings.push(msg.into());
    }
}

impl fmt::Display for SetupReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Configured eixo for {}:", self.target)?;
        for line in &self.lines {
            writeln!(f, "  {line}")?;
        }
        for warn in &self.warnings {
            writeln!(f, "  warning: {warn}")?;
        }
        Ok(())
    }
}

pub fn supported_targets_list() -> String {
    TARGETS.join(", ")
}

/// Atomically installs a file and applies explicit UNIX permissions.
pub(crate) fn install_file(path: &Path, content: &[u8], mode: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    write_atomic(path, content)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("chmod {:o} {}: {e}", mode, path.display()))?;
    Ok(())
}

/// Finds an executable on `PATH` or common system/user bin directories.
pub(crate) fn find_executable(name: &str) -> Option<PathBuf> {
    let is_exec = |p: &Path| {
        fs::metadata(p)
            .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
            .unwrap_or(false)
    };
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(name);
            if is_exec(&cand) {
                return Some(cand);
            }
        }
    }
    let mut fallbacks = vec![
        PathBuf::from("/usr/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/sbin"),
        PathBuf::from("/opt/homebrew/bin"),
    ];
    if let Some(home) = dirs::home_dir() {
        fallbacks.push(home.join(".local/bin"));
    }
    for dir in fallbacks {
        let cand = dir.join(name);
        if is_exec(&cand) {
            return Some(cand);
        }
    }
    None
}

pub fn run(target: &str) -> Result<SetupReport, String> {
    let normalized = target.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "herdr" => herdr::run(),
        "" => Err(format!(
            "--setup requires a target (supported: {})",
            supported_targets_list()
        )),
        other => Err(format!(
            "unknown setup target '{other}' (supported: {})",
            supported_targets_list()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_setup_target_lists_supported_targets() {
        let err = run("tmux-nonexistent").unwrap_err();
        assert!(err.contains("unknown setup target 'tmux-nonexistent'"));
        assert!(err.contains("herdr"));

        let empty = run("   ").unwrap_err();
        assert!(empty.contains("herdr"));
    }
}
