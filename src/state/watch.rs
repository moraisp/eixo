//! Watches the files that the user customizes eixo with, so that changes apply at once.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use crate::bridge::client::default_config_dir;
use crate::state::settings::Settings;

pub fn plugins_dir() -> PathBuf {
    default_config_dir().join("plugins")
}

/// The folder of the active Omarchy theme, or the one of the theme that `EIXO_THEME` names.
#[cfg(target_os = "linux")]
fn theme_folders() -> Vec<PathBuf> {
    if let Ok(explicit) = std::env::var("EIXO_THEME") {
        let explicit = explicit.trim();
        if explicit.eq_ignore_ascii_case("ansi") || explicit.eq_ignore_ascii_case("terminal") {
            return Vec::new();
        }
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => vec![parent.to_path_buf()],
                _ => vec![PathBuf::from(".")],
            };
        }
    }
    let Some(current) = crate::ui::theme::omarchy_state_current_dir() else {
        return Vec::new();
    };
    let mut folders = vec![current.join("theme"), current.clone()];
    // Stop at the `omarchy` directory itself so non-Omarchy systems never watch
    // `$HOME/.local/state`, `$HOME`, or `/`.
    let parent = current.parent().filter(|p| p.ends_with("omarchy"));
    folders.extend(parent.map(Path::to_path_buf));
    folders
}

/// Walks subdirectories of `root` up to `max_depth` levels deep.
fn collect_subdirs(root: &Path, max_depth: usize, out: &mut Vec<PathBuf>) {
    if max_depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && !out.contains(&path) {
            out.push(path.clone());
            collect_subdirs(&path, max_depth - 1, out);
        }
    }
}

/// If `path` is a symlink, adds its canonicalized target's parent dir so atomic dotfile edits wake us.
fn push_symlink_target_parent(path: &Path, out: &mut Vec<PathBuf>) {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        if let Ok(canon) = std::fs::canonicalize(path) {
            if let Some(parent) = canon.parent() {
                let p = parent.to_path_buf();
                if p.is_dir() && !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
}

/// Our own folder, and those in it that hold themes and plugins.
fn config_folders() -> Vec<PathBuf> {
    let cfg = default_config_dir();
    let themes = crate::ui::theme::themes_dir();
    let plugins = plugins_dir();
    let mut folders = vec![cfg.clone(), themes.clone(), plugins.clone()];
    // If `~/.config/eixo` does not exist yet at startup, watch its direct parent (e.g. `~/.config`,
    // never `$HOME` or `/`) so creating it later arms the inner watches.
    if !cfg.is_dir() {
        let home = dirs::home_dir();
        if let Some(parent) = cfg.parent() {
            if parent.is_dir() && parent.parent().is_some() && home.as_deref() != Some(parent) {
                folders.push(parent.to_path_buf());
            }
        }
    }
    collect_subdirs(&plugins, 4, &mut folders);
    push_symlink_target_parent(&Settings::config_path(), &mut folders);
    for dir in [&themes, &plugins] {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                push_symlink_target_parent(&entry.path(), &mut folders);
            }
        }
    }
    folders
}

fn hash_file(path: &Path, hasher: &mut DefaultHasher) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.is_file() {
        path.hash(hasher);
        meta.len().hash(hasher);
        meta.modified().ok().hash(hasher);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            meta.ino().hash(hasher);
            meta.ctime_nsec().hash(hasher);
        }
    }
}

/// Stands for the settings file as it is now.
pub fn settings_stamp() -> u64 {
    let mut hasher = DefaultHasher::new();
    hash_file(&Settings::config_path(), &mut hasher);
    hasher.finish()
}

/// Stands for the code of all plugins as it is now. Other files in the folder may be their data.
pub fn plugins_stamp() -> u64 {
    let mut files: Vec<PathBuf> = config_folders()
        .into_iter()
        .filter(|folder| folder.starts_with(plugins_dir()))
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "lua"))
        .collect();
    files.sort();
    let mut hasher = DefaultHasher::new();
    for file in files {
        hash_file(&file, &mut hasher);
    }
    hasher.finish()
}

