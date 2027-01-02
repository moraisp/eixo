use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, Mutex};

use crate::bridge::protocol::{BridgeEvent, InboundFrame, RpcRequest};
use crate::state::requests::{wipe, wipe_secret};

#[derive(Clone)]
pub struct BridgeClient {
    socket_path: PathBuf,
    writer: Arc<Mutex<Option<(u64, tokio::net::unix::OwnedWriteHalf)>>>,
    conn_gen: Arc<AtomicU64>,
    pending: Arc<Mutex<HashMap<u64, (u64, oneshot::Sender<Result<Value, String>>)>>>,
    events_tx: Arc<std::sync::Mutex<Option<mpsc::UnboundedSender<BridgeEvent>>>>,
    next_id: Arc<AtomicU64>,
    connect_lock: Arc<Mutex<()>>,
}

pub fn default_socket_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("EIXO_SOCKET") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            #[cfg(unix)]
            let uid = unsafe { libc::geteuid() };
            #[cfg(not(unix))]
            let uid = 0u32;
            private_dir(PathBuf::from(format!("/tmp/eixo-{uid}"))).unwrap_or_else(default_data_dir)
        });
    runtime_dir.join("eixo.sock")
}

/// The folder, made if need be, unless it is someone else's. In `/tmp` anyone may have made it first,
/// and whoever owns it can put their own socket in place of ours.
fn private_dir(dir: PathBuf) -> Option<PathBuf> {
    let _ = fs::create_dir_all(&dir);
    let meta = fs::symlink_metadata(&dir).ok()?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).ok()?;
    Some(dir)
}

/// Where eixo keeps its own files. The daemon honours the same variables.
fn app_dir(env_key: &str, xdg_dir: Option<PathBuf>, home_fallback: &str) -> PathBuf {
    if cfg!(test) {
        // Unit tests must never touch the user's files.
        return Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/unit-tests")
            .join(std::process::id().to_string())
            .join(env_key);
    }
    if let Some(explicit) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
        return PathBuf::from(explicit);
    }
    xdg_dir
        .or_else(|| dirs::home_dir().map(|home| home.join(home_fallback)))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("eixo")
}

pub fn default_data_dir() -> PathBuf {
    app_dir("EIXO_DATA_DIR", dirs::data_local_dir(), ".local/share")
}

pub fn default_cache_dir() -> PathBuf {
    app_dir("EIXO_CACHE_DIR", dirs::cache_dir(), ".cache")
}

pub fn default_config_dir() -> PathBuf {
    app_dir("EIXO_CONFIG_DIR", dirs::config_dir(), ".config")
}

fn find_daemon_script() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("EIXO_BRIDGE_ENTRY") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Ok(p);
        }
    }
    // Never the current folder: it may be someone else's repository, with a `daemon.ts` of its own.
    if let Some(exe) = crate::hot_reload::resolve_self_exe() {
        // The binary is usually started through a link in ~/.local/bin.
        let exe = exe.canonicalize().unwrap_or(exe);
        let mut cur = exe.parent();
        for _ in 0..5 {
            if let Some(dir) = cur {
                let candidate = dir.join("bridge/src/daemon.ts");
                if candidate.is_file() {
                    return Ok(candidate);
                }
                cur = dir.parent();
            }
        }
    }
    let manifest_candidate = Path::new(env!("CARGO_MANIFEST_DIR")).join("bridge/src/daemon.ts");
    if manifest_candidate.is_file() {
        return Ok(manifest_candidate);
    }
    Err(
        "eixo runs from its source folder, and bridge/src/daemon.ts is not there. \
         Run scripts/install.sh in that folder again, or set EIXO_BRIDGE_ENTRY to the file."
            .into(),
    )
}

/// The folder of the bridge, with its `node_modules`.
pub fn bridge_dir() -> Option<PathBuf> {
    let script = find_daemon_script().ok()?;
    Some(script.parent()?.parent()?.to_path_buf())
}

const MIN_NODE_MAJOR: u32 = 26;

#[derive(Debug, Clone)]
struct VersionDirSpec {
    root: PathBuf,
    bin_rel: &'static str,
    entry_prefix: &'static str,
}

#[derive(Debug, Clone)]
struct NodeSearchConfig {
    explicit: Option<PathBuf>,
    path_dirs: Vec<PathBuf>,
    system_bins: Vec<PathBuf>,
    version_dirs: Vec<VersionDirSpec>,
}

