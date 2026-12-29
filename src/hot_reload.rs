use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::bridge::client::default_data_dir;
use crate::bridge::protocol::OrchestratorConfig;
use crate::state::app::{
    AppState, Attachment, BackgroundTaskItem, PastedBlock, QueuedPrompt, StashedDraft,
    SubagentState, TodoItem, TurnState,
};
use crate::state::settings::Settings;

pub const RELOAD_STATE_ENV: &str = "EIXO_RELOAD_STATE";
pub const HOT_RELOAD_ENV: &str = "EIXO_HOT_RELOAD";
/// From version 2 on, full access is a mode that the user chose.
const SNAPSHOT_VERSION: u32 = 2;

pub fn hot_reload_enabled(cli_disabled: bool) -> bool {
    if cli_disabled {
        return false;
    }
    match std::env::var(HOT_RELOAD_ENV) {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryFingerprint {
    pub dev: u64,
    pub ino: u64,
    pub len: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
}

impl BinaryFingerprint {
    pub fn read(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        Some(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        })
    }
}

pub fn resolve_self_exe() -> Option<PathBuf> {
    let raw = std::env::current_exe().ok()?;
    let s = raw.to_string_lossy();
    let cleaned = if let Some(stripped) = s.strip_suffix(" (deleted)") {
        PathBuf::from(stripped)
    } else {
        raw
    };
    Some(cleaned)
}

pub fn is_valid_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 4 {
        return false;
    }
    if (meta.permissions().mode() & 0o111) == 0 {
        return false;
    }
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_err() {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        magic == [0x7f, b'E', b'L', b'F'] || magic.starts_with(b"#!")
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = magic;
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotReloadSnapshot {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub osc_app: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub speed: Option<String>,
    #[serde(default)]
    pub orchestrator: OrchestratorConfig,
    #[serde(default)]
    pub interaction_mode: String,
    #[serde(default)]
    pub runtime_mode: String,
    #[serde(default)]
    pub bypass_all: bool,
    #[serde(default)]
    pub native_thread_id: Option<String>,
    #[serde(default)]
    pub acp_agent_id: Option<String>,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub title: String,
    /// Legacy read-only field for snapshots written by older builds; never serialized to disk.
    #[serde(default, skip_serializing)]
    pub osc7577_token: Option<String>,
    #[serde(default)]
    pub turns: Vec<TurnState>,
    #[serde(default)]
    pub hidden_earlier_turns: usize,
    #[serde(default)]
    pub todos: Vec<TodoItem>,
    #[serde(default)]
    pub todos_expanded: Option<bool>,
    #[serde(default = "default_true")]
    pub bg_panel_expanded: bool,
    #[serde(default)]
    pub status_bar_expanded: bool,
    #[serde(default)]
    pub subagents: Vec<SubagentState>,
    #[serde(default)]
    pub active_subagent_hooks: Vec<String>,
    #[serde(default)]
    pub open_subagent_panes: Vec<String>,
    #[serde(default)]
    pub background_tasks: Vec<BackgroundTaskItem>,
    #[serde(default)]
    pub active_bg_hooks: Vec<String>,
    #[serde(default = "default_true")]
    pub global_collapsed: bool,
    #[serde(default)]
    pub expanded_tools: Vec<String>,
    #[serde(default)]
    pub focused_turn: Option<usize>,
    #[serde(default)]
    pub scroll_offset: usize,
    #[serde(default = "default_true")]
    pub follow_tail: bool,
    #[serde(default)]
    pub composer_text: String,
    #[serde(default)]
    pub composer_cursor: usize,
    #[serde(default)]
    pub composer_scroll: u16,
    #[serde(default)]
    pub pasted_blocks: Vec<PastedBlock>,
    #[serde(default = "default_paste_id")]
    pub next_paste_id: u32,
    #[serde(default)]
    pub stashed_draft: Option<StashedDraft>,
    #[serde(default)]
    pub prompt_history: Vec<String>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub queued_prompts: Vec<QueuedPrompt>,
    #[serde(default)]
    pub used_tokens: Option<u64>,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub token_details: crate::state::app::TokenUsageDetails,
    #[serde(default)]
    pub auto_compact_threshold: Option<u64>,
    #[serde(default)]
    pub bg_compaction: crate::state::app::BackgroundCompactionState,
    #[serde(default)]
    pub compaction_mode: String,
    #[serde(default)]
    pub configured_harnesses: Option<Vec<crate::state::app::DriverAvailability>>,
    #[serde(default)]
    pub last_turn_duration_ms: Option<u64>,
    /// What agents may do and run stays as it is here. Without it, the settings file decides.
    #[serde(default)]
    pub settings: Option<Settings>,
    #[serde(default)]
    pub reason: String,
}

fn default_version() -> u32 {
    SNAPSHOT_VERSION
}

fn default_true() -> bool {
    true
}

fn default_paste_id() -> u32 {
    1
}

impl HotReloadSnapshot {
    pub fn capture(app: &AppState, _osc7577_token: Option<String>, reason: String) -> Self {
        Self {
            version: SNAPSHOT_VERSION,
            session_id: app.session_id.clone(),
            driver: app.driver.clone(),
            osc_app: app.osc_app.clone(),
            display_name: app.display_name.clone(),
            model: app.model.clone(),
            model_name: app.model_name.clone(),
            effort: app.effort.clone(),
            speed: app.speed.clone(),
            orchestrator: app.orchestrator.clone(),
            interaction_mode: app.interaction_mode.clone(),
            runtime_mode: app.runtime_mode.clone(),
            bypass_all: app.bypass_all,
            native_thread_id: app.native_thread_id.clone(),
            acp_agent_id: app.acp_agent_id.clone(),
            cwd: app.cwd.clone(),
            title: app.title.clone(),
            osc7577_token: None,
            turns: app.turns.clone(),
            hidden_earlier_turns: app.hidden_earlier_turns,
            todos: app.todos.clone(),
            todos_expanded: app.todos_expanded,
            bg_panel_expanded: app.bg_panel_expanded,
            status_bar_expanded: app.status_bar_expanded,
            subagents: app.subagents.clone(),
            active_subagent_hooks: app.active_subagent_hooks.iter().cloned().collect(),
            open_subagent_panes: app.open_subagent_panes.iter().cloned().collect(),
            background_tasks: app.background_tasks.clone(),
            active_bg_hooks: app.active_bg_hooks.iter().cloned().collect(),
            global_collapsed: app.global_collapsed,
            expanded_tools: app.expanded_tools.iter().cloned().collect(),
            focused_turn: app.focused_turn,
            scroll_offset: app.scroll_offset,
            follow_tail: app.follow_tail,
            composer_text: app.composer_text.clone(),
            composer_cursor: app.composer_cursor,
            composer_scroll: app.composer_scroll,
            pasted_blocks: app.pasted_blocks.clone(),
            next_paste_id: app.next_paste_id,
            stashed_draft: app.stashed_draft.clone(),
            prompt_history: app.prompt_history.clone(),
            attachments: app.attachments.clone(),
            queued_prompts: app.queued_prompts.clone(),
            used_tokens: app.used_tokens,
            context_window: app.context_window,
            token_details: app.token_details.clone(),
            auto_compact_threshold: app.auto_compact_threshold,
            bg_compaction: app.bg_compaction,
            compaction_mode: app.compaction_mode.clone(),
            configured_harnesses: app.configured_harnesses.clone(),
            last_turn_duration_ms: app.last_turn_duration.map(|d| d.as_millis() as u64),
            settings: (!app.reload_trusts_files).then(|| app.settings.clone()),
            reason,
        }
    }

    pub fn restore_into(&self, app: &mut AppState) {
        if !self.session_id.is_empty() {
            app.session_id = self.session_id.clone();
        }
        if !self.driver.is_empty() {
            app.driver = self.driver.clone();
        }
        if !self.osc_app.is_empty() {
            app.osc_app = self.osc_app.clone();
        }
        if !self.display_name.is_empty() {
            app.display_name = self.display_name.clone();
        }
        if !self.model.is_empty() {
            app.model = self.model.clone();
        }
        app.model_name = self.model_name.clone();
        app.effort = self.effort.clone();
        app.speed = self.speed.clone();
        app.orchestrator = self.orchestrator.clone();
        if !self.interaction_mode.is_empty() {
            app.interaction_mode = self.interaction_mode.clone();
        }
        if !self.runtime_mode.is_empty() {
            app.runtime_mode = self.runtime_mode.clone();
        }
        app.bypass_all = self.bypass_all;
        app.native_thread_id = self.native_thread_id.clone();
        app.acp_agent_id = self.acp_agent_id.clone();
        if !self.title.is_empty() {
            app.title = self.title.clone();
        }
        app.turns = self.turns.clone();
        app.hidden_earlier_turns = self.hidden_earlier_turns;
        app.todos = self.todos.clone();
        app.todos_expanded = self.todos_expanded;
        app.bg_panel_expanded = self.bg_panel_expanded;
        app.status_bar_expanded = self.status_bar_expanded;
        app.subagents = self.subagents.clone();
        app.active_subagent_hooks = self.active_subagent_hooks.iter().cloned().collect();
        app.open_subagent_panes = self.open_subagent_panes.iter().cloned().collect();
        app.background_tasks = self.background_tasks.clone();
        app.active_bg_hooks = self.active_bg_hooks.iter().cloned().collect();
        app.global_collapsed = self.global_collapsed;
        app.expanded_tools = self.expanded_tools.iter().cloned().collect();
        app.focused_turn = self.focused_turn.filter(|&i| i < app.turns.len());
        app.scroll_offset = self.scroll_offset;
        app.follow_tail = self.follow_tail;
        app.composer_text = self.composer_text.clone();
        app.composer_cursor = self.composer_cursor.min(app.composer_text.len());
        app.composer_cursor = app.clamped_cursor();
        app.composer_scroll = self.composer_scroll;
        app.pasted_blocks = self.pasted_blocks.clone();
        app.next_paste_id = self.next_paste_id.max(1);
        app.stashed_draft = self.stashed_draft.clone();
        app.prompt_history = self.prompt_history.clone();
        app.attachments = self.attachments.clone();
        app.queued_prompts = self.queued_prompts.clone();
        app.used_tokens = self.used_tokens;
        app.context_window = self.context_window;
        app.token_details = self.token_details.clone();
        app.auto_compact_threshold = self.auto_compact_threshold;
        app.bg_compaction = self.bg_compaction;
        app.compaction_mode = self.compaction_mode.clone();
        if self.configured_harnesses.is_some() {
            app.configured_harnesses = self.configured_harnesses.clone();
        }
        app.last_turn_duration = self.last_turn_duration_ms.map(Duration::from_millis);
        if let Some(ref s) = self.settings {
            app.use_settings(s.clone().normalized());
        }
    }
}

pub fn save_snapshot(snapshot: &HotReloadSnapshot) -> Result<PathBuf, String> {
    let dir = default_data_dir().join("tmp");
    fs::create_dir_all(&dir).map_err(|e| format!("create hot-reload dir: {e}"))?;
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = dir.join(format!("hot-reload-{}-{nanos}.json", std::process::id()));
    let tmp = dir.join(format!(".hot-reload-{}-{nanos}.tmp", std::process::id()));
    let bytes =
        serde_json::to_vec(snapshot).map_err(|e| format!("encode hot-reload state: {e}"))?;
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("create hot-reload file: {e}"))?;
        if let Err(e) = f.write_all(&bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("write hot-reload file: {e}"));
        }
    }
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("commit hot-reload file: {e}")
    })?;
    Ok(path)
}

