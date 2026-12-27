use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_PERSISTED_TOOL_DETAIL_BYTES: usize = 1_024;

use serde::{Deserialize, Serialize};

use crate::bridge::client::default_data_dir;
use crate::state::app::{Attachment, ToolItemState, TurnState, WorkTimelineEntry};
use crate::state::files::{back_up, read_if_exists, write_atomic};

#[cfg(test)]
pub const DEFAULT_RESUME_WINDOW_TURNS: usize =
    crate::state::settings::DEFAULT_RESUME_WINDOW_TURNS_SETTING;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionIndexEntry {
    pub session_id: String,
    pub harness: String,
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub speed: Option<String>,
    pub cwd: String,
    pub title: String,
    #[serde(default)]
    pub native_thread_id: Option<String>,
    #[serde(default)]
    pub acp_agent_id: Option<String>,
    #[serde(default)]
    pub interaction_mode: Option<String>,
    #[serde(default)]
    pub runtime_mode: Option<String>,
    /// 0 in sessions from before the modes could be seen and chosen, `PERMISSION_SCHEMA` since.
    #[serde(default)]
    pub permission_schema: u32,
    pub updated_at: u64,
    pub turn_count: usize,
    #[serde(default)]
    pub used_tokens: Option<u64>,
    #[serde(default)]
    pub context_window: Option<u64>,
    /// Kept out of the index, which has room for a limited number of sessions of your own.
    #[serde(skip)]
    pub unlisted: bool,
    /// How many sessions the index keeps when this one is saved (0 = all).
    #[serde(skip)]
    pub keep_sessions: usize,
}

pub const PERMISSION_SCHEMA: u32 = 1;

impl SessionIndexEntry {
    /// The runtime mode to go on in. Older versions saved full access for everyone, so it says
    /// nothing about what the user wanted.
    pub fn chosen_runtime_mode(&self) -> Option<&str> {
        let mode = self.runtime_mode.as_deref()?;
        (self.permission_schema > 0 || mode != "full-access").then_some(mode)
    }
}

pub fn sessions_dir() -> PathBuf {
    default_data_dir().join("sessions")
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    Ok(())
}

fn trim_trailing_slashes(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() && path.starts_with('/') {
        "/"
    } else {
        trimmed
    }
}

fn cwd_matches_prepared(
    entry_cwd: &str,
    target_trimmed: &str,
    target_canon: Option<&Path>,
) -> bool {
    let ne = trim_trailing_slashes(entry_cwd);
    if ne.is_empty() || target_trimmed.is_empty() {
        return false;
    }
    if ne == target_trimmed {
        return true;
    }
    let Some(tc) = target_canon else {
        return false;
    };
    fs::canonicalize(ne).map(|ce| ce == tc).unwrap_or(false)
}

/// Returns true when two working-directory paths refer to the same folder/worktree.
/// Trailing slashes are normalized, and symlinks are resolved when both paths exist on disk.
pub fn cwd_matches(a: &str, b: &str) -> bool {
    let na = trim_trailing_slashes(a);
    let nb = trim_trailing_slashes(b);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    if na == nb {
        return true;
    }
    match (fs::canonicalize(na), fs::canonicalize(nb)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Every session that can be read. `complete` is false if there is more in the file.
fn read_index(dir: &Path) -> Result<(Vec<SessionIndexEntry>, bool), String> {
    let Some(raw) = read_if_exists(&dir.join("index.json"))? else {
        return Ok((Vec::new(), true));
    };
    let entries: Vec<serde_json::Value> = match serde_json::from_slice(&raw) {
        Ok(entries) => entries,
        Err(_) => return Ok((Vec::new(), raw.is_empty())),
    };
    let total = entries.len();
    let mut items: Vec<SessionIndexEntry> = entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect();
    items.sort_by_key(|e| std::cmp::Reverse(e.updated_at));
    let complete = items.len() == total;
    Ok((items, complete))
}

fn load_index_in_dir(dir: &Path) -> Vec<SessionIndexEntry> {
    read_index(dir).unwrap_or_default().0
}

/// Changes the index while no other pane does.
fn update_index(
    dir: &Path,
    change: impl FnOnce(&mut Vec<SessionIndexEntry>),
) -> Result<(), String> {
    ensure_private_dir(dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join(".index.lock"))
        .map_err(|e| e.to_string())?;
    // Released when `lock` is dropped. Retry on EINTR so signals never bypass the lock.
    loop {
        let rc = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) };
        if rc == 0 {
            break;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted {
            return Err(format!("lock index: {err}"));
        }
    }
    let path = dir.join("index.json");
    let (mut items, complete) = read_index(dir)?;
    if !complete {
        back_up(&path);
    }
    change(&mut items);
    let json = serde_json::to_string_pretty(&items).map_err(|e| e.to_string())?;
    write_atomic(&path, json.as_bytes())
}

fn load_index_for_cwd_in_dir(dir: &Path, cwd: &str) -> Vec<SessionIndexEntry> {
    let target_trimmed = trim_trailing_slashes(cwd);
    if target_trimmed.is_empty() {
        return Vec::new();
    }
    let target_canon = fs::canonicalize(target_trimmed).ok();
    load_index_in_dir(dir)
        .into_iter()
        .filter(|e| cwd_matches_prepared(&e.cwd, target_trimmed, target_canon.as_deref()))
        .collect()
}

pub fn load_index() -> Vec<SessionIndexEntry> {
    load_index_in_dir(&sessions_dir())
}

pub fn load_index_for_cwd(cwd: &str) -> Vec<SessionIndexEntry> {
    load_index_for_cwd_in_dir(&sessions_dir(), cwd)
}

fn upsert_index_in_dir(dir: &Path, entry: SessionIndexEntry) -> Result<(), String> {
    update_index(dir, |items| {
        items.retain(|e| e.session_id != entry.session_id);
        let keep = entry.keep_sessions;
        items.insert(0, entry);
        if keep > 0 {
            items.truncate(keep);
        }
    })
}

pub fn latest_for_cwd(cwd: &str) -> Option<SessionIndexEntry> {
    load_index_for_cwd(cwd).into_iter().next()
}

fn find_session_in_list(
    items: &[SessionIndexEntry],
    session_id: &str,
) -> Option<SessionIndexEntry> {
    if session_id.trim().is_empty() {
        return None;
    }
    items
        .iter()
        .find(|e| e.session_id == session_id)
        .or_else(|| items.iter().find(|e| e.session_id.starts_with(session_id)))
        .cloned()
}

pub fn find_session(session_id: &str) -> Option<SessionIndexEntry> {
    let items = load_index();
    find_session_in_list(&items, session_id)
}

fn find_session_for_cwd_in_dir(
    dir: &Path,
    session_id: &str,
    cwd: &str,
) -> Option<SessionIndexEntry> {
    let items = load_index_for_cwd_in_dir(dir, cwd);
    find_session_in_list(&items, session_id)
}

pub fn find_session_for_cwd(session_id: &str, cwd: &str) -> Option<SessionIndexEntry> {
    find_session_for_cwd_in_dir(&sessions_dir(), session_id, cwd)
}

fn session_stem(session_id: &str) -> String {
    let safe: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(120)
        .collect();
    if safe.is_empty() {
        "default".into()
    } else {
        safe
    }
}

fn session_file_in_dir(dir: &Path, session_id: &str) -> PathBuf {
    dir.join(format!("{}.jsonl", session_stem(session_id)))
}

fn session_lock_path_in_dir(dir: &Path, session_id: &str) -> PathBuf {
    dir.join(format!("{}.lock", session_stem(session_id)))
}

fn flock_retry(file: &File, op: libc::c_int) -> Result<(), std::io::Error> {
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), op) };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