#[cfg(target_os = "linux")]
mod watcher {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    use std::path::PathBuf;
    use std::time::Duration;

    use tokio::io::unix::AsyncFd;
    use tokio::io::Interest;

    /// Wakes when a file changes that decides how eixo looks or behaves.
    pub struct ConfigWatcher {
        inner: Option<AsyncFd<OwnedFd>>,
        watch_fds: Vec<libc::c_int>,
        /// Folders to watch. They can come and go, so they are asked for again after each change.
        folders: Box<dyn Fn() -> Vec<PathBuf>>,
        coalesce_until: Option<tokio::time::Instant>,
    }

    impl ConfigWatcher {
        pub fn new() -> Self {
            Self::on(|| {
                super::theme_folders()
                    .into_iter()
                    .chain(super::config_folders())
                    .collect()
            })
        }

        #[cfg(test)]
        pub(crate) fn for_dirs(folders: Vec<PathBuf>) -> Self {
            Self::on(move || folders.clone())
        }

        fn on(folders: impl Fn() -> Vec<PathBuf> + 'static) -> Self {
            let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            let inner = if fd >= 0 {
                // SAFETY: `fd` is a fresh, non-blocking, exclusively owned inotify descriptor.
                unsafe {
                    let owned = OwnedFd::from_raw_fd(fd);
                    AsyncFd::register_with_interest(owned, Interest::READABLE).ok()
                }
            } else {
                None
            };
            let mut w = Self {
                inner,
                watch_fds: Vec::new(),
                folders: Box::new(folders),
                coalesce_until: None,
            };
            w.arm_watches();
            w
        }

        fn arm_watches(&mut self) {
            let Some(ref inner) = self.inner else {
                return;
            };
            let fd = inner.as_raw_fd();
            let mask = libc::IN_CREATE
                | libc::IN_MOVED_TO
                | libc::IN_CLOSE_WRITE
                | libc::IN_ATTRIB
                | libc::IN_DELETE
                | libc::IN_MOVED_FROM
                | libc::IN_DELETE_SELF
                | libc::IN_MOVE_SELF;
            let mut new_wds = Vec::new();
            let mut seen = Vec::new();
            for dir in (self.folders)() {
                if !dir.is_dir() || seen.contains(&dir) {
                    continue;
                }
                if let Ok(cpath) = CString::new(dir.as_os_str().as_bytes()) {
                    // Add/refresh before removing stale watches: Linux keeps the existing wd
                    // for an unchanged inode without emitting IN_IGNORED.
                    let wd = unsafe { libc::inotify_add_watch(fd, cpath.as_ptr(), mask) };
                    if wd >= 0 {
                        if !new_wds.contains(&wd) {
                            new_wds.push(wd);
                        }
                        seen.push(dir);
                    }
                }
            }
            for old_wd in self.watch_fds.drain(..) {
                if !new_wds.contains(&old_wd) {
                    unsafe {
                        libc::inotify_rm_watch(fd, old_wd);
                    }
                }
            }
            self.watch_fds = new_wds;
        }

        fn drain_non_ignored(fd: libc::c_int) -> (bool, bool) {
            let mut buf = [0u8; 4096];
            let mut got_real = false;
            let mut would_block = false;
            let hdr_len = std::mem::size_of::<libc::inotify_event>();
            loop {
                let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
                if n > 0 {
                    let bytes = n as usize;
                    let mut offset = 0usize;
                    while bytes.saturating_sub(offset) >= hdr_len {
                        let ev = unsafe {
                            std::ptr::read_unaligned(
                                buf.as_ptr().add(offset) as *const libc::inotify_event
                            )
                        };
                        if (ev.mask & !libc::IN_IGNORED) != 0 {
                            got_real = true;
                        }
                        let step = hdr_len.saturating_add(ev.len as usize);
                        if step == 0 {
                            break;
                        }
                        offset = offset.saturating_add(step);
                    }
                    continue;
                }
                if n == 0 {
                    break;
                }
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    would_block = true;
                }
                break;
            }
            (got_real, would_block)
        }

