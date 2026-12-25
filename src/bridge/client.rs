use std::collections::HashMap;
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

/// Why the daemon could not start, before we wait for one that never comes. `node_version` is what
/// `node --version` printed.
fn missing_for_daemon(node_version: Option<&str>, daemon_script: &Path) -> Option<String> {
    let need = format!("eixo needs Node.js {MIN_NODE_MAJOR} or newer (https://nodejs.org)");
    let Some(version) = node_version.map(str::trim) else {
        return Some(format!("{need}, and there is no `node` on the PATH."));
    };
    let major = version.trim_start_matches('v').split('.').next();
    if major
        .and_then(|m| m.parse::<u32>().ok())
        .is_some_and(|m| m < MIN_NODE_MAJOR)
    {
        return Some(format!("{need}, and `node` on the PATH is {version}."));
    }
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
    let node = std::process::Command::new("node").arg("--version").output();
    let version = node
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
    if let Some(missing) = missing_for_daemon(version.as_deref(), &daemon_script) {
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
    cmd.args([
        "-c",
        "\"$@\" >&2 & echo $!",
        "_",
        "node",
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
}
