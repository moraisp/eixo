//! Replacing the user's files without ever losing what was in them.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The content of a file, or `None` if there is no such file.
pub fn read_if_exists(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

fn resolve_target_following_links(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    // Follow dangling symlinks so dotfile-managed configs stay symlinks even before their target exists.
    let mut cur = path.to_path_buf();
    for _ in 0..8 {
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => match fs::read_link(&cur) {
                Ok(link) => {
                    cur = if link.is_absolute() {
                        link
                    } else {
                        cur.parent().map_or(link.clone(), |p| p.join(&link))
                    };
                }
                Err(_) => break,
            },
            _ => break,
        }
    }
    cur
}

/// Replaces a file in one step: after a crash it has the old content or the new, never a part.
/// Follows a link to the file (including a dangling link), and keeps its permissions. A new file is private.
pub fn write_atomic(path: &Path, content: &[u8]) -> Result<(), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let target = resolve_target_following_links(path);
    let mode = fs::metadata(&target).map_or(0o600, |m| m.permissions().mode() & 0o777);
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = target.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let mut created = false;
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        created = true;
        // Explicit chmod so process umask never downgrades an existing file's permissions.
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &target)?;
        if let Some(parent) = target.parent() {
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
        Ok::<(), std::io::Error>(())
    })();
    written.map_err(|e| {
        if created {
            let _ = fs::remove_file(&tmp);
        }
        format!("write {}: {e}", path.display())
    })
}

/// Copies a file that cannot be read in full to `<name>.bak`, before it is replaced.
pub fn back_up(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".bak");
    let backup = path.with_file_name(name);
    let _ = fs::copy(path, &backup);
    backup
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writing_follows_links_keeps_permissions_and_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("eixo-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dotfiles")).unwrap();
        let real = dir.join("dotfiles/settings.json");
        let link = dir.join("settings.json");
        write_atomic(&real, b"old").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&real), 0o600);
        fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        write_atomic(&link, b"new").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(mode(&real), 0o644);
        assert_eq!(fs::read_dir(dir.join("dotfiles")).unwrap().count(), 1);

        assert_eq!(read_if_exists(&dir.join("none")), Ok(None));
        assert!(read_if_exists(&dir).is_err());

        // Dangling symlink must remain a symlink and create its target atomically.
        let dangling_real = dir.join("dotfiles/dangling.json");
        let dangling_link = dir.join("dangling.json");
        std::os::unix::fs::symlink(&dangling_real, &dangling_link).unwrap();
        assert!(!dangling_real.exists());
        write_atomic(&dangling_link, b"created").unwrap();
        assert!(fs::symlink_metadata(&dangling_link).unwrap().is_symlink());
        assert_eq!(fs::read(&dangling_real).unwrap(), b"created");

        fs::remove_dir_all(&dir).unwrap();
    }
}