#[derive(Debug)]
pub struct SnapshotError {
    pub message: String,
    /// The session that was open, if at least that could be read.
    pub session_id: Option<String>,
}

pub fn take_snapshot(path: &Path) -> Result<HotReloadSnapshot, SnapshotError> {
    let raw = fs::read_to_string(path);
    let _ = fs::remove_file(path);
    let raw = raw.map_err(|e| SnapshotError {
        message: e.to_string(),
        session_id: None,
    })?;
    serde_json::from_str(&raw).map_err(|e| SnapshotError {
        message: e.to_string(),
        session_id: serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v["session_id"].as_str().map(String::from))
            .filter(|id| !id.is_empty()),
    })
}

/// Removes orphaned `hot-reload-*.json` / `.hot-reload-*.tmp` files left behind by crashed reloads.
pub fn sweep_stale_snapshots() {
    let dir = default_data_dir().join("tmp");
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(3600))
        .unwrap_or(UNIX_EPOCH);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let is_reload = (name.starts_with("hot-reload-") && name.ends_with(".json"))
            || (name.starts_with(".hot-reload-") && name.ends_with(".tmp"));
        if !is_reload {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|mtime| mtime < cutoff);
        if stale {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(unix)]
pub fn exec_self(
    exe_path: &Path,
    snapshot_path: &Path,
    socket_arg: Option<&str>,
    no_hot_reload: bool,
    osc7577_token: Option<&str>,
) -> Result<(), String> {
    use std::os::unix::process::CommandExt;

    for attempt in 0..10u32 {
        let mut cmd = std::process::Command::new(exe_path);
        if let Some(sock) = socket_arg {
            cmd.arg("--socket").arg(sock);
        }
        if no_hot_reload {
            cmd.arg("--no-hot-reload");
        }
        cmd.env(RELOAD_STATE_ENV, snapshot_path);
        if let Some(token) = osc7577_token {
            cmd.env("OSC7577_TOKEN", token);
        }
        let err = cmd.exec();
        if err.raw_os_error() == Some(libc::ETXTBSY) && attempt < 9 {
            std::thread::sleep(Duration::from_millis(80));
            continue;
        }
        return Err(format!("exec {}: {err}", exe_path.display()));
    }
    Err(format!("exec {}: binary busy", exe_path.display()))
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

    use super::{is_valid_executable, BinaryFingerprint};

    pub struct BinaryWatcher {
        exe_path: Option<PathBuf>,
        initial_fp: Option<BinaryFingerprint>,
        inner: Option<AsyncFd<OwnedFd>>,
        watch_fd: Option<libc::c_int>,
        coalesce_until: Option<tokio::time::Instant>,
    }

    impl BinaryWatcher {
        pub fn disabled() -> Self {
            Self {
                exe_path: None,
                initial_fp: None,
                inner: None,
                watch_fd: None,
                coalesce_until: None,
            }
        }

        pub fn new(exe_path: Option<PathBuf>, enabled: bool) -> Self {
            if !enabled {
                return Self::disabled();
            }
            let Some(exe_path) = exe_path else {
                return Self::disabled();
            };
            let initial_fp = BinaryFingerprint::read(&exe_path);
            let Some(parent) = exe_path.parent().map(PathBuf::from) else {
                return Self::disabled();
            };
            let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            let inner = if fd >= 0 {
                unsafe {
                    let owned = OwnedFd::from_raw_fd(fd);
                    AsyncFd::register_with_interest(owned, Interest::READABLE).ok()
                }
            } else {
                None
            };
            let mut w = Self {
                exe_path: Some(exe_path),
                initial_fp,
                inner,
                watch_fd: None,
                coalesce_until: None,
            };
            w.arm_watch(&parent);
            w
        }

        fn arm_watch(&mut self, parent: &std::path::Path) {
            let Some(ref inner) = self.inner else {
                return;
            };
            if !parent.is_dir() {
                return;
            }
            let fd = inner.as_raw_fd();
            let mask = libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_CLOSE_WRITE | libc::IN_ATTRIB;
            if let Ok(cpath) = CString::new(parent.as_os_str().as_bytes()) {
                let wd = unsafe { libc::inotify_add_watch(fd, cpath.as_ptr(), mask) };
                if wd >= 0 {
                    if let Some(old) = self.watch_fd.replace(wd) {
                        if old != wd {
                            unsafe {
                                libc::inotify_rm_watch(fd, old);
                            }
                        }
                    }
                }
            }
        }

        pub fn check_updated(&mut self) -> bool {
            let Some(ref exe_path) = self.exe_path else {
                return false;
            };
            let Some(fp) = BinaryFingerprint::read(exe_path) else {
                return false;
            };
            if self.initial_fp.as_ref() == Some(&fp) {
                return false;
            }
            if !is_valid_executable(exe_path) {
                return false;
            }
            self.initial_fp = Some(fp);
            true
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

        pub async fn updated(&mut self) {
            if self.inner.is_none() {
                std::future::pending::<()>().await;
                return;
            }
            loop {
                if let Some(deadline) = self.coalesce_until {
                    tokio::time::sleep_until(deadline).await;
                    self.coalesce_until = None;
                    if let Some(ref inner) = self.inner {
                        let _ = Self::drain_non_ignored(inner.as_raw_fd());
                    }
                    if let Some(parent) = self
                        .exe_path
                        .as_ref()
                        .and_then(|p| p.parent())
                        .map(PathBuf::from)
                    {
                        self.arm_watch(&parent);
                    }
                    if self.check_updated() {
                        return;
                    }
                    continue;
                }
                let got_event = {
                    let Some(ref inner) = self.inner else {
                        std::future::pending::<()>().await;
                        return;
                    };
                    let Ok(mut guard) = inner.readable().await else {
                        std::future::pending::<()>().await;
                        return;
                    };
                    let fd = inner.as_raw_fd();
                    let (got_event, would_block) = Self::drain_non_ignored(fd);
                    if would_block || !got_event {
                        guard.clear_ready();
                    }
                    got_event
                };
                if got_event {
                    let deadline = tokio::time::Instant::now() + Duration::from_millis(300);
                    self.coalesce_until = Some(deadline);
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod watcher {
    use std::path::PathBuf;

    use super::{is_valid_executable, BinaryFingerprint};

    pub struct BinaryWatcher {
        exe_path: Option<PathBuf>,
        initial_fp: Option<BinaryFingerprint>,
    }

    impl BinaryWatcher {
        pub fn disabled() -> Self {
            Self {
                exe_path: None,
                initial_fp: None,
            }
        }

        pub fn new(exe_path: Option<PathBuf>, enabled: bool) -> Self {
            if !enabled {
                return Self::disabled();
            }
            let initial_fp = exe_path.as_deref().and_then(BinaryFingerprint::read);
            Self {
                exe_path,
                initial_fp,
            }
        }

        pub fn check_updated(&mut self) -> bool {
            let Some(ref exe_path) = self.exe_path else {
                return false;
            };
            let Some(fp) = BinaryFingerprint::read(exe_path) else {
                return false;
            };
            if self.initial_fp.as_ref() == Some(&fp) {
                return false;
            }
            if !is_valid_executable(exe_path) {
                return false;
            }
            self.initial_fp = Some(fp);
            true
        }

        pub async fn updated(&mut self) {
            if self.exe_path.is_none() {
                std::future::pending::<()>().await;
                return;
            }
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                if self.check_updated() {
                    return;
                }
            }
        }
    }
}

pub use watcher::BinaryWatcher;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_roundtrip_preserves_state_and_deletes_file_on_take() {
        let mut app = AppState::new(
            "/tmp/proj".into(),
            "antigravity".into(),
            "antigravity".into(),
        );
        app.session_id = "s-reload1".into();
        app.model = "gemini-4-neon".into();
        app.effort = Some("high".into());
        app.title = "Hot reload session".into();
        app.native_thread_id = Some("native-123".into());
        app.composer_text = "half typed draft".into();
        app.composer_cursor = 10;
        app.scroll_offset = 7;
        app.follow_tail = false;
        app.prompt_history = vec!["earlier prompt".into()];
        app.turns.push(TurnState::new("t1".into(), "hello".into()));
        app.active_subagent_hooks.insert("sa-live".into());
        app.open_subagent_panes.insert("sa-live".into());
        app.background_tasks.push(BackgroundTaskItem {
            task_id: "bg-live".into(),
            kind: "command".into(),
            item_id: None,
            native_item_id: None,
            command: Some("sleep 10".into()),
            description: None,
            label: "sleep 10".into(),
            awaited: false,
            needs_user_action: false,
            started_at_ms: 1,
            log_path: None,
        });
        app.active_bg_hooks.insert("bg-live".into());

        let snap = HotReloadSnapshot::capture(
            &app,
            Some("secret-osc-token".into()),
            "binary updated".into(),
        );
        let path = save_snapshot(&snap).expect("save snapshot");
        assert!(path.is_file());
        let raw_on_disk = fs::read_to_string(&path).expect("read snapshot");
        assert!(
            !raw_on_disk.contains("secret-osc-token"),
            "OSC7577_TOKEN must never be persisted to disk in hot-reload snapshots"
        );

        let loaded = take_snapshot(&path).expect("take snapshot");
        assert!(
            !path.exists(),
            "snapshot file must be deleted immediately on take"
        );
        assert_eq!(loaded.osc7577_token, None);
        assert_eq!(loaded.reason, "binary updated");

        let mut restored = AppState::new("/tmp/proj".into(), "codex".into(), "codex".into());
        loaded.restore_into(&mut restored);
        assert_eq!(restored.session_id, "s-reload1");
        assert_eq!(restored.driver, "antigravity");
        assert_eq!(restored.model, "gemini-4-neon");
        assert_eq!(restored.effort.as_deref(), Some("high"));
        assert_eq!(restored.native_thread_id.as_deref(), Some("native-123"));
        assert_eq!(restored.composer_text, "half typed draft");
        assert_eq!(restored.composer_cursor, 10);
        assert_eq!(restored.scroll_offset, 7);
        assert!(!restored.follow_tail);
        assert_eq!(restored.turns.len(), 1);
        assert_eq!(restored.prompt_history, vec!["earlier prompt"]);
        assert!(restored.active_subagent_hooks.contains("sa-live"));
        assert!(restored.open_subagent_panes.contains("sa-live"));
        assert_eq!(restored.background_tasks.len(), 1);
        assert_eq!(restored.background_tasks[0].task_id, "bg-live");
        assert!(restored.active_bg_hooks.contains("bg-live"));

        // A build that cannot read the state still knows which session was open.
        let path = save_snapshot(&snap).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("\"turns\":[", "\"turns\":[7,")).unwrap();
        let error = take_snapshot(&path).unwrap_err();
        assert_eq!(error.session_id.as_deref(), Some("s-reload1"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn binary_watcher_detects_atomic_replace_of_executable() {
        let dir = std::env::temp_dir().join(format!("eixo_bin_watch_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let bin = dir.join("eixo");
        fs::write(&bin, b"\x7fELFinitial").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        let mut watcher = BinaryWatcher::new(Some(bin.clone()), true);

        // Non-executable or non-ELF junk should not trigger a reload.
        let other = dir.join("unrelated.tmp");
        fs::write(&other, b"hello").unwrap();
        let no_fire = tokio::time::timeout(Duration::from_millis(450), watcher.updated()).await;
        assert!(
            no_fire.is_err(),
            "unrelated file write must not trigger binary reload"
        );

        // Atomic rename replacement like cargo build --release should trigger once.
        let staged = dir.join("eixo.new");
        fs::write(&staged, b"\x7fELFupdated-binary").unwrap();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).unwrap();
        fs::rename(&staged, &bin).unwrap();

        let fired = tokio::time::timeout(Duration::from_millis(1200), watcher.updated()).await;
        assert!(
            fired.is_ok(),
            "atomic binary replace should trigger watcher"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