#[derive(Debug, Default)]
struct LeaseState {
    durable_turns: usize,
    in_flight: usize,
    next_seq: u64,
    last_applied_seq: u64,
    last_error: Option<String>,
    toast_error: Option<String>,
}

/// Exclusive cross-process lease held by the single writable pane owning a session.
/// Queued async saves clone `Arc<SessionOwnerLease>`, so no job can outlive ownership
/// and no second writer can acquire the session until all queued saves finish.
#[derive(Debug)]
pub struct SessionOwnerLease {
    _file: File,
    dir: PathBuf,
    session_id: String,
    write_mu: Mutex<()>,
    state: Mutex<LeaseState>,
}

impl SessionOwnerLease {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn note_durable_turns(&self, total_turns: usize) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.durable_turns = total_turns;
        st.last_error = None;
        st.toast_error = None;
    }

    pub fn durable_turns(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .durable_turns
    }

    pub fn has_in_flight(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .in_flight
            > 0
    }

    pub fn has_error(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_error
            .is_some()
    }

    pub fn last_error(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_error
            .clone()
    }

    /// Takes a pending background save error once for toast display while keeping
    /// `has_error()` true until a subsequent save succeeds.
    pub fn take_toast_error(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .toast_error
            .take()
    }

    fn alloc_seq(&self, is_async: bool) -> u64 {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.next_seq = st.next_seq.saturating_add(1);
        if is_async {
            st.in_flight = st.in_flight.saturating_add(1);
        }
        st.next_seq
    }

    fn dec_in_flight(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.in_flight = st.in_flight.saturating_sub(1);
    }

    fn record_result(&self, seq: u64, res: &Result<usize, String>, is_async: bool) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_async {
            st.in_flight = st.in_flight.saturating_sub(1);
        }
        if seq > st.last_applied_seq {
            st.last_applied_seq = seq;
        }
        match res {
            Ok(turn_count) => {
                st.durable_turns = *turn_count;
                st.last_error = None;
                st.toast_error = None;
            }
            Err(e) => {
                st.last_error = Some(e.clone());
                st.toast_error = Some(e.clone());
            }
        }
    }

    /// Flushes queued async saves first, then saves synchronously under this lease.
    pub fn save_sync(
        &self,
        meta: &SessionIndexEntry,
        visible_turns: &[TurnState],
        hidden_earlier: usize,
    ) -> Result<usize, String> {
        flush_history_writer_checked()?;
        let _write_guard = self.write_mu.lock().unwrap_or_else(|e| e.into_inner());
        let seq = self.alloc_seq(false);
        let res = save_turns_under_lease(&self.dir, meta, visible_turns, hidden_earlier);
        self.record_result(seq, &res, false);
        res
    }

    /// Queues a non-blocking async save on the background writer thread while holding
    /// a cloned `Arc<SessionOwnerLease>` so ownership cannot drop before the write finishes.
    pub fn save_async(
        self: &Arc<Self>,
        meta: SessionIndexEntry,
        visible_turns: Vec<TurnState>,
        hidden_earlier: usize,
    ) {
        let seq = self.alloc_seq(true);
        let job = QueuedSave {
            lease: Arc::clone(self),
            seq,
            meta,
            turns: visible_turns,
            hidden_earlier,
        };
        if let Err(mpsc::SendError(HistoryWriteJob::Save(job))) =
            history_writer_tx().send(HistoryWriteJob::Save(Box::new(job)))
        {
            let _write_guard = job.lease.write_mu.lock().unwrap_or_else(|e| e.into_inner());
            let res =
                save_turns_under_lease(&job.lease.dir, &job.meta, &job.turns, job.hidden_earlier);
            job.lease.record_result(job.seq, &res, true);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerAcquireError {
    Busy,
    Io(String),
}

pub fn try_acquire_session_owner_in_dir(
    dir: &Path,
    session_id: &str,
) -> Result<Arc<SessionOwnerLease>, OwnerAcquireError> {
    if session_id.trim().is_empty() {
        return Err(OwnerAcquireError::Io("empty session id".into()));
    }
    ensure_private_dir(dir).map_err(OwnerAcquireError::Io)?;
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(session_lock_path_in_dir(dir, session_id))
        .map_err(|e| OwnerAcquireError::Io(format!("open session lock: {e}")))?;
    match flock_retry(&file, libc::LOCK_EX | libc::LOCK_NB) {
        Ok(()) => Ok(Arc::new(SessionOwnerLease {
            _file: file,
            dir: dir.to_path_buf(),
            session_id: session_id.to_string(),
            write_mu: Mutex::new(()),
            state: Mutex::new(LeaseState::default()),
        })),
        Err(e) if e.kind() == ErrorKind::WouldBlock => Err(OwnerAcquireError::Busy),
        Err(e) => Err(OwnerAcquireError::Io(format!("lock session: {e}"))),
    }
}

pub fn try_acquire_session_owner(
    session_id: &str,
) -> Result<Arc<SessionOwnerLease>, OwnerAcquireError> {
    try_acquire_session_owner_in_dir(&sessions_dir(), session_id)
}

#[cfg(test)]
#[derive(Debug, Clone, Deserialize)]
pub struct RecoverySnapshot {
    pub meta: SessionIndexEntry,
    pub hidden_earlier_turns: usize,
    pub turns: Vec<TurnState>,
    pub saved_at: u64,
}

#[derive(Serialize)]
struct RecoverySnapshotRef<'a> {
    meta: &'a SessionIndexEntry,
    hidden_earlier_turns: usize,
    turns: Vec<DiskTurnRef<'a>>,
    saved_at: u64,
}

fn create_unique_private_dir(
    base: &Path,
    prefix: &str,
    stem: &str,
    ts: u64,
) -> Result<PathBuf, String> {
    static DIR_SEQ: AtomicU64 = AtomicU64::new(0);
    for _ in 0..32 {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("{prefix}{stem}-{}-{ts}-{seq}", std::process::id()));
        match DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {
                let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
                return Ok(dir);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("create recovery dir {}: {e}", dir.display())),
        }
    }
    Err("could not allocate unique recovery directory".into())
}

fn write_recovery_copy_in_dir(
    dir: &Path,
    meta: &SessionIndexEntry,
    turns: &[TurnState],
    hidden_earlier_turns: usize,
) -> Result<PathBuf, String> {
    let saved_at = now_secs();
    let snap = RecoverySnapshotRef {
        meta,
        hidden_earlier_turns,
        turns: turns.iter().map(DiskTurnRef::from_turn).collect(),
        saved_at,
    };
    let bytes = serde_json::to_vec_pretty(&snap).map_err(|e| e.to_string())?;
    let stem = session_stem(&meta.session_id);
    let primary_root = dir.join("recovery");
    if ensure_private_dir(&primary_root).is_ok() {
        if let Ok(rec_dir) = create_unique_private_dir(&primary_root, "", &stem, saved_at) {
            let primary = rec_dir.join(format!("{stem}.recovery.json"));
            if write_atomic(&primary, &bytes).is_ok() {
                return Ok(primary);
            }
            let _ = fs::remove_dir_all(&rec_dir);
        }
    }
    let fallback_dir =
        create_unique_private_dir(&std::env::temp_dir(), "eixo-recovery-", &stem, saved_at)?;
    let fallback = fallback_dir.join(format!("{stem}.recovery.json"));
    if let Err(e) = write_atomic(&fallback, &bytes) {
        let _ = fs::remove_dir_all(&fallback_dir);
        return Err(e);
    }
    Ok(fallback)
}