impl NodeSearchConfig {
    fn from_env() -> Self {
        let env_path = |key: &str| {
            std::env::var_os(key)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let explicit = env_path("EIXO_NODE").and_then(|p| {
            let trimmed = p.to_string_lossy().trim().to_string();
            if trimmed.is_empty() {
                return None;
            }
            let pb = PathBuf::from(&trimmed);
            // Resolve explicit relative paths (e.g. `./bin/node`) against caller CWD before
            // probing or spawning from `bridge_dir`.
            if !pb.is_absolute() && pb.components().count() > 1 {
                if let Ok(cwd) = std::env::current_dir() {
                    return Some(cwd.join(pb));
                }
            }
            Some(pb)
        });
        let path_dirs = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        let home = dirs::home_dir();

        let mut system_bins = vec![
            PathBuf::from("/opt/homebrew/bin/node"),
            PathBuf::from("/usr/local/bin/node"),
            PathBuf::from("/home/linuxbrew/.linuxbrew/bin/node"),
            PathBuf::from("/usr/bin/node"),
        ];
        if let Some(ref home) = home {
            system_bins.push(home.join(".local/bin/node"));
        }

        let mut version_dirs = Vec::new();
        let push_ver_dir = |out: &mut Vec<VersionDirSpec>, root: PathBuf, bin_rel: &'static str| {
            out.push(VersionDirSpec {
                root,
                bin_rel,
                entry_prefix: "",
            });
        };

        // mise
        if let Some(dir) = env_path("MISE_DATA_DIR") {
            push_ver_dir(&mut version_dirs, dir.join("installs/node"), "bin/node");
        }
        if let Some(xdg) = env_path("XDG_DATA_HOME") {
            push_ver_dir(
                &mut version_dirs,
                xdg.join("mise/installs/node"),
                "bin/node",
            );
        }
        if let Some(ref home) = home {
            push_ver_dir(
                &mut version_dirs,
                home.join(".local/share/mise/installs/node"),
                "bin/node",
            );
        }

        // nvm
        if let Some(dir) = env_path("NVM_DIR") {
            push_ver_dir(&mut version_dirs, dir.join("versions/node"), "bin/node");
        }
        if let Some(xdg) = env_path("XDG_CONFIG_HOME") {
            push_ver_dir(&mut version_dirs, xdg.join("nvm/versions/node"), "bin/node");
        }
        if let Some(ref home) = home {
            push_ver_dir(
                &mut version_dirs,
                home.join(".nvm/versions/node"),
                "bin/node",
            );
        }

        // fnm
        if let Some(dir) = env_path("FNM_DIR") {
            push_ver_dir(
                &mut version_dirs,
                dir.join("node-versions"),
                "installation/bin/node",
            );
        }
        if let Some(xdg) = env_path("XDG_DATA_HOME") {
            push_ver_dir(
                &mut version_dirs,
                xdg.join("fnm/node-versions"),
                "installation/bin/node",
            );
        }
        if let Some(ref home) = home {
            push_ver_dir(
                &mut version_dirs,
                home.join(".local/share/fnm/node-versions"),
                "installation/bin/node",
            );
            push_ver_dir(
                &mut version_dirs,
                home.join("Library/Application Support/fnm/node-versions"),
                "installation/bin/node",
            );
            push_ver_dir(
                &mut version_dirs,
                home.join(".fnm/node-versions"),
                "installation/bin/node",
            );
        }

        // asdf
        if let Some(dir) = env_path("ASDF_DATA_DIR") {
            push_ver_dir(&mut version_dirs, dir.join("installs/nodejs"), "bin/node");
        }
        if let Some(ref home) = home {
            push_ver_dir(
                &mut version_dirs,
                home.join(".asdf/installs/nodejs"),
                "bin/node",
            );
        }

        // volta
        if let Some(dir) = env_path("VOLTA_HOME") {
            push_ver_dir(&mut version_dirs, dir.join("tools/image/node"), "bin/node");
        }
        if let Some(ref home) = home {
            push_ver_dir(
                &mut version_dirs,
                home.join(".volta/tools/image/node"),
                "bin/node",
            );
        }

        // nodenv
        if let Some(dir) = env_path("NODENV_ROOT") {
            push_ver_dir(&mut version_dirs, dir.join("versions"), "bin/node");
        }
        if let Some(ref home) = home {
            push_ver_dir(&mut version_dirs, home.join(".nodenv/versions"), "bin/node");
        }

        // n
        if let Some(dir) = env_path("N_PREFIX") {
            push_ver_dir(&mut version_dirs, dir.join("n/versions/node"), "bin/node");
        }
        push_ver_dir(
            &mut version_dirs,
            PathBuf::from("/usr/local/n/versions/node"),
            "bin/node",
        );
        if let Some(ref home) = home {
            push_ver_dir(
                &mut version_dirs,
                home.join("n/n/versions/node"),
                "bin/node",
            );
        }

        // proto
        if let Some(dir) = env_path("PROTO_HOME") {
            push_ver_dir(&mut version_dirs, dir.join("tools/node"), "bin/node");
        }
        if let Some(ref home) = home {
            push_ver_dir(
                &mut version_dirs,
                home.join(".proto/tools/node"),
                "bin/node",
            );
        }

        // Homebrew versioned kegs (e.g. /opt/homebrew/opt/node@26/bin/node)
        for opt_root in [
            "/opt/homebrew/opt",
            "/usr/local/opt",
            "/home/linuxbrew/.linuxbrew/opt",
        ] {
            version_dirs.push(VersionDirSpec {
                root: PathBuf::from(opt_root),
                bin_rel: "bin/node",
                entry_prefix: "node@",
            });
        }

        Self {
            explicit,
            path_dirs,
            system_bins,
            version_dirs,
        }
    }
}

