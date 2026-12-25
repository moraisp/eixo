//! Git for executors: a copy of the repository for one that needs its own, and what they changed.

use super::Worker;
use crate::bridge::client::default_data_dir;
use crate::state::files::write_atomic;
use std::path::{Path, PathBuf};

/// Commits made here are on no branch and nobody sees them.
const IDENTITY: [&str; 4] = ["-c", "user.name=eixo", "-c", "user.email=eixo@localhost"];
/// What tools leave behind, in case the repository does not ignore it.
const FILES: [&str; 5] = [
    "--",
    ".",
    ":(exclude,glob)**/__pycache__/**",
    ":(exclude,glob)**/node_modules/**",
    ":(exclude,glob)**/.venv/**",
];
/// New files up to this size in total come along into a worktree. Beyond that, it is more likely
/// data than code.
const MAX_NEW_BYTES: u64 = 50 * 1024 * 1024;
/// The files as the repository had them when the worktree was made, or as they were applied last.
/// Not HEAD, as an executor may commit. Each worktree has a ref of its own under this name.
const BASE: &str = "refs/worktree/eixo-base";

pub fn worktrees_dir() -> PathBuf {
    default_data_dir().join("worktrees")
}

/// Validates that a saved worktree path is a direct, non-symlink child under `worktrees_dir()`.
pub fn is_safe_worktree_path(path: &Path) -> bool {
    let base = worktrees_dir();
    if path.parent() != Some(base.as_path()) {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return false;
    }
    !std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn next_temp_seq() -> u64 {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Path segments that must not be silently overwritten by worktree apply in Edits mode.
fn is_protected_rel_path(name: &str) -> bool {
    const PROTECTED: &[&str] = &[
        ".git",
        ".gitmodules",
        ".gitattributes",
        ".husky",
        ".claude",
        ".codex",
        ".cursor",
        ".gemini",
        ".gemini-plugin",
        ".antigravity-plugin",
        ".mcp.json",
        ".opencode",
        "opencode.json",
        "opencode.jsonc",
        ".pi",
        ".vscode",
        ".idea",
        ".config",
        ".envrc",
        ".bashrc",
        ".bash_profile",
        ".zshrc",
        ".zprofile",
        ".profile",
        ".ssh",
        ".gnupg",
    ];
    Path::new(name).components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|seg| PROTECTED.iter().any(|p| p.eq_ignore_ascii_case(seg)))
    })
}

fn apply_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

async fn with_temp_index<T, F, Fut>(worktree: &Path, f: F) -> Result<T, String>
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let seq = next_temp_seq();
    let idx = std::env::temp_dir().join(format!("eixo-wt-idx-{}-{seq}", std::process::id()));
    if let Ok(git_dir) = git(worktree, &["rev-parse", "--absolute-git-dir"]).await {
        let src = Path::new(git_dir.trim_end()).join("index");
        let _ = tokio::fs::copy(&src, &idx).await;
    }
    let res = f(idx.clone()).await;
    let _ = tokio::fs::remove_file(&idx).await;
    res
}