/// Writes an emergency recovery snapshot when a normal shutdown save fails.
pub fn write_recovery_copy(
    meta: &SessionIndexEntry,
    turns: &[TurnState],
    hidden_earlier_turns: usize,
) -> Result<PathBuf, String> {
    write_recovery_copy_in_dir(&sessions_dir(), meta, turns, hidden_earlier_turns)
}

fn cap_persisted_detail(s: &str, max_bytes: usize) -> Cow<'_, str> {
    if s.len() <= max_bytes {
        return Cow::Borrowed(s);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + 24);
    out.push_str(&s[..end]);
    out.push_str("\n…[truncated on disk]");
    Cow::Owned(out)
}

#[derive(Serialize)]
struct DiskToolRef<'a> {
    id: &'a str,
    item_type: &'a str,
    status: &'a str,
    label: &'a str,
    action_kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_path: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    viewed_image_path: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    viewed_image_size: Option<(u32, u32)>,
    has_detail: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail_preview: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expanded_input: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expanded_output: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expanded_diff: Option<Cow<'a, str>>,
    live_running: bool,
    truncated: bool,
}

impl<'a> DiskToolRef<'a> {
    fn from_tool(tl: &'a ToolItemState) -> Self {
        let expanded_input = tl.expanded_input.as_deref().and_then(|v| {
            // Skip persisting expanded_input when it simply repeats `command` or `label`.
            if tl.command.as_deref() == Some(v) || tl.label == v {
                None
            } else {
                Some(cap_persisted_detail(v, MAX_PERSISTED_TOOL_DETAIL_BYTES))
            }
        });
        Self {
            id: &tl.id,
            item_type: &tl.item_type,
            status: &tl.status,
            label: &tl.label,
            action_kind: &tl.action_kind,
            file_path: tl.file_path.as_deref(),
            command: tl.command.as_deref(),
            exit_code: tl.exit_code,
            viewed_image_path: tl.viewed_image_path.as_deref(),
            viewed_image_size: tl.viewed_image_size,
            has_detail: tl.has_detail,
            detail_preview: tl.detail_preview.as_deref(),
            expanded_input,
            expanded_output: tl
                .expanded_output
                .as_deref()
                .map(|v| cap_persisted_detail(v, MAX_PERSISTED_TOOL_DETAIL_BYTES)),
            expanded_diff: tl
                .expanded_diff
                .as_deref()
                .map(|v| cap_persisted_detail(v, MAX_PERSISTED_TOOL_DETAIL_BYTES)),
            live_running: tl.live_running,
            truncated: tl.truncated,
        }
    }
}

#[derive(Serialize)]
struct DiskTurnRef<'a> {
    id: &'a str,
    user_prompt: &'a str,
    user_prompt_expanded: bool,
    #[serde(skip_serializing_if = "slice_is_empty")]
    attachments: &'a [Attachment],
    #[serde(skip_serializing_if = "str::is_empty")]
    reasoning: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    reasoning_summary: &'a str,
    tools: Vec<DiskToolRef<'a>>,
    #[serde(skip_serializing_if = "slice_is_empty")]
    work_timeline: &'a [WorkTimelineEntry],
    #[serde(skip_serializing_if = "str::is_empty")]
    group_summary: &'a str,
    assistant_items: &'a [(String, String)],
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    retained_assistant_ids: &'a BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    media_sizes: &'a BTreeMap<String, (u32, u32)>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    media_sources: &'a BTreeMap<u32, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    proposed_plan: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    completed: bool,
    status: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    expanded_override: Option<bool>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    expanded_batches: &'a BTreeMap<usize, bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    harness: Option<&'a str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    team_reports: &'a str,
}

fn slice_is_empty<T>(s: &[T]) -> bool {
    s.is_empty()
}

impl<'a> DiskTurnRef<'a> {
    fn from_turn(turn: &'a TurnState) -> Self {
        let has_timeline_thought = turn
            .work_timeline
            .iter()
            .any(|e| matches!(e, WorkTimelineEntry::Thought { .. }));
        Self {
            id: &turn.id,
            user_prompt: &turn.user_prompt,
            user_prompt_expanded: turn.user_prompt_expanded,
            attachments: &turn.attachments,
            reasoning: if has_timeline_thought {
                ""
            } else {
                &turn.reasoning
            },
            reasoning_summary: &turn.reasoning_summary,
            tools: turn.tools.iter().map(DiskToolRef::from_tool).collect(),
            work_timeline: &turn.work_timeline,
            group_summary: &turn.group_summary,
            assistant_items: &turn.assistant_items,
            retained_assistant_ids: &turn.retained_assistant_ids,
            media_sizes: &turn.media_sizes,
            media_sources: &turn.media_sources,
            proposed_plan: turn.proposed_plan.as_deref(),
            error: turn.error.as_deref(),
            completed: turn.completed,
            status: &turn.status,
            expanded_override: turn.expanded_override,
            expanded_batches: &turn.expanded_batches,
            harness: turn.harness.as_deref(),
            team_reports: &turn.team_reports,
        }
    }
}

fn write_turn_json_for_disk(buf: &mut Vec<u8>, turn: &TurnState) -> Result<(), String> {
    let disk_ref = DiskTurnRef::from_turn(turn);
    serde_json::to_writer(&mut *buf, &disk_ref).map_err(|e| e.to_string())?;
    buf.push(b'\n');
    Ok(())
}

/// Saves the turns on screen after the first `hidden_earlier` turns of the file.
/// Caller must hold the session's exclusive `SessionOwnerLease` (or be in an isolated test).
/// Rejects missing or truncated hidden prefixes before replacing the transcript.
fn save_turns_under_lease(
    dir: &Path,
    meta: &SessionIndexEntry,
    visible_turns: &[TurnState],
    hidden_earlier: usize,
) -> Result<usize, String> {
    ensure_private_dir(dir)?;
    let path = session_file_in_dir(dir, &meta.session_id);
    let mut buf = Vec::with_capacity((hidden_earlier + visible_turns.len()) * 1024);
    let mut turn_count = visible_turns.len();
    if hidden_earlier > 0 {
        let Some(raw) = read_if_exists(&path)? else {
            return Err(format!(
                "cannot preserve {hidden_earlier} hidden earlier turn(s): transcript file is missing"
            ));
        };
        let mut preserved = 0usize;
        for line in turn_lines(&raw).take(hidden_earlier) {
            buf.extend_from_slice(line);
            buf.push(b'\n');
            preserved += 1;
        }
        if preserved < hidden_earlier {
            return Err(format!(
                "cannot preserve {hidden_earlier} hidden earlier turn(s): file only has {preserved}"
            ));
        }
        turn_count += preserved;
    }
    for turn in visible_turns {
        write_turn_json_for_disk(&mut buf, turn)?;
    }
    write_atomic(&path, &buf)?;
    if !meta.unlisted {
        upsert_index_in_dir(
            dir,
            SessionIndexEntry {
                updated_at: now_secs(),
                turn_count,
                ..meta.clone()
            },
        )
        .map_err(|e| format!("saved transcript, but failed to update session index: {e}"))?;
    }
    Ok(turn_count)
}

#[cfg(test)]
fn save_turns_in_dir(
    dir: &Path,
    meta: &SessionIndexEntry,
    visible_turns: &[TurnState],
    hidden_earlier: usize,
) -> Result<(), String> {
    save_turns_under_lease(dir, meta, visible_turns, hidden_earlier).map(|_| ())
}

fn turn_lines(raw: &[u8]) -> impl Iterator<Item = &[u8]> {
    raw.split(|b| *b == b'\n')
        .filter(|line| !line.trim_ascii().is_empty())
}