fn parse_leading_u32(s: &str) -> Option<u32> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

fn parse_node_version(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let mut parts = rest.split('.');
    let major = parse_leading_u32(parts.next()?)?;
    let minor = match parts.next() {
        Some(p) => parse_leading_u32(p)?,
        None => 0,
    };
    let patch = match parts.next() {
        Some(p) => parse_leading_u32(p)?,
        None => 0,
    };
    Some((major, minor, patch))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn probe_node_version(node: &Path, bridge_dir: Option<&Path>) -> Option<String> {
    use std::io::Read;
    let mut cmd = std::process::Command::new(node);
    cmd.arg("--version")
        .env("MISE_NOT_FOUND_AUTO_INSTALL", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(dir) = bridge_dir.filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
    }
    let mut child = cmd.spawn().ok()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let mut stdout = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut stdout);
    }
    let version = stdout.trim().to_string();
    (!version.is_empty()).then_some(version)
}

fn canonical_dedup_key(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn resolve_node_with_config(
    bridge_dir: Option<&Path>,
    cfg: &NodeSearchConfig,
) -> Result<PathBuf, String> {
    let need = format!("eixo needs Node.js {MIN_NODE_MAJOR} or newer (https://nodejs.org)");
    if let Some(explicit) = cfg.explicit.as_deref() {
        let Some(version) = probe_node_version(explicit, bridge_dir) else {
            return Err(format!(
                "{need}, and EIXO_NODE ({}) could not be run.",
                explicit.display()
            ));
        };
        if parse_node_version(&version).is_some_and(|(m, _, _)| m >= MIN_NODE_MAJOR) {
            return Ok(explicit.to_path_buf());
        }
        return Err(format!(
            "{need}, and EIXO_NODE ({}) is {version}.",
            explicit.display()
        ));
    }

    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut first_path_version: Option<String> = None;
    let mut first_fallback_version: Option<String> = None;

    // 1. Walk every `node` on PATH, probing from `bridge_dir` so directory-sensitive shims
    // (mise, asdf, volta) do not pick up an unrelated project's pinned older Node version.
    for dir in &cfg.path_dirs {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join("node");
        if !is_executable_file(&candidate) {
            continue;
        }
        if !seen.insert(canonical_dedup_key(&candidate)) {
            continue;
        }
        if let Some(version) = probe_node_version(&candidate, bridge_dir) {
            if let Some((major, _, _)) = parse_node_version(&version) {
                if major >= MIN_NODE_MAJOR {
                    return Ok(candidate);
                }
                if first_path_version.is_none() {
                    first_path_version = Some(version);
                }
            }
        }
    }

    // 2. Standard system and Homebrew locations (covers stripped GUI/reboot PATHs).
    for candidate in &cfg.system_bins {
        if !is_executable_file(candidate) {
            continue;
        }
        if !seen.insert(canonical_dedup_key(candidate)) {
            continue;
        }
        if let Some(version) = probe_node_version(candidate, bridge_dir) {
            if let Some((major, _, _)) = parse_node_version(&version) {
                if major >= MIN_NODE_MAJOR {
                    return Ok(candidate.clone());
                }
                if first_fallback_version.is_none() {
                    first_fallback_version = Some(version);
                }
            }
        }
    }

    // 3. Version-manager install directories and versioned Homebrew kegs, newest >= 26 first.
    let mut seen_roots: HashSet<PathBuf> = HashSet::new();
    let mut discovered: Vec<((u32, u32, u32), PathBuf)> = Vec::new();
    for spec in &cfg.version_dirs {
        if !spec.root.is_dir() {
            continue;
        }
        let root_key = canonical_dedup_key(&spec.root);
        if !seen_roots.insert(root_key) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&spec.root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let Some(ver_str) = name_str.strip_prefix(spec.entry_prefix) else {
                continue;
            };
            let Some(ver) = parse_node_version(ver_str) else {
                continue;
            };
            if ver.0 < MIN_NODE_MAJOR {
                continue;
            }
            let candidate = entry.path().join(spec.bin_rel);
            if is_executable_file(&candidate) {
                discovered.push((ver, candidate));
            }
        }
    }
    discovered.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, candidate) in discovered {
        if !seen.insert(canonical_dedup_key(&candidate)) {
            continue;
        }
        if let Some(version) = probe_node_version(&candidate, bridge_dir) {
            if parse_node_version(&version).is_some_and(|(m, _, _)| m >= MIN_NODE_MAJOR) {
                return Ok(candidate);
            }
        }
    }

    if let Some(version) = first_path_version {
        return Err(format!(
            "{need}, and `node` on the PATH is {version}. \
             Set EIXO_NODE if Node.js {MIN_NODE_MAJOR}+ is installed elsewhere."
        ));
    }
    if let Some(version) = first_fallback_version {
        return Err(format!(
            "{need}, and there is no `node` on the PATH (found {version}). \
             Set EIXO_NODE if Node.js {MIN_NODE_MAJOR}+ is installed elsewhere."
        ));
    }
    Err(format!(
        "{need}, and there is no `node` on the PATH. \
         Set EIXO_NODE if Node.js {MIN_NODE_MAJOR}+ is installed elsewhere."
    ))
}