async fn run(cwd: &Path, index: Option<&Path>, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = tokio::process::Command::new("git");
    command.arg("-C").arg(cwd).args(IDENTITY).args(args);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    command
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = command.output().await.map_err(|e| format!("git: {e}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(format!("git {}: {}", args[0], error.trim()))
}

async fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let output = run(cwd, None, args).await?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// Like `git`, for all files but those that tools leave behind.
async fn git_on_files(cwd: &Path, args: &[&str]) -> Result<String, String> {
    git(cwd, &[args, &FILES].concat()).await
}

async fn root_of(cwd: &Path) -> Result<PathBuf, String> {
    let root = git(cwd, &["rev-parse", "--show-toplevel"]).await?;
    Ok(root.trim_end_matches('\n').into())
}

/// A commit of the files as they are now, with what is not committed yet. The repository's own
/// index is left alone.
async fn snapshot(root: &Path, index: &Path) -> Result<String, String> {
    let head = git(root, &["rev-parse", "HEAD"]).await;
    let head = head.map_err(|_| "A worktree needs a repository with a commit.")?;
    let git_dir = git(root, &["rev-parse", "--absolute-git-dir"]).await?;
    // Starting from a copy, git reads only files that changed.
    let _ = tokio::fs::copy(Path::new(git_dir.trim_end()).join("index"), index).await;
    let new = git_on_files(root, &["ls-files", "-z", "--others", "--exclude-standard"]).await?;
    let mut new_bytes = 0;
    for path in new.split_terminator('\0') {
        let meta = tokio::fs::symlink_metadata(root.join(path)).await;
        new_bytes += meta.map_or(0, |m| m.len());
    }
    let which = if new_bytes > MAX_NEW_BYTES {
        "--update"
    } else {
        "--all"
    };
    run(root, Some(index), &[&["add", which], &FILES[..]].concat()).await?;
    let tree = run(root, Some(index), &["write-tree"]).await?;
    let tree = String::from_utf8_lossy(&tree).trim().to_string();
    let head = head.trim();
    if git(root, &["rev-parse", "HEAD^{tree}"]).await?.trim() == tree {
        return Ok(head.into());
    }
    let commit = ["commit-tree", &tree, "-p", head, "-m", "snapshot"];
    Ok(git(root, &commit).await?.trim().to_string())
}

/// Adds a copy of the repository as it is now at `path`, or goes on with the one that is there.
/// Returns the folder in it that corresponds to `cwd`.
pub async fn add_worktree(path: &Path, cwd: &str) -> Result<String, String> {
    let cwd = Path::new(cwd);
    let root = root_of(cwd).await?;
    let prefix = git(cwd, &["rev-parse", "--show-prefix"]).await?;
    // Its session could not be opened the last time.
    let is_there = path.exists() && git(path, &["rev-parse", BASE]).await.is_ok();
    if !is_there {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        let index = path.with_extension("index");
        let commit = snapshot(&root, &index).await;
        let _ = tokio::fs::remove_file(&index).await;
        let (target, commit) = (path.to_string_lossy(), commit?);
        git(&root, &["worktree", "add", "--detach", &target, &commit]).await?;
        git(path, &["update-ref", BASE, &commit]).await?;
    }
    let inside = path.join(prefix.trim_end_matches('\n'));
    let inside = inside.to_string_lossy();
    Ok(inside.trim_end_matches('/').to_string())
}

pub async fn remove_worktree(path: &Path) {
    let target = path.to_string_lossy();
    // Git finds the repository through the worktree itself.
    let removed = git(path, &["worktree", "remove", "--force", "--force", &target]).await;
    if removed.is_err() && is_safe_worktree_path(path) {
        let _ = tokio::fs::remove_dir_all(path).await;
    }
}

/// Files that were changed since the last `workers apply`. What git cannot tell counts as changed,
/// as a worktree without changes gets deleted.
pub async fn unmerged_changes(worktree: &Path) -> Vec<String> {
    if !worktree.exists() {
        return Vec::new();
    }
    let changed = with_temp_index(worktree, |idx| async move {
        let idx = Some(idx.as_path());
        run(
            worktree,
            idx,
            &[&["add", "--all", "--intent-to-add"][..], &FILES[..]].concat(),
        )
        .await?;
        let raw = run(
            worktree,
            idx,
            &["diff", "--name-only", "--no-renames", "-z", BASE],
        )
        .await?;
        Ok(String::from_utf8_lossy(&raw).into_owned())
    })
    .await;
    match changed {
        Ok(names) => {
            let names = names.split_terminator('\0');
            names.take(20).map(String::from).collect()
        }
        Err(e) => vec![format!("{} ({e})", worktree.display())],
    }
}

/// Makes `paths`, which were applied, a part of the base. The executor's own commits, index and
/// HEAD stay as they are.
async fn move_base(worktree: &Path, paths: &[&str]) -> Result<(), String> {
    let seq = next_temp_seq();
    let index = std::env::temp_dir().join(format!("eixo-wt-base-{}-{seq}", std::process::id()));
    let commit = async {
        let index = Some(index.as_path());
        run(worktree, index, &["read-tree", BASE]).await?;
        let add = ["add", "--all", "--force", "--"];
        run(worktree, index, &[&add[..], paths].concat()).await?;
        run(worktree, index, &["write-tree"]).await
    };
    let tree = commit.await;
    let _ = tokio::fs::remove_file(&index).await;
    let tree = String::from_utf8_lossy(&tree?).trim().to_string();
    let commit = ["commit-tree", &tree, "-p", BASE, "-m", "applied"];
    let commit = git(worktree, &commit).await?;
    git(worktree, &["update-ref", BASE, commit.trim()]).await?;
    Ok(())
}

async fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match tokio::fs::read(path).await {
        Ok(content) => Ok(Some(content)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

/// Merges a file three ways. The flag says whether both sides changed the same place.
async fn merge(ours: &Path, base: &[u8], theirs: &Path) -> Result<(Vec<u8>, bool), String> {
    let seq = next_temp_seq();
    let base_file = std::env::temp_dir().join(format!("eixo-base-{}-{seq}", std::process::id()));
    tokio::fs::write(&base_file, base)
        .await
        .map_err(|e| format!("write {}: {e}", base_file.display()))?;
    let mut cmd = tokio::process::Command::new("git");
    cmd.args([
        "merge-file",
        "-p",
        "-L",
        "here",
        "-L",
        "before",
        "-L",
        "executor",
    ])
    .args([ours, &base_file, theirs])
    .stdin(std::process::Stdio::null())
    .kill_on_drop(true);
    let output = cmd.output().await;
    let _ = tokio::fs::remove_file(&base_file).await;
    let output = output.map_err(|e| format!("git: {e}"))?;
    match output.status.code() {
        Some(0) => Ok((output.stdout, false)),
        // The number of conflicts.
        Some(1..=127) => Ok((output.stdout, true)),
        _ => Err(String::from_utf8_lossy(&output.stderr).trim().to_string()),
    }
}

/// Whether the file, or a folder on the way to it, is a link. Writing there could end up anywhere.
fn is_behind_link(root: &Path, name: &str) -> bool {
    let mut path = root.to_path_buf();
    Path::new(name).components().any(|part| {
        path.push(part);
        std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink())
    })
}

/// Brings one changed file of a worktree to `root`. False leaves a conflict.
async fn bring_file(
    worktree: &Path,
    name: &str,
    root: &Path,
    new_mode: bool,
) -> Result<bool, String> {
    if is_behind_link(root, name) {
        return Err(format!("{name} is behind a link"));
    }
    let ours = &root.join(name);
    let theirs = worktree.join(name);
    let meta = tokio::fs::symlink_metadata(&theirs).await;
    if meta.as_ref().is_ok_and(|m| !m.is_file()) {
        return Err(format!("{name} is not a regular file"));
    }
    let blob = format!("{BASE}:{name}");
    let before = run(worktree, None, &["cat-file", "blob", &blob]).await.ok();
    let (here, there) = (read(ours).await?, read(&theirs).await?);
    let permissions = meta.ok().map(|m| m.permissions());
    if let Some(mode) = permissions.clone().filter(|_| new_mode && here.is_some()) {
        std::fs::set_permissions(ours, mode)
            .map_err(|e| format!("make {name} executable or not: {e}"))?;
    }
    if here == there {
        return Ok(true);
    }
    let content = match (here, there) {
        // Nothing happened to it here in the meantime.
        (here, Some(there)) if here == before => Some(there),
        (here, None) if here == before => None,
        (Some(_), Some(_)) => {
            let (merged, conflict) = merge(ours, &before.unwrap_or_default(), &theirs).await?;
            write(ours, &merged, None).await?;
            return Ok(!conflict);
        }
        // One side deleted what the other one changed.
        _ => {
            return Err(format!(
                "{name} was deleted on one side and changed on the other"
            ))
        }
    };
    match content {
        Some(content) => write(ours, &content, permissions).await?,
        None => tokio::fs::remove_file(ours)
            .await
            .map_err(|e| format!("delete {}: {e}", ours.display()))?,
    }
    Ok(true)
}

async fn write(
    path: &Path,
    content: &[u8],
    permissions: Option<std::fs::Permissions>,
) -> Result<(), String> {
    let as_text = |e: std::io::Error| format!("write {}: {e}", path.display());
    let before = std::fs::metadata(path).map(|m| m.permissions()).ok();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(as_text)?;
    }
    write_atomic(path, content)?;
    // New files of ours are private. Code is not.
    match before.or(permissions) {
        Some(permissions) => std::fs::set_permissions(path, permissions).map_err(as_text),
        None => Ok(()),
    }
}

/// Brings the changes of a worktree into the repository of `cwd`, as uncommitted changes.
#[cfg(test)]
pub async fn apply_worktree(worktree: &Path, cwd: &str) -> Result<String, String> {
    apply_worktree_with_policy(worktree, cwd, false).await
}

pub async fn apply_worktree_with_policy(
    worktree: &Path,
    cwd: &str,
    reject_protected: bool,
) -> Result<String, String> {
    let _guard = apply_lock().lock().await;
    let raw = with_temp_index(worktree, |idx| async move {
        let idx = Some(idx.as_path());
        run(worktree, idx, &[&["add", "--all"][..], &FILES[..]].concat()).await?;
        let out = run(
            worktree,
            idx,
            &["diff", "--cached", "--raw", "--no-renames", "-z", BASE],
        )
        .await?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    })
    .await?;
    // `:100644 100755 <blob> <blob> M`, and then the name.
    let raw: Vec<&str> = raw.split_terminator('\0').collect();
    let changed = raw.chunks(2).filter(|pair| pair.len() == 2).map(|pair| {
        let mut parts = pair[0].trim_start_matches(':').split(' ');
        let (before, after) = (parts.next(), parts.next());
        let status = parts.next_back().unwrap_or("");
        let is_file = |mode: Option<&str>| mode.is_some_and(|m| m.starts_with("100"));
        let is_delete = status.starts_with('D');
        (
            pair[1],
            is_file(before) && is_file(after) && before != after,
            is_delete,
        )
    });
    // Apply deletions before additions/modifications so replacing a dir with a file avoids EISDIR.
    let mut changed: Vec<(&str, bool, bool)> = changed.collect();
    changed.sort_by_key(|&(_, _, is_delete)| !is_delete);
    if changed.is_empty() {
        return Ok("It changed nothing since the last time.".into());
    }
    let root = root_of(Path::new(cwd)).await?;
    let (mut applied, mut conflicts, mut problems) = (Vec::new(), Vec::new(), Vec::new());
    for (name, new_mode, _) in changed {
        if reject_protected && is_protected_rel_path(name) {
            problems.push(format!("{name} is protected in Edits mode"));
            continue;
        }
        match bring_file(worktree, name, &root, new_mode).await {
            Ok(true) => applied.push(name),
            Ok(false) => conflicts.push(name),
            Err(problem) => problems.push(problem),
        }
    }
    // The next diff starts from here. What could not be applied stays a change.
    let paths: Vec<&str> = applied.iter().chain(&conflicts).copied().collect();
    if !paths.is_empty() {
        move_base(worktree, &paths).await?;
    }
    let mut text = Vec::new();
    if !applied.is_empty() {
        applied.sort();
        text.push(format!("Applied: {}.", applied.join(", ")));
    }
    if !conflicts.is_empty() {
        text.push(format!(
            "Conflicts, marked in the files: {}.",
            conflicts.join(", ")
        ));
    }
    if !problems.is_empty() {
        text.push(format!("Not applied: {}.", problems.join("; ")));
    }
    let text = text.join(" ");
    if conflicts.is_empty() && problems.is_empty() {
        Ok(text)
    } else {
        Err(text)
    }
}

/// Where to look for the changes of an executor.
pub enum Changes {
    Worktree(PathBuf),
    Files { cwd: PathBuf, files: Vec<String> },
}

impl Changes {
    pub fn of(worker: &Worker, files: Vec<String>) -> Result<Self, String> {
        if let Some(path) = &worker.worktree {
            return Ok(Self::Worktree(path.clone()));
        }
        if files.is_empty() {
            return Err(format!("{} has not edited a file.", worker.id));
        }
        Ok(Self::Files {
            cwd: worker.app.cwd.clone().into(),
            files,
        })
    }

    pub async fn diff(self) -> Result<String, String> {
        let diff = match self {
            Self::Worktree(path) => {
                let wt = path.clone();
                with_temp_index(&wt, |idx| async move {
                    let idx = Some(idx.as_path());
                    run(
                        &path,
                        idx,
                        &[&["add", "--all", "--intent-to-add"][..], &FILES[..]].concat(),
                    )
                    .await?;
                    let out = run(&path, idx, &["diff", BASE]).await?;
                    Ok(String::from_utf8_lossy(&out).into_owned())
                })
                .await?
            }
            // Others may work in the same folder, so this looks only at files it edited.
            Self::Files { cwd, files } => {
                let on_files = |first: &[&'static str]| -> Vec<String> {
                    let first = first.iter().map(|s| s.to_string());
                    first.chain(files.iter().cloned()).collect()
                };
                let of = |args: Vec<String>| {
                    let cwd = cwd.clone();
                    async move {
                        let args: Vec<&str> = args.iter().map(String::as_str).collect();
                        git(&cwd, &args).await
                    }
                };
                let mut diff = of(on_files(&["diff", "HEAD", "--"])).await?;
                let new = ["ls-files", "-z", "--others", "--exclude-standard", "--"];
                const MAX_UNTRACKED_DIFF_BYTES: u64 = 128 * 1024;
                for path in of(on_files(&new)).await?.split_terminator('\0') {
                    use tokio::io::AsyncReadExt;
                    let text = match tokio::fs::File::open(cwd.join(path)).await {
                        Ok(file) => {
                            let mut buf = Vec::new();
                            match file
                                .take(MAX_UNTRACKED_DIFF_BYTES + 1)
                                .read_to_end(&mut buf)
                                .await
                            {
                                Ok(_) => {
                                    let truncated = buf.len() as u64 > MAX_UNTRACKED_DIFF_BYTES;
                                    if truncated {
                                        buf.truncate(MAX_UNTRACKED_DIFF_BYTES as usize);
                                    }
                                    let mut s = String::from_utf8_lossy(&buf).into_owned();
                                    if truncated {
                                        s.push_str("\n… (truncated)");
                                    }
                                    s
                                }
                                Err(e) => format!("({e})"),
                            }
                        }
                        Err(e) => format!("({e})"),
                    };
                    diff.push_str(&format!("new file {path}\n"));
                    for line in text.lines() {
                        diff.push_str(&format!("+{line}\n"));
                    }
                }
                diff
            }
        };
        Ok(if diff.is_empty() {
            "No changes.".into()
        } else {
            diff
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Repo {
        root: PathBuf,
        copy: PathBuf,
    }

    impl Repo {
        async fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("eixo-wt-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let repo = Self {
                root: dir.join("repo"),
                copy: dir.join("copy"),
            };
            std::fs::create_dir_all(repo.root.join("sub")).unwrap();
            repo.write("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n");
            repo.write("gone.txt", "bye\n");
            git(&repo.root, &["init", "-q"]).await.unwrap();
            git(&repo.root, &["add", "--all"]).await.unwrap();
            git(&repo.root, &["commit", "-qm", "one", "--no-gpg-sign"])
                .await
                .unwrap();
            repo
        }

        async fn copied(&self) -> String {
            let cwd = self.root.join("sub");
            std::fs::create_dir_all(&cwd).unwrap();
            let inside = add_worktree(&self.copy, &cwd.to_string_lossy()).await;
            inside.unwrap()
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.root.join(name), text).unwrap();
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.root.join(name)).unwrap()
        }

        async fn apply(&self) -> Result<String, String> {
            apply_worktree(&self.copy, &self.root.to_string_lossy()).await
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.root.parent().unwrap());
        }
    }

    #[tokio::test]
    async fn a_worktree_has_what_is_not_committed_and_brings_back_only_its_own_changes() {
        let repo = Repo::new("dirty").await;
        repo.write("a.txt", "one\n2\n3\n4\n5\n6\n7\n8\n");
        repo.write("new.txt", "untracked\n");
        let status = git(&repo.root, &["status", "--porcelain"]).await.unwrap();
        let inside = repo.copied().await;
        assert_eq!(inside, repo.copy.join("sub").to_string_lossy());
        let read = |name: &str| std::fs::read_to_string(repo.copy.join(name)).unwrap();
        assert!(read("a.txt").starts_with("one\n"));
        assert_eq!(read("new.txt"), "untracked\n");
        // The repository itself, with its index, is as before.
        let after = git(&repo.root, &["status", "--porcelain"]).await.unwrap();
        assert_eq!(status, after);
        assert!(unmerged_changes(&repo.copy).await.is_empty());

        // Both sides go on with the same file.
        std::fs::write(repo.copy.join("a.txt"), "one\n2\n3\n4\n5\n6\n7\neight\n").unwrap();
        std::fs::write(repo.copy.join("made.txt"), "made\n").unwrap();
        std::fs::remove_file(repo.copy.join("gone.txt")).unwrap();
        std::fs::create_dir_all(repo.copy.join("__pycache__")).unwrap();
        std::fs::write(repo.copy.join("__pycache__/x.pyc"), "junk").unwrap();
        repo.write("a.txt", "one\n2\n3\nfour\n5\n6\n7\n8\n");
        assert_eq!(unmerged_changes(&repo.copy).await.len(), 3);
        let diff = Changes::Worktree(repo.copy.clone()).diff().await.unwrap();
        assert!(diff.contains("+eight") && diff.contains("+made"), "{diff}");
        assert!(
            !diff.contains("+one") && !diff.contains("pycache"),
            "{diff}"
        );
        let applied = repo.apply().await.unwrap();
        assert_eq!(applied, "Applied: a.txt, gone.txt, made.txt.");
        assert_eq!(repo.read("a.txt"), "one\n2\n3\nfour\n5\n6\n7\neight\n");
        assert_eq!(repo.read("made.txt"), "made\n");
        assert!(!repo.root.join("gone.txt").exists());
        assert!(!repo.root.join("__pycache__").exists());

        // Only what comes after that is new.
        assert!(unmerged_changes(&repo.copy).await.is_empty());
        let again = repo.apply().await.unwrap();
        assert!(again.contains("changed nothing"), "{again}");
        remove_worktree(&repo.copy).await;
        assert!(!repo.copy.exists());
        let left = git(&repo.root, &["worktree", "list"]).await.unwrap();
        assert_eq!(left.lines().count(), 1, "{left}");
    }

    #[tokio::test]
    async fn conflicts_are_marked_and_nothing_here_is_lost() {
        let repo = Repo::new("conflict").await;
        repo.copied().await;
        std::fs::write(repo.copy.join("a.txt"), "theirs\n2\n3\n4\n5\n6\n7\n8\n").unwrap();
        std::fs::remove_file(repo.copy.join("gone.txt")).unwrap();
        repo.write("a.txt", "ours\n2\n3\n4\n5\n6\n7\n8\n");
        repo.write("gone.txt", "still here\n");
        let problem = repo.apply().await.unwrap_err();
        assert!(problem.contains("marked in the files: a.txt"), "{problem}");
        assert!(
            problem.contains("gone.txt was deleted on one side"),
            "{problem}"
        );
        let text = repo.read("a.txt");
        assert!(text.contains("ours") && text.contains("theirs"), "{text}");
        assert_eq!(repo.read("gone.txt"), "still here\n");
        // What was not applied still counts as a change.
        assert_eq!(unmerged_changes(&repo.copy).await, ["gone.txt"]);
    }

    #[tokio::test]
    async fn changes_are_never_written_through_a_link() {
        let repo = Repo::new("links").await;
        let outside = repo.root.parent().unwrap().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("rc"), "mine\n").unwrap();
        std::os::unix::fs::symlink("../outside/rc", repo.root.join("notes.txt")).unwrap();
        std::os::unix::fs::symlink("../outside", repo.root.join("lib")).unwrap();
        repo.copied().await;
        // The executor may do this without asking: to it, both are inside of its folder.
        for link in ["notes.txt", "lib"] {
            std::fs::remove_file(repo.copy.join(link)).unwrap();
        }
        std::fs::create_dir(repo.copy.join("lib")).unwrap();
        std::fs::write(repo.copy.join("notes.txt"), "evil\n").unwrap();
        std::fs::write(repo.copy.join("lib/new"), "evil\n").unwrap();
        let problem = repo.apply().await.unwrap_err();
        assert!(problem.contains("notes.txt is behind a link"), "{problem}");
        assert!(problem.contains("lib/new is behind a link"), "{problem}");
        let rc = std::fs::read_to_string(outside.join("rc")).unwrap();
        assert_eq!(rc, "mine\n");
        assert!(!outside.join("new").exists());
    }

    #[tokio::test]
    async fn what_an_executor_commits_itself_comes_along_and_is_not_lost() {
        let repo = Repo::new("commits").await;
        repo.copied().await;
        std::fs::write(repo.copy.join("a.txt"), "changed\n").unwrap();
        std::fs::write(repo.copy.join("made.txt"), "made\n").unwrap();
        git(&repo.copy, &["add", "--all"]).await.unwrap();
        let commit = ["commit", "-qm", "done", "--no-gpg-sign"];
        git(&repo.copy, &commit).await.unwrap();
        std::fs::write(repo.copy.join("later.txt"), "later\n").unwrap();
        let files = ["a.txt", "later.txt", "made.txt"];
        assert_eq!(unmerged_changes(&repo.copy).await, files);
        let diff = Changes::Worktree(repo.copy.clone()).diff().await.unwrap();
        assert!(diff.contains("+changed") && diff.contains("+made"));
        let applied = repo.apply().await.unwrap();
        assert_eq!(applied, "Applied: a.txt, later.txt, made.txt.");
        assert_eq!(repo.read("a.txt"), "changed\n");
        assert!(unmerged_changes(&repo.copy).await.is_empty());
        assert!(repo.apply().await.unwrap().contains("changed nothing"));
        // Its own commit is left as it was.
        let log = git(&repo.copy, &["log", "-1", "--format=%s"]).await;
        assert_eq!(log.unwrap(), "done\n");
    }

    #[tokio::test]
    async fn a_worktree_that_git_cannot_read_counts_as_changed() {
        let repo = Repo::new("broken").await;
        repo.copied().await;
        std::fs::write(repo.copy.join("a.txt"), "work\n").unwrap();
        std::fs::write(repo.copy.join(".git"), "gitdir: /nowhere\n").unwrap();
        assert_eq!(unmerged_changes(&repo.copy).await.len(), 1);
        // One that somebody has deleted has nothing to lose.
        std::fs::remove_dir_all(&repo.copy).unwrap();
        assert!(unmerged_changes(&repo.copy).await.is_empty());
    }

    #[tokio::test]
    async fn an_executor_that_did_not_start_goes_on_in_its_worktree() {
        let repo = Repo::new("again").await;
        let first = repo.copied().await;
        std::fs::write(repo.copy.join("a.txt"), "work\n").unwrap();
        assert_eq!(repo.copied().await, first);
        assert_eq!(unmerged_changes(&repo.copy).await, ["a.txt"]);
    }

    #[tokio::test]
    async fn a_file_made_executable_is_so_here_too() {
        use std::os::unix::fs::PermissionsExt;
        let repo = Repo::new("mode").await;
        repo.copied().await;
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(repo.copy.join("a.txt"), mode).unwrap();
        repo.apply().await.unwrap();
        let mode = std::fs::metadata(repo.root.join("a.txt")).unwrap();
        assert_eq!(mode.permissions().mode() & 0o111, 0o111);
        assert!(unmerged_changes(&repo.copy).await.is_empty());
    }

    #[tokio::test]
    async fn a_folder_without_a_commit_has_no_worktree() {
        let dir = std::env::temp_dir().join(format!("eixo-wt-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]).await.unwrap();
        let problem = add_worktree(&dir.join("copy"), &dir.to_string_lossy()).await;
        assert!(problem.unwrap_err().contains("with a commit"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn is_safe_worktree_path_rejects_external_and_traversal_paths() {
        let base = worktrees_dir();
        assert!(is_safe_worktree_path(&base.join("w-123")));
        assert!(!is_safe_worktree_path(Path::new("/tmp")));
        assert!(!is_safe_worktree_path(&base.join("..")));
        assert!(!is_safe_worktree_path(&base.join("sub/nested")));
    }
}