#[cfg(test)]
pub fn save_turns_preserving_hidden(
    meta: &SessionIndexEntry,
    visible_turns: &[TurnState],
    hidden_earlier: usize,
) -> Result<(), String> {
    save_turns_in_dir(&sessions_dir(), meta, visible_turns, hidden_earlier)
}

struct QueuedSave {
    lease: Arc<SessionOwnerLease>,
    seq: u64,
    meta: SessionIndexEntry,
    turns: Vec<TurnState>,
    hidden_earlier: usize,
}

enum HistoryWriteJob {
    Save(Box<QueuedSave>),
    Flush(mpsc::SyncSender<()>),
}

fn history_writer_tx() -> &'static mpsc::Sender<HistoryWriteJob> {
    static TX: OnceLock<mpsc::Sender<HistoryWriteJob>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<HistoryWriteJob>();
        let _ = std::thread::Builder::new()
            .name("eixo-history-writer".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    // Per-session ordered queue: a newer save replaces the previous pending save
                    // ONLY for the exact same lease when `new.hidden_earlier <= prev.hidden_earlier`.
                    // When `hidden_earlier` grew (turn eviction), the earlier save holds the evicted
                    // turns and MUST hit disk before the later save reads them back.
                    let mut pending: HashMap<String, Vec<QueuedSave>> = HashMap::new();
                    let mut flushers: Vec<mpsc::SyncSender<()>> = Vec::new();
                    let mut ingest = |job: HistoryWriteJob| match job {
                        HistoryWriteJob::Save(save) => {
                            let queue = pending.entry(save.meta.session_id.clone()).or_default();
                            if let Some(last) = queue.last_mut() {
                                if Arc::ptr_eq(&last.lease, &save.lease)
                                    && save.hidden_earlier <= last.hidden_earlier
                                {
                                    last.lease.dec_in_flight();
                                    *last = *save;
                                    return;
                                }
                            }
                            queue.push(*save);
                        }
                        HistoryWriteJob::Flush(done) => {
                            flushers.push(done);
                        }
                    };
                    ingest(first);
                    while let Ok(more) = rx.try_recv() {
                        ingest(more);
                    }
                    for (_, queue) in pending {
                        let mut iter = queue.into_iter();
                        while let Some(job) = iter.next() {
                            let _write_guard =
                                job.lease.write_mu.lock().unwrap_or_else(|e| e.into_inner());
                            let superseded = job.seq
                                < job
                                    .lease
                                    .state
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .last_applied_seq;
                            if superseded {
                                job.lease.dec_in_flight();
                                continue;
                            }
                            let res = save_turns_under_lease(
                                &job.lease.dir,
                                &job.meta,
                                &job.turns,
                                job.hidden_earlier,
                            );
                            job.lease.record_result(job.seq, &res, true);
                            if res.is_err() {
                                // Keep errors local to this lease; drop dependent later jobs on the same lease.
                                for skipped in iter {
                                    if Arc::ptr_eq(&skipped.lease, &job.lease) {
                                        skipped.lease.dec_in_flight();
                                    } else {
                                        let _g = skipped
                                            .lease
                                            .write_mu
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        let r = save_turns_under_lease(
                                            &skipped.lease.dir,
                                            &skipped.meta,
                                            &skipped.turns,
                                            skipped.hidden_earlier,
                                        );
                                        skipped.lease.record_result(skipped.seq, &r, true);
                                    }
                                }
                                break;
                            }
                        }
                    }
                    for done in flushers {
                        let _ = done.send(());
                    }
                }
            });
        tx
    })
}

/// Blocks until all queued async history saves have completed.
pub fn flush_history_writer_checked() -> Result<(), String> {
    let (done_tx, done_rx) = mpsc::sync_channel(1);
    history_writer_tx()
        .send(HistoryWriteJob::Flush(done_tx))
        .map_err(|_| "history writer thread is not running".to_string())?;
    match done_rx.recv_timeout(std::time::Duration::from_secs(3)) {
        Ok(()) => Ok(()),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err("timed out waiting for history writer to flush".into())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err("history writer disconnected before flush completed".into())
        }
    }
}

/// Blocks until all queued async history saves have been flushed to disk.
pub fn flush_history_writer() {
    let _ = flush_history_writer_checked();
}

fn migrate_session_id_in_dir(
    dir: &Path,
    old_session_id: &str,
    new_session_id: &str,
) -> Result<(), String> {
    if old_session_id.is_empty() || new_session_id.is_empty() || old_session_id == new_session_id {
        return Ok(());
    }
    ensure_private_dir(dir)?;
    let old_path = session_file_in_dir(dir, old_session_id);
    let new_path = session_file_in_dir(dir, new_session_id);
    if old_path.is_file() && !new_path.is_file() {
        fs::rename(&old_path, &new_path).map_err(|e| format!("migrate transcript: {e}"))?;
    } else if old_path.is_file() {
        let _ = fs::remove_file(&old_path);
    }
    update_index(dir, |items| {
        items.retain(|e| e.session_id != old_session_id)
    })
}

/// Deletes the turns of an executor that was closed.
pub fn forget_session(session_id: String) {
    std::thread::spawn(move || {
        flush_history_writer();
        let _ = fs::remove_file(session_file_in_dir(&sessions_dir(), &session_id));
    });
}

fn copy_session_turns_in_dir(
    dir: &Path,
    old_session_id: &str,
    new_session_id: &str,
    expected_min_turns: usize,
) -> Result<(), String> {
    if old_session_id.is_empty() || new_session_id.is_empty() || old_session_id == new_session_id {
        return Ok(());
    }
    ensure_private_dir(dir)?;
    let old_path = session_file_in_dir(dir, old_session_id);
    let new_path = session_file_in_dir(dir, new_session_id);
    let raw = match read_if_exists(&old_path)? {
        Some(bytes) => bytes,
        None => {
            if expected_min_turns > 0 {
                return Err(format!(
                    "cannot fork session: source transcript is missing ({expected_min_turns} hidden turn(s) expected)"
                ));
            }
            return Ok(());
        }
    };
    let found = turn_lines(&raw).count();
    if found < expected_min_turns {
        return Err(format!(
            "cannot fork session: source transcript only has {found} turn(s), expected at least {expected_min_turns}"
        ));
    }
    write_atomic(&new_path, &raw)
}

/// Gives a forked session its own atomic copy of the turns so far, including those not on screen,
/// and acquires the exclusive ownership lease for the new session.
pub fn copy_session_turns(
    old_lease: Option<&SessionOwnerLease>,
    old_session_id: &str,
    new_session_id: &str,
    expected_min_turns: usize,
) -> Result<Arc<SessionOwnerLease>, String> {
    flush_history_writer_checked()?;
    if let Some(lease) = old_lease {
        if let Some(err) = lease.last_error() {
            return Err(err);
        }
    }
    let dir = sessions_dir();
    let new_lease =
        try_acquire_session_owner_in_dir(&dir, new_session_id).map_err(|e| match e {
            OwnerAcquireError::Busy => format!("session {new_session_id} is already open"),
            OwnerAcquireError::Io(msg) => msg,
        })?;
    copy_session_turns_in_dir(&dir, old_session_id, new_session_id, expected_min_turns)?;
    new_lease.note_durable_turns(expected_min_turns);
    Ok(new_lease)
}

/// Migrates a session's stored history file and removes the superseded index entry
/// when a harness switch changed the session ID on an older bridge daemon.
pub fn migrate_session_id(
    old_lease: Option<&SessionOwnerLease>,
    old_session_id: &str,
    new_session_id: &str,
) -> Result<Arc<SessionOwnerLease>, String> {
    flush_history_writer_checked()?;
    if let Some(lease) = old_lease {
        if let Some(err) = lease.last_error() {
            return Err(err);
        }
    }
    let dir = sessions_dir();
    let new_lease =
        try_acquire_session_owner_in_dir(&dir, new_session_id).map_err(|e| match e {
            OwnerAcquireError::Busy => format!("session {new_session_id} is already open"),
            OwnerAcquireError::Io(msg) => msg,
        })?;
    migrate_session_id_in_dir(&dir, old_session_id, new_session_id)?;
    Ok(new_lease)
}