/// Finds a Node.js binary suitable for the bridge, tolerating project-local older versions on PATH.
pub fn resolve_node_in_dir(bridge_dir: Option<&Path>) -> Result<PathBuf, String> {
    resolve_node_with_config(bridge_dir, &NodeSearchConfig::from_env())
}

fn missing_provider_layer(daemon_script: &Path) -> Option<String> {
    let bridge = daemon_script.parent()?.parent()?;
    if !bridge.join("node_modules/effect/package.json").is_file() {
        let root = bridge.parent()?;
        return Some(format!(
            "The provider layer is not installed. Run {}/scripts/upstream.sh",
            root.display()
        ));
    }
    None
}

/// Why the daemon could not start, before we wait for one that never comes. `node_version` is what
/// `node --version` printed.
#[cfg(test)]
fn missing_for_daemon(node_version: Option<&str>, daemon_script: &Path) -> Option<String> {
    let need = format!("eixo needs Node.js {MIN_NODE_MAJOR} or newer (https://nodejs.org)");
    let Some(version) = node_version.map(str::trim) else {
        return Some(format!("{need}, and there is no `node` on the PATH."));
    };
    if parse_node_version(version).is_some_and(|(m, _, _)| m < MIN_NODE_MAJOR) {
        return Some(format!("{need}, and `node` on the PATH is {version}."));
    }
    missing_provider_layer(daemon_script)
}

enum SpawnLockOutcome {
    /// Locked until the file is dropped.
    Acquired(fs::File),
    SocketReady(UnixStream),
}

