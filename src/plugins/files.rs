//! Finds plugins: those that come with eixo, and those in the user's folder. Never those of a
//! project, as a plugin may run commands.

use std::path::{Path, PathBuf};

use crate::state::watch::plugins_dir;

/// Plugins that come with eixo. One of the user with the same name takes the place of ours.
pub const BUILT_IN: &[(&str, &str)] = &[("usage", include_str!("../../plugins/usage.lua"))];

/// A plugin that has not been started.
#[derive(Debug, Clone, Default)]
pub struct Source {
    pub name: String,
    /// None if it comes with eixo.
    pub path: Option<PathBuf>,
    pub code: String,
    /// Why it cannot be started.
    pub error: Option<String>,
}

impl Source {
    /// What error messages call its file: `<name>.lua` or `<name>/init.lua`.
    pub fn place(&self) -> String {
        let init = self.path.as_ref().is_some_and(|p| p.ends_with("init.lua"));
        match init {
            true => format!("{}/init.lua", self.name),
            false => format!("{}.lua", self.name),
        }
    }
}

pub fn built_in_source(name: &str) -> Option<&'static str> {
    let found = BUILT_IN.iter().find(|(own, _)| *own == name);
    found.map(|(_, code)| *code)
}

/// The name of a plugin goes into items, `{name.part}`, and settings.
fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

pub fn find_plugins() -> Vec<Source> {
    find_plugins_in(&plugins_dir())
}

/// `<name>.lua` and `<name>/init.lua`, by name.
pub(super) fn find_plugins_in(dir: &Path) -> Vec<Source> {
    let mut found: Vec<Source> = BUILT_IN
        .iter()
        .map(|(name, code)| Source {
            name: name.to_string(),
            code: code.to_string(),
            ..Default::default()
        })
        .collect();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    for path in paths {
        // `usage.old/` is not another `usage`.
        let name = match path.is_dir() {
            true => path.file_name(),
            false => path.file_stem(),
        };
        let Some(name) = name.and_then(|name| name.to_str()).map(str::to_string) else {
            continue;
        };
        let file = match path.is_dir() {
            true => path.join("init.lua"),
            false if path.extension().is_some_and(|e| e == "lua") => path,
            false => continue,
        };
        // A folder without `init.lua` holds something else.
        if !file.is_file() || name.starts_with('.') {
            continue;
        }
        let code = std::fs::read_to_string(&file);
        let error = match &code {
            _ if !is_name(&name) => Some("a name has only letters, digits, - and _".into()),
            Err(e) => Some(e.to_string()),
            Ok(_) => None,
        };
        found.retain(|other| other.name != name);
        found.push(Source {
            name,
            path: Some(file),
            code: code.unwrap_or_default(),
            error,
        });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}