/// Reads `count` turns from `start` on. Also tells how many turns precede them.
/// Turns that cannot be read are left out, and the file is backed up before a save drops them.
fn load_turns_in_dir(
    dir: &Path,
    session_id: &str,
    range: impl FnOnce(usize) -> std::ops::Range<usize>,
) -> Result<(Vec<TurnState>, usize), String> {
    let path = session_file_in_dir(dir, session_id);
    let raw = read_if_exists(&path)?.unwrap_or_default();
    let lines: Vec<&[u8]> = turn_lines(&raw).collect();
    let range = range(lines.len());
    let lines = lines.get(range.clone()).unwrap_or_default();
    let turns: Vec<TurnState> = lines
        .iter()
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect();
    if turns.len() < lines.len() {
        back_up(&path);
    }
    Ok((turns, range.start))
}

/// The turns from `start` up to `end`.
pub fn load_turn_range(
    session_id: &str,
    start: usize,
    end: usize,
) -> Result<Vec<TurnState>, String> {
    flush_history_writer();
    let range = |total: usize| start.min(total)..end.min(total);
    load_turns_in_dir(&sessions_dir(), session_id, range).map(|(turns, _)| turns)
}

pub fn load_hidden_prefix(session_id: &str, count: usize) -> Vec<TurnState> {
    load_turn_range(session_id, 0, count).unwrap_or_default()
}