async fn acquire_spawn_lock(sock: &Path) -> Result<SpawnLockOutcome, String> {
    let lock_path = PathBuf::from(format!("{}.lock", sock.display()));
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create lock dir: {e}"))?;
    }
    // The system drops the lock with its process, so a launcher that was killed holds up nobody. The file stays.
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
        .map_err(|e| format!("open spawn lock {}: {e}", lock_path.display()))?;
    // Cold boot (e.g. many herdr-core kept terminals resuming simultaneously after reboot)
    // can take >5s for the first process to start Node + bind the bridge socket. Wait up to
    // 20s and short-circuit immediately as soon as the daemon socket becomes connectable.
    for _ in 0..400 {
        match file.try_lock() {
            Ok(()) => return Ok(SpawnLockOutcome::Acquired(file)),
            Err(fs::TryLockError::WouldBlock) => {}
            Err(fs::TryLockError::Error(e)) => return Err(format!("acquire spawn lock: {e}")),
        }
        if verify_socket_owner_path(sock).is_ok() {
            if let Ok(stream) = UnixStream::connect(sock).await {
                if verify_stream_peer_uid(&stream).is_ok() {
                    return Ok(SpawnLockOutcome::SocketReady(stream));
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!(
        "timed out waiting for spawn lock {}",
        lock_path.display()
    ))
}

/// A daemon that was started and does not answer yet.
struct StartedDaemon {
    pid: Option<libc::pid_t>,
    log_path: PathBuf,
    /// Where its own lines start in the log.
    log_start: u64,
}

impl StartedDaemon {
    fn is_gone(&self) -> bool {
        self.pid
            .is_some_and(|pid| unsafe { libc::kill(pid, 0) } != 0)
    }

    fn log_tail(&self) -> String {
        use std::io::{Read, Seek, SeekFrom};
        const MAX_LOG_TAIL_BYTES: u64 = 64 * 1024;
        let mut bytes = Vec::new();
        if let Ok(mut file) = fs::File::open(&self.log_path) {
            let len = file.metadata().map(|m| m.len()).unwrap_or(0);
            let start = self.log_start.max(len.saturating_sub(MAX_LOG_TAIL_BYTES));
            let _ = file.seek(SeekFrom::Start(start));
            let _ = file.take(MAX_LOG_TAIL_BYTES).read_to_end(&mut bytes);
        }
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(15)..].join("\n")
    }
}

fn verify_stream_peer_uid(stream: &UnixStream) -> Result<(), String> {
    #[cfg(unix)]
    {
        let cred = stream
            .peer_cred()
            .map_err(|e| format!("read daemon socket peer credentials: {e}"))?;
        let euid = unsafe { libc::geteuid() };
        if cred.uid() != euid {
            return Err(format!(
                "Refusing daemon socket owned by peer uid {} (expected {euid})",
                cred.uid()
            ));
        }
    }
    Ok(())
}

fn verify_socket_owner_path(socket_path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    if let Ok(meta) = fs::symlink_metadata(socket_path) {
        let euid = unsafe { libc::geteuid() };
        if meta.uid() != euid {
            return Err(format!(
                "Refusing to connect to socket {} owned by uid {} (expected {euid})",
                socket_path.display(),
                meta.uid()
            ));
        }
    }
    Ok(())
}

fn spawn_daemon(socket_path: &Path) -> Result<StartedDaemon, String> {
    if cfg!(test) {
        return Err("unit tests must not start a daemon".into());
    }
    let daemon_script = find_daemon_script()?;
    let bridge_dir = daemon_script.parent().and_then(|p| p.parent());
    let node_bin = resolve_node_in_dir(bridge_dir)?;
    if let Some(missing) = missing_provider_layer(&daemon_script) {
        return Err(missing);
    }
    let data_dir = default_data_dir();
    let config_dir = default_config_dir();
    let cache_root = default_cache_dir();
    let logs_dir = data_dir.join("logs");
    let cache_dir = cache_root.join("compile-cache");
    fs::create_dir_all(&logs_dir).map_err(|e| format!("create logs dir: {e}"))?;
    let _ = fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700));
    let _ = fs::set_permissions(&logs_dir, fs::Permissions::from_mode(0o700));
    fs::create_dir_all(&cache_dir).map_err(|e| format!("create compile cache dir: {e}"))?;
    let _ = fs::set_permissions(&cache_dir, fs::Permissions::from_mode(0o700));
    let log_path = logs_dir.join("daemon.log");
    const MAX_DAEMON_LOG_BYTES: u64 = 5 * 1024 * 1024;
    if let Ok(meta) = fs::metadata(&log_path) {
        if meta.len() > MAX_DAEMON_LOG_BYTES {
            let rotated = logs_dir.join("daemon.log.1");
            let _ = fs::remove_file(&rotated);
            let _ = fs::rename(&log_path, &rotated);
        }
    }
    let log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&log_path)
        .map_err(|e| format!("open daemon log {}: {e}", log_path.display()))?;
    let _ = fs::set_permissions(&log_path, fs::Permissions::from_mode(0o600));
    let log_start = log_file.metadata().map(|meta| meta.len()).unwrap_or(0);

    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "\"$@\" >&2 & echo $!", "_"])
        .arg(&node_bin)
        .args([
            "--max-old-space-size=256",
            // Node would let the heap of new objects grow to several times this: 50 MB more, and no faster.
            "--max-semi-space-size=8",
        ])
        .arg(&daemon_script)
        .env("EIXO_SOCKET", socket_path)
        .env("EIXO_DATA_DIR", &data_dir)
        .env("EIXO_CONFIG_DIR", &config_dir)
        .env("EIXO_CACHE_DIR", &cache_root)
        .env("NODE_COMPILE_CACHE", &cache_dir)
        .env_remove("OSC7577_TOKEN")
        .env_remove("HC_TERMINAL_ID")
        .env_remove("HERDR_TERMINAL_ID")
        .env_remove("HERDR_SESSION_ID")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log_file));
    if let Some(dir) = bridge_dir.filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
    }

    // Detach daemon via setsid + a background job so sh exits immediately and node
    // is reparented away from this pane's Herdr process ancestry. sh only tells us its PID.
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let out = cmd
        .output()
        .map_err(|e| format!("spawn node daemon ({}): {e}", daemon_script.display()))?;
    Ok(StartedDaemon {
        pid: String::from_utf8_lossy(&out.stdout).trim().parse().ok(),
        log_path,
        log_start,
    })
}