        pub async fn changed(&mut self) {
            let Some(ref inner) = self.inner else {
                std::future::pending::<()>().await;
                return;
            };
            if let Some(deadline) = self.coalesce_until {
                tokio::time::sleep_until(deadline).await;
                self.coalesce_until = None;
                let _ = Self::drain_non_ignored(inner.as_raw_fd());
                self.arm_watches();
                return;
            }
            loop {
                let Ok(mut guard) = inner.readable().await else {
                    std::future::pending::<()>().await;
                    return;
                };
                let fd = inner.as_raw_fd();
                let (got_event, would_block) = Self::drain_non_ignored(fd);
                if would_block || !got_event {
                    guard.clear_ready();
                }
                if got_event {
                    // Persist the coalesce deadline on self so `tokio::select!` cancellation
                    // mid-sleep never drops a drained event or skips `arm_watches()`.
                    let deadline = tokio::time::Instant::now() + Duration::from_millis(25);
                    self.coalesce_until = Some(deadline);
                    drop(guard);
                    tokio::time::sleep_until(deadline).await;
                    self.coalesce_until = None;
                    let _ = Self::drain_non_ignored(fd);
                    self.arm_watches();
                    return;
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod watcher {
    use std::hash::{Hash, Hasher};

    /// Wakes when a file changes that decides how eixo looks or behaves.
    pub struct ConfigWatcher {
        stamp: u64,
    }

    fn stamp() -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (super::settings_stamp(), super::plugins_stamp()).hash(&mut hasher);
        let themes = std::fs::read_dir(crate::ui::theme::themes_dir());
        for entry in themes.into_iter().flatten().flatten() {
            super::hash_file(&entry.path(), &mut hasher);
        }
        hasher.finish()
    }

    impl ConfigWatcher {
        pub fn new() -> Self {
            Self { stamp: stamp() }
        }

        pub async fn changed(&mut self) {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let now = stamp();
                if now != self.stamp {
                    self.stamp = now;
                    return;
                }
            }
        }
    }
}

pub use watcher::ConfigWatcher;

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::ConfigWatcher;

    #[tokio::test]
    async fn the_watcher_fires_once_without_in_ignored_spin() {
        let dir = std::env::temp_dir().join(format!("eixo_theme_watch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut watcher = ConfigWatcher::for_dirs(vec![dir.clone()]);

        std::fs::write(dir.join("colors.toml"), "background = \"#000000\"\n").unwrap();
        let first =
            tokio::time::timeout(std::time::Duration::from_millis(500), watcher.changed()).await;
        assert!(first.is_ok(), "watcher should wake on theme file write");

        // Second wait with no further filesystem changes must time out (no IN_IGNORED spin loop).
        let second =
            tokio::time::timeout(std::time::Duration::from_millis(120), watcher.changed()).await;
        assert!(
            second.is_err(),
            "watcher must not re-fire spuriously after arm_watches"
        );

        // Cancellation safety: cancelling `changed()` during the 25ms coalesce window must
        // preserve `coalesce_until` so the next call completes instead of dropping the event.
        std::fs::write(dir.join("colors.toml"), "background = \"#111111\"\n").unwrap();
        let cancelled =
            tokio::time::timeout(std::time::Duration::from_millis(5), watcher.changed()).await;
        assert!(cancelled.is_err(), "expected cancellation mid-coalesce");
        let resumed =
            tokio::time::timeout(std::time::Duration::from_millis(150), watcher.changed()).await;
        assert!(
            resumed.is_ok(),
            "cancelled coalesce must still deliver the event"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