/// The last `window` turns, and how many there are before them.
pub fn load_turns_windowed(
    session_id: &str,
    window: usize,
) -> Result<(Vec<TurnState>, usize), String> {
    let range = |total: usize| total.saturating_sub(window)..total;
    load_turns_in_dir(&sessions_dir(), session_id, range)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_in_dir(dir: &Path, id: &str, range: std::ops::Range<usize>) -> Vec<TurnState> {
        let range = |total: usize| range.start.min(total)..range.end.min(total);
        load_turns_in_dir(dir, id, range).unwrap().0
    }

    #[test]
    fn a_damaged_file_is_never_replaced_without_a_copy() {
        let dir = std::env::temp_dir().join(format!("eixo_hist_damage_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let meta = |id: &str| SessionIndexEntry {
            session_id: id.into(),
            cwd: "/tmp".into(),
            ..Default::default()
        };
        let turn = |n: usize| TurnState::new(format!("t-{n}"), format!("prompt {n}"));
        save_turns_in_dir(&dir, &meta("s-a"), &[turn(1), turn(2), turn(3)], 0).unwrap();
        save_turns_in_dir(&dir, &meta("s-b"), &[turn(1)], 0).unwrap();

        // One entry from another version, and one turn with bytes that are not text.
        let index = dir.join("index.json");
        let text = fs::read_to_string(&index).unwrap();
        fs::write(&index, text.replacen('[', "[{\"session_id\": 7},", 1)).unwrap();
        let file = session_file_in_dir(&dir, "s-a");
        let mut lines = fs::read(&file).unwrap();
        lines.splice(0..0, *b"\xff\xfe broken\n");
        fs::write(&file, &lines).unwrap();

        assert_eq!(load_index_in_dir(&dir).len(), 2);
        let (turns, hidden) = load_turns_in_dir(&dir, "s-a", |n| n - 2..n).unwrap();
        assert_eq!((turns.len(), hidden), (2, 2));
        save_turns_in_dir(&dir, &meta("s-a"), &turns, hidden).unwrap();
        assert_eq!(
            fs::read(&file).unwrap()[..2],
            *b"\xff\xfe",
            "kept, since it is hidden"
        );
        assert_eq!(load_in_dir(&dir, "s-a", 0..9).len(), 3);
        assert!(file.with_extension("jsonl.bak").is_file());
        assert!(dir.join("index.json.bak").is_file());

        // A file that cannot be read at all is left alone.
        fs::remove_file(&index).unwrap();
        fs::create_dir(&index).unwrap();
        assert!(save_turns_in_dir(&dir, &meta("s-c"), &[turn(1)], 0).is_err());
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(load_turns_in_dir(&dir, "s-a", |n| 0..n).is_err());
        assert!(save_turns_in_dir(&dir, &meta("s-a"), &[turn(4)], 3).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_index_keeps_as_many_sessions_as_the_settings_say() {
        let dir = std::env::temp_dir().join(format!("eixo_hist_limit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let save = |n: usize, keep_sessions| {
            let meta = SessionIndexEntry {
                session_id: format!("s-{n}"),
                cwd: "/tmp".into(),
                updated_at: n as u64,
                keep_sessions,
                ..Default::default()
            };
            let turn = TurnState::new("t-1".into(), "prompt".into());
            save_turns_in_dir(&dir, &meta, &[turn], 0).unwrap();
        };
        (1..=250).for_each(|n| save(n, 0));
        assert_eq!(load_index_in_dir(&dir).len(), 250);
        save(251, 3);
        let kept: Vec<String> = load_index_in_dir(&dir)
            .into_iter()
            .map(|e| e.session_id)
            .collect();
        assert_eq!(kept, ["s-251", "s-250", "s-249"]);
        assert!(session_file_in_dir(&dir, "s-1").is_file());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn jsonl_roundtrip_and_bounded_window() {
        let tmp_dir = std::env::temp_dir().join(format!("eixo_hist_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let file = tmp_dir.join("s1.jsonl");
        let mut content = String::new();
        for i in 0..25 {
            let t = TurnState::new(format!("t-{i}"), format!("prompt {i}"));
            content.push_str(&serde_json::to_string(&t).unwrap());
            content.push('\n');
        }
        fs::write(&file, content).unwrap();
        let all: Vec<TurnState> = fs::read_to_string(&file)
            .unwrap()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        assert_eq!(all.len(), 25);
        let hidden = all.len() - DEFAULT_RESUME_WINDOW_TURNS;
        let tail: Vec<_> = all.into_iter().skip(hidden).collect();
        assert_eq!(tail.len(), 20);
        assert_eq!(tail[0].user_prompt, "prompt 5");
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn session_file_strips_path_traversal() {
        let p = session_file_in_dir(Path::new("/x"), "../../etc/passwd");
        let name = p.file_name().unwrap().to_str().unwrap();
        assert!(!name.contains('/') && !name.contains(".."));
        assert_eq!(name, "etcpasswd.jsonl");
    }

    #[test]
    fn preserving_hidden_keeps_all_turns() {
        let tmp_dir = std::env::temp_dir().join(format!("eixo_hist_keep_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let sid = "keep-test";
        let initial: Vec<TurnState> = (0..25)
            .map(|i| TurnState::new(format!("t-{i}"), format!("prompt {i}")))
            .collect();
        let meta = SessionIndexEntry {
            session_id: sid.into(),
            harness: "antigravity".into(),
            model: "gemini-4-neon".into(),
            cwd: "/tmp".into(),
            title: "Keep".into(),
            updated_at: 1,
            turn_count: 25,
            ..Default::default()
        };
        save_turns_in_dir(&tmp_dir, &meta, &initial, 0).unwrap();
        let mut window: Vec<TurnState> = initial.into_iter().skip(5).collect();
        window.push(TurnState::new("t-25".into(), "prompt 25".into()));
        save_turns_in_dir(&tmp_dir, &meta, &window, 5).unwrap();
        let raw = fs::read_to_string(session_file_in_dir(&tmp_dir, sid)).unwrap();
        let all: Vec<TurnState> = raw
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        assert_eq!(all.len(), 26);
        assert_eq!(all[0].user_prompt, "prompt 0");
        assert_eq!(all[25].user_prompt, "prompt 25");
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn switching_harness_and_model_keeps_single_index_entry() {
        let tmp_dir = std::env::temp_dir().join(format!("eixo_hist_single_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        let turns = vec![TurnState::new("t-1".into(), "Fix overlay".into())];
        let mut meta = SessionIndexEntry {
            session_id: "s-one".into(),
            harness: "antigravity".into(),
            model: "gemini-4-neon".into(),
            effort: Some("high".into()),
            cwd: "/tmp/proj".into(),
            title: "Fix overlay".into(),
            native_thread_id: Some("native-1".into()),
            updated_at: 100,
            turn_count: 1,
            used_tokens: Some(42_000),
            context_window: Some(200_000),
            ..Default::default()
        };
        save_turns_in_dir(&tmp_dir, &meta, &turns, 0).unwrap();

        // Update harness + model on the same session_id (normal bridge behavior).
        meta.harness = "codex".into();
        meta.model = "gpt-6.2-sol".into();
        meta.effort = None;
        save_turns_in_dir(&tmp_dir, &meta, &turns, 0).unwrap();
        let idx = load_index_in_dir(&tmp_dir);
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].session_id, "s-one");
        assert_eq!(idx[0].harness, "codex");
        assert_eq!(idx[0].model, "gpt-6.2-sol");

        // Fallback migration if an older daemon minted a new session_id on harness switch.
        migrate_session_id_in_dir(&tmp_dir, "s-one", "s-two").unwrap();
        meta.session_id = "s-two".into();
        meta.harness = "claudeAgent".into();
        meta.model = "claude-opus-4-6".into();
        save_turns_in_dir(&tmp_dir, &meta, &turns, 0).unwrap();
        let idx2 = load_index_in_dir(&tmp_dir);
        assert_eq!(idx2.len(), 1);
        assert_eq!(idx2[0].session_id, "s-two");
        assert_eq!(idx2[0].harness, "claudeAgent");
        assert_eq!(idx2[0].model, "claude-opus-4-6");
        assert!(!session_file_in_dir(&tmp_dir, "s-one").exists());
        assert!(session_file_in_dir(&tmp_dir, "s-two").exists());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn load_turn_range_streams_exact_slice_without_loading_whole_file() {
        let tmp_dir = std::env::temp_dir().join(format!("eixo_hist_range_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        let turns: Vec<TurnState> = (0..30)
            .map(|i| TurnState::new(format!("t-{i}"), format!("prompt {i}")))
            .collect();
        let meta = SessionIndexEntry {
            session_id: "s-range".into(),
            harness: "antigravity".into(),
            model: "gemini-4-neon".into(),
            cwd: "/tmp".into(),
            title: "Range".into(),
            updated_at: 1,
            turn_count: 30,
            ..Default::default()
        };
        save_turns_in_dir(&tmp_dir, &meta, &turns, 0).unwrap();

        let mid = load_in_dir(&tmp_dir, "s-range", 10..15);
        assert_eq!(mid.len(), 5);
        assert_eq!(mid[0].id, "t-10");
        assert_eq!(mid[4].id, "t-14");

        let tail = load_in_dir(&tmp_dir, "s-range", 27..37);
        assert_eq!(tail.len(), 3);
        assert_eq!(tail[0].id, "t-27");
        assert_eq!(tail[2].id, "t-29");

        assert!(load_in_dir(&tmp_dir, "s-range", 50..55).is_empty());
        assert!(load_in_dir(&tmp_dir, "s-range", 0..0).is_empty());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cwd_scoping_isolates_folders_and_worktrees_and_normalizes_paths() {
        let tmp_dir = std::env::temp_dir().join(format!("eixo_hist_cwd_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let repo_dir = tmp_dir.join("repo");
        let worktree_dir = tmp_dir.join("repo-wt");
        let other_dir = tmp_dir.join("other");
        let link_dir = tmp_dir.join("repo-link");
        fs::create_dir_all(&repo_dir).unwrap();
        fs::create_dir_all(&worktree_dir).unwrap();
        fs::create_dir_all(&other_dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&repo_dir, &link_dir).unwrap();

        let make_entry = |sid: &str, cwd: &Path, title: &str| SessionIndexEntry {
            session_id: sid.into(),
            harness: "antigravity".into(),
            model: "gemini-4-neon".into(),
            cwd: cwd.to_string_lossy().to_string(),
            title: title.into(),
            updated_at: 1,
            turn_count: 1,
            ..Default::default()
        };

        let turns = vec![TurnState::new("t-1".into(), "hi".into())];
        save_turns_in_dir(
            &tmp_dir,
            &make_entry("s-repo", &repo_dir, "Main repo"),
            &turns,
            0,
        )
        .unwrap();
        save_turns_in_dir(
            &tmp_dir,
            &make_entry("s-wt", &worktree_dir, "Worktree"),
            &turns,
            0,
        )
        .unwrap();
        save_turns_in_dir(
            &tmp_dir,
            &make_entry("s-other", &other_dir, "Other"),
            &turns,
            0,
        )
        .unwrap();

        let repo_str = repo_dir.to_string_lossy().to_string();
        let wt_str = worktree_dir.to_string_lossy().to_string();
        let repo_trailing = format!("{repo_str}/");

        let repo_sessions = load_index_for_cwd_in_dir(&tmp_dir, &repo_str);
        assert_eq!(repo_sessions.len(), 1);
        assert_eq!(repo_sessions[0].session_id, "s-repo");

        // Trailing slash still matches the same folder.
        let repo_trailing_sessions = load_index_for_cwd_in_dir(&tmp_dir, &repo_trailing);
        assert_eq!(repo_trailing_sessions.len(), 1);
        assert_eq!(repo_trailing_sessions[0].session_id, "s-repo");

        // Symlink to the same folder matches.
        #[cfg(unix)]
        {
            let link_str = link_dir.to_string_lossy().to_string();
            let link_sessions = load_index_for_cwd_in_dir(&tmp_dir, &link_str);
            assert_eq!(link_sessions.len(), 1);
            assert_eq!(link_sessions[0].session_id, "s-repo");
        }

        // Sibling worktree only sees its own sessions, never the main repo's.
        let wt_sessions = load_index_for_cwd_in_dir(&tmp_dir, &wt_str);
        assert_eq!(wt_sessions.len(), 1);
        assert_eq!(wt_sessions[0].session_id, "s-wt");

        // Direct ID lookup is also scoped to cwd.
        assert!(find_session_for_cwd_in_dir(&tmp_dir, "s-wt", &wt_str).is_some());
        assert!(find_session_for_cwd_in_dir(&tmp_dir, "s-repo", &wt_str).is_none());
        assert!(find_session_for_cwd_in_dir(&tmp_dir, "s-other", &repo_str).is_none());
        assert!(find_session_for_cwd_in_dir(&tmp_dir, "", &repo_str).is_none());

        // Non-existent / virtual paths still match by exact normalized string.
        assert!(cwd_matches("/virtual/proj/", "/virtual/proj"));
        assert!(!cwd_matches("/virtual/proj", "/virtual/proj-wt"));
        assert!(!cwd_matches("", ""));

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn compact_disk_serialization_dedups_reasoning_omits_live_output_and_caps_details() {
        let tmp_dir =
            std::env::temp_dir().join(format!("eixo_hist_compact_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        let mut turn = TurnState::new("t-compact".into(), "Check logs".into());
        turn.record_reasoning(
            "th-1",
            "Deep thought content",
            None,
            "Deep thought",
            true,
            Some(1),
        );
        // Even if legacy `reasoning` was populated alongside work_timeline, disk omits the duplicate.
        turn.reasoning = "Duplicate reasoning that should not be saved".into();
        turn.tools.push(crate::state::app::ToolItemState {
            id: "tool-1".into(),
            item_type: "command_execution".into(),
            status: "completed".into(),
            label: "cargo test".into(),
            action_kind: "command".into(),
            file_path: None,
            command: Some("cargo test".into()),
            exit_code: Some(0),
            viewed_image_path: None,
            viewed_image_size: None,
            has_detail: true,
            detail_preview: Some("ok".into()),
            expanded_input: Some("cargo test".into()), // duplicates `command` -> omitted on disk
            expanded_output: Some("X".repeat(5_000)),  // capped at 1KB on disk
            expanded_diff: None,
            live_output: "ephemeral live stream".into(), // omitted on disk
            live_running: false,
            truncated: false,
        });
        let meta = SessionIndexEntry {
            session_id: "s-compact".into(),
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
            cwd: "/tmp".into(),
            title: "Compact".into(),
            updated_at: 1,
            turn_count: 1,
            ..Default::default()
        };
        save_turns_in_dir(&tmp_dir, &meta, &[turn], 0).unwrap();

        let raw = fs::read_to_string(session_file_in_dir(&tmp_dir, "s-compact")).unwrap();
        assert!(!raw.contains("Duplicate reasoning"));
        assert!(!raw.contains("ephemeral live stream"));
        assert!(!raw.contains("\"expanded_input\""));
        assert!(raw.contains("truncated on disk"));

        let loaded = load_in_dir(&tmp_dir, "s-compact", 0..1);
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded[0].all_thoughts_text().as_deref(),
            Some("Deep thought content")
        );
        assert!(loaded[0].tools[0].live_output.is_empty());
        assert!(loaded[0].tools[0].expanded_output.as_deref().unwrap().len() < 1_100);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn session_index_preserves_modes_and_acp_agent_id_with_backward_compat() {
        let tmp_dir = std::env::temp_dir().join(format!("eixo_hist_modes_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        let meta = SessionIndexEntry {
            session_id: "s-modes".into(),
            harness: "acpRegistry".into(),
            model: "default".into(),
            cwd: "/tmp".into(),
            title: "ACP plan session".into(),
            native_thread_id: Some("native-acp-1".into()),
            acp_agent_id: Some("goose".into()),
            interaction_mode: Some("plan".into()),
            runtime_mode: Some("approval-required".into()),
            updated_at: 42,
            turn_count: 1,
            ..Default::default()
        };
        let turns = vec![TurnState::new("t-1".into(), "plan it".into())];
        save_turns_in_dir(&tmp_dir, &meta, &turns, 0).unwrap();

        let loaded = find_session_for_cwd_in_dir(&tmp_dir, "s-modes", "/tmp").unwrap();
        assert_eq!(loaded.acp_agent_id.as_deref(), Some("goose"));
        assert_eq!(loaded.interaction_mode.as_deref(), Some("plan"));
        assert_eq!(loaded.runtime_mode.as_deref(), Some("approval-required"));

        // Older index.json entries without the new fields still deserialize cleanly.
        let legacy_json = r#"{"session_id":"s-old","harness":"codex","model":"gpt-5","cwd":"/tmp","title":"Old","updated_at":1,"turn_count":1}"#;
        let legacy: SessionIndexEntry = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.session_id, "s-old");
        assert_eq!(legacy.acp_agent_id, None);
        assert_eq!(legacy.interaction_mode, None);
        assert_eq!(legacy.runtime_mode, None);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn unlisted_sessions_write_turns_without_entering_resume_index() {
        let tmp_dir =
            std::env::temp_dir().join(format!("eixo_hist_unlisted_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        let main = SessionIndexEntry {
            session_id: "s-main".into(),
            harness: "claudeAgent".into(),
            model: "claude-sonnet-4-6".into(),
            cwd: "/tmp/proj".into(),
            title: "Main session".into(),
            updated_at: 10,
            turn_count: 1,
            ..Default::default()
        };
        let worker = SessionIndexEntry {
            session_id: "w-exec-1".into(),
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
            cwd: "/tmp/proj".into(),
            title: "exec-1 · Inspect code".into(),
            updated_at: 20,
            turn_count: 1,
            unlisted: true,
            ..Default::default()
        };
        let turns = vec![TurnState::new("t-1".into(), "do work".into())];
        save_turns_in_dir(&tmp_dir, &main, &turns, 0).unwrap();
        save_turns_in_dir(&tmp_dir, &worker, &turns, 0).unwrap();

        let index = load_index_for_cwd_in_dir(&tmp_dir, "/tmp/proj");
        assert_eq!(index.len(), 1);
        assert_eq!(index[0].session_id, "s-main");
        assert!(find_session_for_cwd_in_dir(&tmp_dir, "w-exec-1", "/tmp/proj").is_none());
        assert_eq!(load_in_dir(&tmp_dir, "w-exec-1", 0..5).len(), 1);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    fn unique_test_dir(tag: &str) -> PathBuf {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "eixo_hist_{tag}_{}_{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn exclusive_lease_blocks_second_writer_keeps_async_jobs_scoped_and_supports_rewind() {
        let dir = unique_test_dir("lease_lifecycle");
        let meta = SessionIndexEntry {
            session_id: "s-shared".into(),
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
            cwd: "/tmp/proj".into(),
            title: "Shared".into(),
            ..Default::default()
        };
        let t1 = TurnState::new("t-1".into(), "first".into());
        let t2 = TurnState::new("t-2".into(), "second".into());
        let t3 = TurnState::new("t-3".into(), "third".into());

        let lease_a = try_acquire_session_owner_in_dir(&dir, "s-shared").unwrap();
        assert_eq!(lease_a.session_id(), "s-shared");
        // Second pane cannot acquire ownership while lease_a is held.
        assert_eq!(
            try_acquire_session_owner_in_dir(&dir, "s-shared").unwrap_err(),
            OwnerAcquireError::Busy
        );

        assert_eq!(
            lease_a
                .save_sync(&meta, std::slice::from_ref(&t1), 0)
                .unwrap(),
            1
        );
        assert_eq!(lease_a.durable_turns(), 1);

        // Queue async save and drop owner handle; cloned Arc in queued job keeps lease held until done.
        lease_a.save_async(meta.clone(), vec![t1.clone(), t2.clone()], 0);
        drop(lease_a);
        flush_history_writer_checked().unwrap();

        // Once queued async job finished and dropped its Arc, a new owner can acquire and reload.
        let lease_b = try_acquire_session_owner_in_dir(&dir, "s-shared").unwrap();
        let loaded = load_in_dir(&dir, "s-shared", 0..10);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[1].id, "t-2");
        lease_b.note_durable_turns(loaded.len());

        // New owner advances and then legitimately rewinds history.
        assert_eq!(
            lease_b.save_sync(&meta, &[t1.clone(), t2, t3], 0).unwrap(),
            3
        );
        assert_eq!(lease_b.save_sync(&meta, &[t1], 0).unwrap(), 1);
        assert_eq!(lease_b.durable_turns(), 1);
        assert_eq!(load_in_dir(&dir, "s-shared", 0..10).len(), 1);
        assert_eq!(
            find_session_for_cwd_in_dir(&dir, "s-shared", "/tmp/proj")
                .unwrap()
                .turn_count,
            1
        );

        drop(lease_b);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn short_or_missing_hidden_prefix_is_rejected_without_touching_file() {
        let dir = unique_test_dir("short_prefix");
        let meta = SessionIndexEntry {
            session_id: "s-prefix".into(),
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
            cwd: "/tmp/proj".into(),
            title: "Prefix".into(),
            ..Default::default()
        };
        let t1 = TurnState::new("t-1".into(), "first".into());
        let t4 = TurnState::new("t-4".into(), "fourth".into());

        // Save 1 turn.
        save_turns_in_dir(&dir, &meta, &[t1], 0).unwrap();
        let before = fs::read(session_file_in_dir(&dir, "s-prefix")).unwrap();

        // Request save expecting 3 hidden turns -> must fail and leave original file intact.
        let err = save_turns_in_dir(&dir, &meta, std::slice::from_ref(&t4), 3).unwrap_err();
        assert!(err.contains("only has 1"), "{err}");
        assert_eq!(
            fs::read(session_file_in_dir(&dir, "s-prefix")).unwrap(),
            before
        );
        assert_eq!(
            find_session_for_cwd_in_dir(&dir, "s-prefix", "/tmp/proj")
                .unwrap()
                .turn_count,
            1
        );

        // Missing file with hidden_earlier > 0 -> must fail and not create a file.
        let missing_meta = SessionIndexEntry {
            session_id: "s-missing".into(),
            ..meta
        };
        let err = save_turns_in_dir(&dir, &missing_meta, &[t4], 2).unwrap_err();
        assert!(err.contains("missing"), "{err}");
        assert!(!session_file_in_dir(&dir, "s-missing").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fork_copy_validates_prefix_and_copies_atomically() {
        let dir = unique_test_dir("fork_copy");
        let meta = SessionIndexEntry {
            session_id: "s-src".into(),
            cwd: "/tmp/proj".into(),
            ..Default::default()
        };
        // Missing source with expected hidden turns fails.
        assert!(copy_session_turns_in_dir(&dir, "s-src", "s-dst", 2).is_err());
        assert!(!session_file_in_dir(&dir, "s-dst").exists());

        // Short source (1 turn when 3 expected) fails.
        save_turns_in_dir(&dir, &meta, &[TurnState::new("t-1".into(), "p1".into())], 0).unwrap();
        assert!(copy_session_turns_in_dir(&dir, "s-src", "s-dst", 3).is_err());
        assert!(!session_file_in_dir(&dir, "s-dst").exists());

        // Valid source succeeds atomically.
        copy_session_turns_in_dir(&dir, "s-src", "s-dst", 1).unwrap();
        let copied = load_in_dir(&dir, "s-dst", 0..10);
        assert_eq!(copied.len(), 1);
        assert_eq!(copied[0].id, "t-1");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failure_between_transcript_and_index_preserves_complete_transcript_and_isolates_errors() {
        let dir = unique_test_dir("index_fail");
        let meta = SessionIndexEntry {
            session_id: "s-idx".into(),
            cwd: "/tmp/proj".into(),
            ..Default::default()
        };
        let other_meta = SessionIndexEntry {
            session_id: "s-other".into(),
            cwd: "/tmp/proj".into(),
            unlisted: true,
            ..Default::default()
        };
        let lease = try_acquire_session_owner_in_dir(&dir, "s-idx").unwrap();
        let other_lease = try_acquire_session_owner_in_dir(&dir, "s-other").unwrap();
        let t1 = TurnState::new("t-1".into(), "one".into());
        let t2 = TurnState::new("t-2".into(), "two".into());
        lease
            .save_sync(&meta, std::slice::from_ref(&t1), 0)
            .unwrap();

        // Break index.json by replacing it with a directory.
        let index = dir.join("index.json");
        fs::remove_file(&index).unwrap();
        fs::create_dir(&index).unwrap();

        let err = lease
            .save_sync(&meta, &[t1.clone(), t2.clone()], 0)
            .unwrap_err();
        assert!(err.contains("session index"), "{err}");
        assert!(lease.has_error());
        // Error stays local to `lease`; an unrelated session's lease is unaffected.
        assert!(!other_lease.has_error());
        other_lease
            .save_sync(&other_meta, std::slice::from_ref(&t1), 0)
            .unwrap();
        assert!(!other_lease.has_error());

        // Transcript on disk is already complete and atomic.
        let loaded = load_in_dir(&dir, "s-idx", 0..10);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[1].id, "t-2");

        // Fix index.json and retry -> succeeds cleanly and clears lease error.
        fs::remove_dir(&index).unwrap();
        assert_eq!(lease.save_sync(&meta, &[t1, t2], 0).unwrap(), 2);
        assert!(!lease.has_error());
        assert_eq!(
            find_session_for_cwd_in_dir(&dir, "s-idx", "/tmp/proj")
                .unwrap()
                .turn_count,
            2
        );

        drop(lease);
        drop(other_lease);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_copy_uses_private_temp_dir_caps_details_and_never_overwrites() {
        let dir = unique_test_dir("recovery_fb");
        // Put a regular file where sessions dir would be so primary write cannot create children.
        let broken_dir = dir.join("not-a-dir");
        fs::write(&broken_dir, b"x").unwrap();
        let meta = SessionIndexEntry {
            session_id: "s-rec".into(),
            cwd: "/tmp/proj".into(),
            ..Default::default()
        };
        let mut turn = TurnState::new("t-1".into(), "unsaved work".into());
        turn.tools.push(ToolItemState {
            id: "tool-1".into(),
            item_type: "command_execution".into(),
            status: "completed".into(),
            label: "cmd".into(),
            action_kind: "command".into(),
            expanded_output: Some("Y".repeat(5_000)),
            live_output: "ephemeral live".into(),
            ..Default::default()
        });
        let turns = vec![turn];

        // Primary path writes into unique private 0700 dirs under `<dir>/recovery/` without overwriting.
        let p_ok1 = write_recovery_copy_in_dir(&dir, &meta, &turns, 2).unwrap();
        let p_ok2 = write_recovery_copy_in_dir(&dir, &meta, &turns, 2).unwrap();
        assert_ne!(p_ok1, p_ok2);
        assert_ne!(p_ok1.parent(), p_ok2.parent());
        assert_eq!(
            fs::metadata(p_ok1.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );

        let p1 = write_recovery_copy_in_dir(&broken_dir, &meta, &turns, 2).unwrap();
        let p2 = write_recovery_copy_in_dir(&broken_dir, &meta, &turns, 2).unwrap();
        assert_ne!(p1, p2);
        assert_ne!(p1.parent(), p2.parent());
        assert!(p1.is_file() && p2.is_file());

        // Fallback parent directory is private 0700 and file is 0600.
        let parent_mode = fs::metadata(p1.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(parent_mode, 0o700);
        let file_mode = fs::metadata(&p1).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);

        // Recovery uses normal capped disk serialization.
        let raw = fs::read_to_string(&p1).unwrap();
        assert!(!raw.contains("ephemeral live"));
        assert!(raw.contains("truncated on disk"));
        let snap: RecoverySnapshot = serde_json::from_str(&raw).unwrap();
        assert_eq!(snap.meta.session_id, "s-rec");
        assert_eq!(snap.hidden_earlier_turns, 2);
        assert!(snap.saved_at > 0);
        assert_eq!(snap.turns.len(), 1);
        assert_eq!(snap.turns[0].user_prompt, "unsaved work");
        assert!(snap.turns[0].tools[0].live_output.is_empty());

        let _ = fs::remove_dir_all(p1.parent().unwrap());
        let _ = fs::remove_dir_all(p2.parent().unwrap());
        let _ = fs::remove_dir_all(&dir);
    }
}