impl BridgeClient {
    pub fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            writer: Arc::new(Mutex::new(None)),
            conn_gen: Arc::new(AtomicU64::new(0)),
            pending: Arc::new(Mutex::new(HashMap::new())),
            events_tx: Arc::new(std::sync::Mutex::new(None)),
            next_id: Arc::new(AtomicU64::new(1)),
            connect_lock: Arc::new(Mutex::new(())),
        }
    }

    /// The daemon's events from now on, for one listener. None are dropped if it falls behind.
    pub fn events(&self) -> mpsc::UnboundedReceiver<BridgeEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.events_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        rx
    }

    fn verify_socket_owner(&self) -> Result<(), String> {
        verify_socket_owner_path(&self.socket_path)
    }

    /// Connects to a daemon that runs already.
    pub async fn connect(&self) -> Result<(), String> {
        let _guard = self.connect_lock.lock().await;
        if self.writer.lock().await.is_some() {
            return Ok(());
        }
        self.verify_socket_owner()?;
        let stream = UnixStream::connect(&self.socket_path)
            .await
            .map_err(|e| e.to_string())?;
        verify_stream_peer_uid(&stream)?;
        self.attach_stream(stream).await;
        Ok(())
    }

    pub async fn connect_or_spawn(&self) -> Result<(), String> {
        let _guard = self.connect_lock.lock().await;
        if self.writer.lock().await.is_some() {
            return Ok(());
        }

        self.verify_socket_owner()?;
        if let Ok(stream) = UnixStream::connect(&self.socket_path).await {
            verify_stream_peer_uid(&stream)?;
            self.attach_stream(stream).await;
            return Ok(());
        }

        let _lock = match acquire_spawn_lock(&self.socket_path).await? {
            SpawnLockOutcome::Acquired(guard) => guard,
            SpawnLockOutcome::SocketReady(stream) => {
                self.attach_stream(stream).await;
                return Ok(());
            }
        };
        self.verify_socket_owner()?;
        // Double-check after acquiring the lock so simultaneous panes share one daemon.
        if let Ok(stream) = UnixStream::connect(&self.socket_path).await {
            verify_stream_peer_uid(&stream)?;
            self.attach_stream(stream).await;
            return Ok(());
        }

        let daemon = spawn_daemon(&self.socket_path)?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            // Asked before the connect: it also ends when another daemon has the socket by now.
            let gone = daemon.is_gone();
            self.verify_socket_owner()?;
            if let Ok(stream) = UnixStream::connect(&self.socket_path).await {
                verify_stream_peer_uid(&stream)?;
                self.attach_stream(stream).await;
                return Ok(());
            }
            if gone || tokio::time::Instant::now() >= deadline {
                let what = if gone {
                    "stopped as soon as it started"
                } else {
                    "does not answer"
                };
                return Err(format!("The eixo daemon {what}.\n{}", daemon.log_tail()));
            }
            // Asking costs microseconds, and the user waits for the answer.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn attach_stream(&self, stream: UnixStream) {
        let (read_half, write_half) = stream.into_split();
        let gen = self.conn_gen.fetch_add(1, Ordering::Relaxed) + 1;
        *self.writer.lock().await = Some((gen, write_half));

        let pending = self.pending.clone();
        let events_tx = self.events_tx.clone();
        let emit = move |event| {
            if let Some(tx) = events_tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                let _ = tx.send(event);
            }
        };
        let writer = self.writer.clone();

        tokio::spawn(async move {
            let mut lines = BufReader::new(read_half).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<InboundFrame>(&line) {
                    Ok(InboundFrame::Response(resp)) => {
                        let tx = pending.lock().await.remove(&resp.id).map(|(_, tx)| tx);
                        if let Some(tx) = tx {
                            let res = match resp.error {
                                Some(err) => Err(err.to_string()),
                                None => Ok(resp.result.unwrap_or(Value::Null)),
                            };
                            let _ = tx.send(res);
                        }
                    }
                    Ok(InboundFrame::Event(ev)) => {
                        emit(ev);
                    }
                    Err(e) => {
                        emit(BridgeEvent {
                            event: "bridge.protocol_error".into(),
                            session_id: None,
                            payload: serde_json::json!({ "error": e.to_string(), "line": line.chars().take(240).collect::<String>() }),
                        });
                    }
                }
            }
            let mut wguard = writer.lock().await;
            let disconnected = if wguard.as_ref().is_some_and(|(g, _)| *g == gen) {
                *wguard = None;
                true
            } else {
                false
            };
            // Drain only RPCs that were sent on this connection generation while still holding
            // `wguard` (or checking `g == gen`), so a concurrent reconnect's live calls are never failed.
            let mut failed = Vec::new();
            {
                let mut map = pending.lock().await;
                let stale_ids: Vec<u64> = map
                    .iter()
                    .filter_map(|(&id, (g, _))| (*g == gen).then_some(id))
                    .collect();
                for id in stale_ids {
                    if let Some((_, tx)) = map.remove(&id) {
                        failed.push(tx);
                    }
                }
            }
            drop(wguard);
            for tx in failed {
                let _ = tx.send(Err("Bridge daemon connection closed".into()));
            }
            if disconnected {
                emit(BridgeEvent {
                    event: "bridge.disconnected".into(),
                    session_id: None,
                    payload: serde_json::json!({ "generation": gen }),
                });
            }
        });
    }

    /// Sends an RPC using an existing daemon connection only (never spawns a new daemon).
    pub async fn call_if_connected(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, String> {
        self.call_inner(method, params, false).await
    }

    pub async fn call(&self, method: &str, params: Option<Value>) -> Result<Value, String> {
        self.call_inner(method, params, true).await
    }

    async fn call_inner(
        &self,
        method: &str,
        params: Option<Value>,
        allow_spawn: bool,
    ) -> Result<Value, String> {
        struct SecretGuard {
            sensitive: bool,
            line: String,
            params: Option<Value>,
        }
        impl Drop for SecretGuard {
            fn drop(&mut self) {
                if self.sensitive {
                    wipe(std::mem::take(&mut self.line));
                    if let Some(answer) = self.params.as_mut() {
                        wipe_secret(answer);
                    }
                }
            }
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let sensitive = method == "request.respond";
        let req = RpcRequest {
            id,
            method: method.to_string(),
            params,
        };
        // Avoid `line.push('\n')` reallocation on sensitive buffers by writing `\n` separately.
        let line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
        let guard = SecretGuard {
            sensitive,
            line,
            params: req.params,
        };

        if self.writer.lock().await.is_none() {
            if allow_spawn {
                self.connect_or_spawn().await?;
            } else {
                self.connect().await?;
            }
        }
        let (tx, rx) = oneshot::channel();
        let sent = {
            let mut wguard = self.writer.lock().await;
            match wguard.as_mut() {
                Some((gen, writer)) => {
                    self.pending.lock().await.insert(id, (*gen, tx));
                    match writer.write_all(guard.line.as_bytes()).await {
                        Ok(()) => writer.write_all(b"\n").await,
                        Err(e) => Err(e),
                    }
                }
                None => Err(std::io::ErrorKind::NotConnected.into()),
            }
        };
        drop(guard);
        if let Err(e) = sent {
            // The reader sees the connection end too. It fails the other calls and reports it.
            self.pending.lock().await.remove(&id);
            return Err(format!("{method}: {e}"));
        }
        rx.await
            .map_err(|_| format!("RPC {method} channel dropped"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_daemon_lacks_is_said_with_what_to_do() {
        let root = default_data_dir().join("setup-check");
        let script = root.join("bridge/src/daemon.ts");
        let missing = |version| missing_for_daemon(version, &script).unwrap_or_default();

        assert!(missing(None).contains("no `node` on the PATH"));
        assert!(missing(Some("v24.21.0\n")).contains("is v24.21.0."));
        assert!(missing(Some("v26.0.0\n")).ends_with("setup-check/scripts/upstream.sh"));

        let effect = root.join("bridge/node_modules/effect");
        fs::create_dir_all(&effect).unwrap();
        fs::write(effect.join("package.json"), "{}").unwrap();
        assert_eq!(missing(Some("v26.0.0\n")), "");
        assert_eq!(missing(Some("v30.1.0\n")), "");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_folder_of_someone_else_or_a_link_is_no_place_for_the_socket() {
        let dir = std::env::temp_dir().join(format!("eixo-private-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("open")).unwrap();
        std::os::unix::fs::symlink(dir.join("open"), dir.join("link")).unwrap();
        assert_eq!(private_dir(dir.join("link")), None);
        assert_eq!(private_dir("/usr".into()), None);
        let made = private_dir(dir.join("open")).unwrap();
        assert_eq!(fs::metadata(made).unwrap().mode() & 0o777, 0o700);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn only_one_launcher_holds_the_lock() {
        let sock = default_data_dir().join("one-launcher/s.sock");
        let first = acquire_spawn_lock(&sock).await;
        let second = acquire_spawn_lock(&sock);
        tokio::pin!(second);
        let wait = Duration::from_millis(120);
        assert!(tokio::time::timeout(wait, &mut second).await.is_err());
        drop(first);
        let second = tokio::time::timeout(Duration::from_secs(2), second).await;
        assert!(matches!(second, Ok(Ok(SpawnLockOutcome::Acquired(_)))));
    }

    #[tokio::test]
    async fn the_lock_of_a_killed_launcher_delays_nobody() {
        let dir = default_data_dir().join("spawn-lock");
        fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("s.sock");
        // What a launcher that got SIGKILL leaves behind.
        fs::write(dir.join("s.sock.lock"), "999999999\n").unwrap();
        let took = tokio::time::timeout(Duration::from_secs(2), acquire_spawn_lock(&sock)).await;
        assert!(matches!(took, Ok(Ok(SpawnLockOutcome::Acquired(_)))));
    }

    #[test]
    fn a_daemon_that_died_is_noticed_and_only_its_own_lines_are_shown() {
        let log_path = default_data_dir().join("died.log");
        fs::create_dir_all(default_data_dir()).unwrap();
        fs::write(&log_path, "an older run\n").unwrap();
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let mut daemon = StartedDaemon {
            pid: Some(std::process::id() as libc::pid_t),
            log_path,
            log_start: 13,
        };
        assert_eq!(daemon.log_tail(), "");
        let mut log = OpenOptions::new()
            .append(true)
            .open(&daemon.log_path)
            .unwrap();
        for n in 0..20 {
            std::io::Write::write_all(&mut log, format!("line {n}\n").as_bytes()).unwrap();
        }
        assert!(daemon.log_tail().starts_with("line 5\n"));
        assert!(!daemon.is_gone());

        daemon.pid = Some(child.id() as libc::pid_t);
        child.wait().unwrap();
        assert!(daemon.is_gone());
    }

    fn write_fake_node(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn parse_node_version_handles_common_formats() {
        assert_eq!(parse_node_version("v26.13.0\n"), Some((26, 13, 0)));
        assert_eq!(parse_node_version("26.8.1"), Some((26, 8, 1)));
        assert_eq!(parse_node_version("v26.0.0-nightly.1"), Some((26, 0, 0)));
        assert_eq!(parse_node_version("26"), Some((26, 0, 0)));
        assert_eq!(parse_node_version("v24.15.0"), Some((24, 15, 0)));
        assert_eq!(parse_node_version("latest"), None);
        assert_eq!(parse_node_version("lts-lithium"), None);
        assert_eq!(parse_node_version(""), None);
    }

    #[test]
    fn resolve_node_skips_project_node24_and_finds_later_path_or_manager() {
        let root = default_data_dir().join("node-resolve");
        let _ = fs::remove_dir_all(&root);
        let bridge_dir = root.join("bridge");
        fs::create_dir_all(&bridge_dir).unwrap();

        let p24 = root.join("path-24/node");
        write_fake_node(&p24, "echo v24.15.0");
        let p26 = root.join("path-26/node");
        write_fake_node(&p26, "echo v26.13.0");

        // 1. Node 24 first on PATH, Node 26 second on PATH -> picks Node 26.
        let cfg = NodeSearchConfig {
            explicit: None,
            path_dirs: vec![
                PathBuf::from("."),
                root.join("path-24"),
                root.join("path-26"),
            ],
            system_bins: vec![],
            version_dirs: vec![],
        };
        assert_eq!(
            resolve_node_with_config(Some(&bridge_dir), &cfg).unwrap(),
            p26
        );

        // 2. Only Node 24 on PATH, mise/nvm/fnm/brew have Node 26 -> picks newest >= 26.
        let mise_24 = root.join("mise/24.15.0/bin/node");
        let mise_26_8 = root.join("mise/26.8.1/bin/node");
        let fnm_26_13 = root.join("fnm/v26.13.0/installation/bin/node");
        let brew_26 = root.join("brew/node@26/bin/node");
        write_fake_node(&mise_24, "echo v24.15.0");
        write_fake_node(&mise_26_8, "echo v26.8.1");
        write_fake_node(&fnm_26_13, "echo v26.13.0");
        write_fake_node(&brew_26, "echo v26.0.0");

        let cfg_mgr = NodeSearchConfig {
            explicit: None,
            path_dirs: vec![root.join("path-24")],
            system_bins: vec![],
            version_dirs: vec![
                VersionDirSpec {
                    root: root.join("mise"),
                    bin_rel: "bin/node",
                    entry_prefix: "",
                },
                VersionDirSpec {
                    root: root.join("fnm"),
                    bin_rel: "installation/bin/node",
                    entry_prefix: "",
                },
                VersionDirSpec {
                    root: root.join("brew"),
                    bin_rel: "bin/node",
                    entry_prefix: "node@",
                },
            ],
        };
        assert_eq!(
            resolve_node_with_config(Some(&bridge_dir), &cfg_mgr).unwrap(),
            fnm_26_13
        );

        // 3. Stripped PATH (e.g. macOS GUI/reboot) -> falls back to system_bins.
        let sys_26 = root.join("homebrew/bin/node");
        write_fake_node(&sys_26, "echo v26.13.1");
        let cfg_sys = NodeSearchConfig {
            explicit: None,
            path_dirs: vec![],
            system_bins: vec![sys_26.clone()],
            version_dirs: vec![],
        };
        assert_eq!(
            resolve_node_with_config(Some(&bridge_dir), &cfg_sys).unwrap(),
            sys_26
        );

        // 4. Directory-sensitive shim (like mise/shims/node) is probed from bridge_dir.
        let shim = root.join("shims/node");
        let bridge_canon = fs::canonicalize(&bridge_dir).unwrap();
        write_fake_node(
            &shim,
            &format!(
                "if [ \"$(pwd -P)\" = \"{}\" ]; then echo v26.13.0; else echo v24.15.0; fi",
                bridge_canon.display()
            ),
        );
        let cfg_shim = NodeSearchConfig {
            explicit: None,
            path_dirs: vec![root.join("shims")],
            system_bins: vec![],
            version_dirs: vec![],
        };
        assert_eq!(
            resolve_node_with_config(Some(&bridge_dir), &cfg_shim).unwrap(),
            shim
        );

        // 5. EIXO_NODE explicit override is honoured and never silently bypassed.
        let cfg_explicit_ok = NodeSearchConfig {
            explicit: Some(p26.clone()),
            path_dirs: vec![root.join("path-24")],
            system_bins: vec![],
            version_dirs: vec![],
        };
        assert_eq!(
            resolve_node_with_config(Some(&bridge_dir), &cfg_explicit_ok).unwrap(),
            p26
        );
        let cfg_explicit_old = NodeSearchConfig {
            explicit: Some(p24.clone()),
            path_dirs: vec![root.join("path-26")],
            system_bins: vec![],
            version_dirs: vec![],
        };
        let err_old = resolve_node_with_config(Some(&bridge_dir), &cfg_explicit_old).unwrap_err();
        assert!(err_old.contains("EIXO_NODE"));
        assert!(err_old.contains("v24.15.0"));

        // 6. Only Node 24 everywhere -> clear error mentioning v24.15.0 and EIXO_NODE.
        let cfg_none = NodeSearchConfig {
            explicit: None,
            path_dirs: vec![root.join("path-24")],
            system_bins: vec![],
            version_dirs: vec![],
        };
        let err = resolve_node_with_config(Some(&bridge_dir), &cfg_none).unwrap_err();
        assert!(err.contains("is v24.15.0."));
        assert!(err.contains("EIXO_NODE"));

        let _ = fs::remove_dir_all(&root);
    }
}
