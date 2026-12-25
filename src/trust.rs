//! Asks before the first session in a folder that brings its own agent configuration.
//!
//! Hooks and MCP servers in such files are commands that a harness runs by itself: Claude in every
//! mode, Codex and Cursor in Bypass. Their own programs ask first; what the bridge uses does not.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use crate::bridge::client::default_data_dir;
use crate::state::{files::write_atomic, history};
use crate::ui::text::show_hidden_chars;

const CONFIG_FILES: [&str; 11] = [
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".mcp.json",
    ".codex/config.toml",
    ".codex/hooks.json",
    ".cursor/hooks.json",
    ".cursor/mcp.json",
    ".opencode",
    "opencode.json",
    "opencode.jsonc",
    ".pi",
];

/// False when the user does not trust the project, which was said then.
pub fn ask_if_needed() -> bool {
    let Ok(cwd) = std::env::current_dir() else {
        return true;
    };
    let home = dirs::home_dir();
    let (root, found) = agent_config(&cwd, home.as_deref());
    let list = default_data_dir().join("trusted-folders.json");
    // A worktree is as trusted as its repository.
    let project = main_repository(&root).unwrap_or(root);
    let used = |dir: &Path| {
        !history::load_index_for_cwd(&dir.to_string_lossy()).is_empty()
            || claude_trusts(dir, home.as_deref())
    };
    if found.is_empty() || trusted_folders(&list).contains(&project) || used(&cwd) || used(&project)
    {
        return true;
    }
    println!("This project brings its own configuration for agents:");
    for file in &found {
        println!("  {}", show_hidden_chars(&file.to_string_lossy()));
    }
    print!("It can run commands on your computer without asking you.\nDo you trust this project? [y/N] ");
    let _ = io::stdout().flush();
    let answer = read_answer();
    if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
        if !answer.ends_with('\n') {
            println!();
        }
        eprintln!("eixo did not start, as you do not trust this project.");
        return false;
    }
    let mut folders = trusted_folders(&list);
    folders.push(project);
    let _ = std::fs::create_dir_all(default_data_dir());
    let saved = serde_json::to_vec_pretty(&folders)
        .map_err(|e| e.to_string())
        .and_then(|json| write_atomic(&list, &json));
    if let Err(e) = saved {
        eprintln!("Could not remember that: {e}");
    }
    true
}

/// What the user types, also when something else is piped into eixo.
fn read_answer() -> String {
    let mut answer = String::new();
    let _ = match std::fs::File::open("/dev/tty") {
        Ok(tty) => io::BufReader::new(tty).read_line(&mut answer),
        Err(_) => io::stdin().read_line(&mut answer),
    };
    answer
}

/// The top of the repository that `cwd` is in, or `cwd`, and the files up to there. What lies in the
/// home folder is the user's own.
fn agent_config(cwd: &Path, home: Option<&Path>) -> (PathBuf, Vec<PathBuf>) {
    let root = cwd
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(cwd);
    let found = cwd
        .ancestors()
        .take_while(|dir| dir.starts_with(root))
        .filter(|dir| Some(*dir) != home)
        .flat_map(|dir| CONFIG_FILES.map(|name| dir.join(name)))
        .filter(|file| file.exists())
        .collect();
    (root.to_path_buf(), found)
}

/// The repository that `root` is a worktree of. Only if git's files there name this folder too, as
/// anyone can put a `.git` into a folder that points to a repository of the user.
fn main_repository(root: &Path) -> Option<PathBuf> {
    let link = root.join(".git");
    let text = std::fs::read_to_string(&link).ok()?;
    let git_dir = Path::new(text.strip_prefix("gitdir:")?.trim());
    let back = std::fs::read_to_string(git_dir.join("gitdir")).ok()?;
    if Path::new(back.trim()).canonicalize().ok()? != link.canonicalize().ok()? {
        return None;
    }
    let common = std::fs::read_to_string(git_dir.join("commondir")).ok()?;
    let common = git_dir.join(common.trim()).canonicalize().ok()?;
    common.parent().map(Path::to_path_buf)
}

fn trusted_folders(list: &Path) -> Vec<PathBuf> {
    std::fs::read(list)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

/// Whether the user already told Claude Code that this folder, or one above it, is fine.
fn claude_trusts(cwd: &Path, home: Option<&Path>) -> bool {
    let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| home.map(Path::to_path_buf))
    else {
        return false;
    };
    std::fs::read(dir.join(".claude.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .is_some_and(|config| trusted_in(&config, cwd))
}

fn trusted_in(config: &serde_json::Value, cwd: &Path) -> bool {
    cwd.ancestors().any(|dir| {
        config["projects"][dir.to_string_lossy().as_ref()]["hasTrustDialogAccepted"] == true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn finds_what_a_repository_brings_along_but_not_what_is_the_users_own() {
        let home = std::env::temp_dir().join(format!("eixo-trust-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let sub = home.join("repo/sub");
        for dir in [home.join(".claude"), sub.clone(), home.join("plain")] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(home.join(".claude/settings.json"), "{}").unwrap();
        fs::write(home.join(".mcp.json"), "{}").unwrap();
        let of = |dir: &Path| agent_config(dir, Some(&home));

        assert_eq!(of(&home).1, [] as [PathBuf; 0]);
        assert_eq!(of(&home.join("plain")).1, [] as [PathBuf; 0]);
        fs::create_dir(home.join("repo/.git")).unwrap();
        assert_eq!(of(&sub), (home.join("repo"), vec![]));
        fs::write(home.join("repo/.mcp.json"), "{}").unwrap();
        assert_eq!(of(&sub).1, [home.join("repo/.mcp.json")]);
        fs::create_dir(sub.join(".codex")).unwrap();
        fs::write(sub.join(".codex/config.toml"), "").unwrap();
        let both = [sub.join(".codex/config.toml"), home.join("repo/.mcp.json")];
        assert_eq!(of(&sub).1, both);
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_worktree_belongs_to_its_repository_but_no_folder_can_claim_to() {
        let base = std::env::temp_dir().join(format!("eixo-trust-wt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (repo, copy) = (base.join("repo"), base.join("copy"));
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let mut git = std::process::Command::new("git");
            git.arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=a", "-c", "user.email=a@b"]);
            assert!(
                git.args(args).output().unwrap().status.success(),
                "{args:?}"
            );
        };
        git(&["init", "-q"]);
        git(&["commit", "-qm", "one", "--allow-empty", "--no-gpg-sign"]);
        git(&["worktree", "add", "-q", copy.to_str().unwrap()]);
        let repo = repo.canonicalize().unwrap();
        assert_eq!(main_repository(&copy), Some(repo.clone()));
        assert_eq!(main_repository(&repo), None);
        let other = base.join("other");
        fs::create_dir_all(&other).unwrap();
        fs::copy(copy.join(".git"), other.join(".git")).unwrap();
        assert_eq!(main_repository(&other), None);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn trust_given_to_claude_covers_the_folders_below() {
        let config = serde_json::json!({ "projects": {
            "/a": { "hasTrustDialogAccepted": true },
            "/b": { "hasTrustDialogAccepted": false },
        }});
        assert!(trusted_in(&config, Path::new("/a/b")));
        assert!(!trusted_in(&config, Path::new("/b")));
        assert!(!trusted_in(&config, Path::new("/ab")));
    }
}
