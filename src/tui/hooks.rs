//! Background tasks, subagents and the user hooks that show them.

use super::*;
use crate::posix_shell_quote;

fn escape_double_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '$' | '`' | '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn escape_single_quoted(s: &str) -> String {
    s.replace('\'', "'\\''")
}

fn is_shell_word_sep(c: char) -> bool {
    c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '\n')
}

fn escape_for_backticks(s: &str, outer_double_quoted: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '`' | '$') || (outer_double_quoted && c == '"') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Fills in the `{name}` placeholders of a hook as literal text for the shell.
///
/// - Unquoted `{name}` expands as one POSIX single-quoted word (`herdr open {path}`).
/// - A whole quoted placeholder (`viewer "{path}"` or `viewer '{path}'`) escapes once for that quote.
/// - A placeholder inside a multi-part quoted command (`tmux split-window "tail -f {log_file}"`,
///   `sh -c "printf %s '{label}'"`, `sh -c 'printf %s "{label}"'`) tracks nested quotes and quotes
///   safely for both the inner and outer shells.
/// - `#` shell comments are skipped so quotes inside comments cannot flip quote state.
/// - Backtick command substitutions (`` `...` ``) escape `\`, `` ` ``, `$` (and `"` inside outer
///   double quotes) so untrusted values cannot break out of backticks.
/// - Values are never re-scanned for placeholders.
pub(super) fn expand_hook(template: &str, values: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut outer: Option<char> = None;
    let mut outer_at_word_start = true;
    let mut outer_just_opened = false;
    let mut in_backticks = false;
    let mut inner: Option<char> = None;
    let mut inner_at_word_start = true;
    let mut inner_in_comment = false;
    let mut inner_escaped = false;

    let feed_inner = |u: char,
                      inner: &mut Option<char>,
                      inner_at_word_start: &mut bool,
                      inner_in_comment: &mut bool,
                      inner_escaped: &mut bool| {
        if *inner_in_comment {
            if u == '\n' {
                *inner_in_comment = false;
                *inner_at_word_start = true;
            }
            return;
        }
        if *inner_escaped {
            *inner_escaped = false;
            *inner_at_word_start = false;
            return;
        }
        match *inner {
            None => match u {
                '#' if *inner_at_word_start => *inner_in_comment = true,
                '\\' => {
                    *inner_escaped = true;
                    *inner_at_word_start = false;
                }
                '\'' | '"' => {
                    *inner = Some(u);
                    *inner_at_word_start = false;
                }
                _ => *inner_at_word_start = is_shell_word_sep(u),
            },
            Some('\'') => {
                if u == '\'' {
                    *inner = None;
                }
            }
            Some('"') => match u {
                '\\' => *inner_escaped = true,
                '"' => *inner = None,
                _ => {}
            },
            Some(_) => {}
        }
    };

    let mut rest = template;
    while let Some(c) = rest.chars().next() {
        // Outer shell comment: runs to newline, never toggles quote state.
        if outer.is_none() && outer_at_word_start && c == '#' {
            let end = rest.find('\n').unwrap_or(rest.len());
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            outer_at_word_start = true;
            continue;
        }
        let placeholder = values.iter().find_map(|(name, value)| {
            let after = rest.strip_prefix('{')?.strip_prefix(name)?;
            Some((value, after.strip_prefix('}')?))
        });
        if let Some((value, after)) = placeholder {
            match outer {
                None if in_backticks => {
                    let quoted = posix_shell_quote(value);
                    out.push_str(&escape_for_backticks(&quoted, false));
                    outer_at_word_start = false;
                }
                None => {
                    out.push_str(&posix_shell_quote(value));
                    outer_at_word_start = false;
                }
                Some(q) if outer_just_opened && after.starts_with(q) => {
                    if q == '"' {
                        out.push_str(&escape_double_quoted(value));
                    } else {
                        out.push_str(&escape_single_quoted(value));
                    }
                    outer_just_opened = false;
                    inner_at_word_start = false;
                }
                Some(q) => {
                    let inner_text = if inner_in_comment {
                        value.replace('\n', " ")
                    } else {
                        match inner {
                            None => posix_shell_quote(value),
                            Some('\'') => escape_single_quoted(value),
                            Some('"') => escape_double_quoted(value),
                            Some(_) => posix_shell_quote(value),
                        }
                    };
                    if q == '"' && in_backticks {
                        out.push_str(&escape_for_backticks(&inner_text, true));
                    } else if q == '"' {
                        out.push_str(&escape_double_quoted(&inner_text));
                    } else {
                        out.push_str(&escape_single_quoted(&inner_text));
                    }
                    outer_just_opened = false;
                    inner_at_word_start = false;
                    inner_escaped = false;
                }
            }
            rest = after;
            continue;
        }

        let len = c.len_utf8();
        match outer {
            None => match c {
                '\\' => {
                    let total = len + rest[len..].chars().next().map_or(0, char::len_utf8);
                    out.push_str(&rest[..total]);
                    rest = &rest[total..];
                    outer_at_word_start = false;
                }
                '`' => {
                    out.push(c);
                    rest = &rest[len..];
                    in_backticks = !in_backticks;
                    outer_at_word_start = in_backticks;
                }
                '\'' | '"' => {
                    out.push(c);
                    rest = &rest[len..];
                    outer = Some(c);
                    outer_just_opened = true;
                    outer_at_word_start = false;
                    inner = None;
                    inner_at_word_start = true;
                    inner_in_comment = false;
                    inner_escaped = false;
                }
                _ => {
                    out.push(c);
                    rest = &rest[len..];
                    outer_at_word_start = is_shell_word_sep(c);
                }
            },
            Some('"') => match c {
                '\\' => {
                    let next = rest[len..].chars().next();
                    // In POSIX double quotes, `\` only escapes `$`, `` ` ``, `"`, `\`, and `\n`.
                    if let Some(n) = next.filter(|n| matches!(n, '$' | '`' | '"' | '\\' | '\n')) {
                        let total = len + n.len_utf8();
                        out.push_str(&rest[..total]);
                        rest = &rest[total..];
                        feed_inner(
                            n,
                            &mut inner,
                            &mut inner_at_word_start,
                            &mut inner_in_comment,
                            &mut inner_escaped,
                        );
                    } else {
                        out.push(c);
                        rest = &rest[len..];
                        feed_inner(
                            c,
                            &mut inner,
                            &mut inner_at_word_start,
                            &mut inner_in_comment,
                            &mut inner_escaped,
                        );
                    }
                    outer_just_opened = false;
                }
                '`' => {
                    out.push(c);
                    rest = &rest[len..];
                    in_backticks = !in_backticks;
                    outer_just_opened = false;
                    inner = None;
                    inner_at_word_start = true;
                    inner_in_comment = false;
                    inner_escaped = false;
                }
                '"' => {
                    out.push(c);
                    rest = &rest[len..];
                    outer = None;
                    in_backticks = false;
                    outer_just_opened = false;
                    outer_at_word_start = false;
                    inner = None;
                    inner_in_comment = false;
                    inner_escaped = false;
                }
                _ => {
                    out.push(c);
                    rest = &rest[len..];
                    feed_inner(
                        c,
                        &mut inner,
                        &mut inner_at_word_start,
                        &mut inner_in_comment,
                        &mut inner_escaped,
                    );
                    outer_just_opened = false;
                }
            },
            Some('\'') => {
                out.push(c);
                rest = &rest[len..];
                if c == '\'' {
                    outer = None;
                    outer_just_opened = false;
                    outer_at_word_start = false;
                    inner = None;
                    inner_in_comment = false;
                    inner_escaped = false;
                } else {
                    feed_inner(
                        c,
                        &mut inner,
                        &mut inner_at_word_start,
                        &mut inner_in_comment,
                        &mut inner_escaped,
                    );
                    outer_just_opened = false;
                }
            }
            Some(_) => {
                out.push(c);
                rest = &rest[len..];
            }
        }
    }
    out
}

/// A shell command from the settings, ready to run.
pub(super) struct Hook {
    command: String,
    cwd: String,
    env: Vec<(String, String)>,
}

impl Hook {
    /// `values` fill the placeholders and are also in the environment, as `<prefix><NAME>`.
    pub(super) fn new(
        template: &str,
        env_prefix: &str,
        values: &[(&str, String)],
        cwd: &str,
    ) -> Self {
        Self {
            command: expand_hook(template, values),
            cwd: cwd.to_string(),
            env: values
                .iter()
                .map(|(name, value)| {
                    let name = format!("{env_prefix}{}", name.to_ascii_uppercase());
                    (name, value.clone())
                })
                .collect(),
        }
    }

    pub(super) fn env(&mut self, name: &str, value: &str) {
        self.env.push((name.into(), value.into()));
    }

    /// Runs the command. One that is still going after `patience` is a viewer the user has open.
    pub(super) fn run(&self, patience: Duration) -> Result<(), String> {
        self.run_inner(patience, false).map(|_| ())
    }

    /// Runs the command and captures up to 4 KiB of stdout (without hanging if a detached child keeps stdout open).
    pub(super) fn run_capturing_stdout(&self, patience: Duration) -> Result<String, String> {
        self.run_inner(patience, true)
    }

    fn run_inner(&self, patience: Duration, capture_stdout: bool) -> Result<String, String> {
        use std::io::Read;
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        use std::sync::mpsc::RecvTimeoutError;
        use std::sync::{Arc, Mutex};
        const MAX_STDERR_CAPTURE: usize = 8 * 1024;
        const MAX_STDOUT_CAPTURE: usize = 4 * 1024;
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(&self.command)
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .stdout(if capture_stdout {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::piped())
            .process_group(0);
        if Path::new(&self.cwd).is_dir() {
            cmd.current_dir(&self.cwd);
        }
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let stderr_pipe = child.stderr.take();
        let stdout_pipe = if capture_stdout {
            child.stdout.take()
        } else {
            None
        };
        let stdout_buf = Arc::new(Mutex::new(Vec::new()));
        let (stdout_done_tx, stdout_done_rx) = std::sync::mpsc::channel();
        if let Some(mut out) = stdout_pipe {
            let shared = Arc::clone(&stdout_buf);
            std::thread::spawn(move || {
                let mut buf = [0u8; 1024];
                while let Ok(n) = out.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut guard) = shared.lock() {
                        if guard.len() < MAX_STDOUT_CAPTURE {
                            let take = (MAX_STDOUT_CAPTURE - guard.len()).min(n);
                            guard.extend_from_slice(&buf[..take]);
                        }
                    }
                }
                let _ = stdout_done_tx.send(());
            });
        } else {
            let _ = stdout_done_tx.send(());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let shared_for_wait = Arc::clone(&stdout_buf);
        std::thread::spawn(move || {
            let mut captured = Vec::new();
            if let Some(mut err) = stderr_pipe {
                let mut buf = [0u8; 4096];
                while let Ok(n) = err.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if captured.len() < MAX_STDERR_CAPTURE {
                        let take = (MAX_STDERR_CAPTURE - captured.len()).min(n);
                        captured.extend_from_slice(&buf[..take]);
                    }
                }
            }
            let res = child.wait().map(|status| {
                let _ = stdout_done_rx.recv_timeout(Duration::from_millis(20));
                let out = shared_for_wait
                    .lock()
                    .map(|g| String::from_utf8_lossy(&g).into_owned())
                    .unwrap_or_default();
                (status, captured, out)
            });
            let _ = tx.send(res);
        });
        let (status, stderr_bytes, stdout_text) = match rx.recv_timeout(patience) {
            Ok(Ok(done)) => done,
            Ok(Err(e)) => return Err(format!("wait failed: {e}")),
            Err(RecvTimeoutError::Timeout) => return Ok(String::new()),
            Err(RecvTimeoutError::Disconnected) => return Err("hook reaper stopped".into()),
        };
        if status.success() {
            return Ok(stdout_text);
        }
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        let reason = stderr.lines().map(str::trim).find(|l| !l.is_empty());
        Err(format!(
            "{} ({})",
            reason.unwrap_or("no error message"),
            status
        ))
    }
}

/// How long lifecycle hooks may take before the next one starts.
const HOOK_PATIENCE: Duration = Duration::from_secs(5);

/// Runs a hook after those before it, so that `ended` never overtakes `started`.
fn enqueue_hook(
    app: &AppState,
    mut hook: Hook,
    on_failure: impl FnOnce(String) -> InternalMsg + Send + 'static,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let tx = tx.clone();
    app.hook_runner.enqueue(move |seq| {
        hook.env("EIXO_HOOK_SEQ", &seq.to_string());
        if let Err(e) = hook.run(HOOK_PATIENCE) {
            let _ = tx.send(on_failure(e));
        }
    });
}

fn parse_pane_state(stdout: &str, action: &str) -> Option<bool> {
    let first = stdout
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_ascii_lowercase);
    match first.as_deref() {
        Some("open" | "opened" | "shown") => Some(true),
        Some("closed" | "close" | "hidden" | "parked") => Some(false),
        _ => match action {
            "ended" => Some(false),
            "started" | "open" => Some(true),
            _ => None,
        },
    }
}

fn enqueue_subagent_hook(
    app: &AppState,
    mut hook: Hook,
    id: String,
    action: String,
    on_failure: impl FnOnce(String) -> InternalMsg + Send + 'static,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let tx = tx.clone();
    app.hook_runner.enqueue(move |seq| {
        hook.env("EIXO_HOOK_SEQ", &seq.to_string());
        match hook.run_capturing_stdout(HOOK_PATIENCE) {
            Ok(stdout) => {
                if let Some(open) = parse_pane_state(&stdout, &action) {
                    let _ = tx.send(InternalMsg::SubagentPaneState { id, open });
                }
            }
            Err(e) => {
                let _ = tx.send(on_failure(e));
            }
        }
    });
}

/// With `opens`, the user asked to see this one, so our own viewer takes the place of a hook that fails.
fn hook_failure(
    id: &str,
    is_subagent: bool,
    opens: bool,
    remove_active_hook: bool,
) -> impl FnOnce(String) -> InternalMsg + Send + 'static {
    let id = id.to_string();
    move |error| {
        if !opens {
            return InternalMsg::Toast(format!("Hook failed: {error}"));
        }
        InternalMsg::TaskHookFailed {
            id,
            is_subagent,
            remove_active_hook,
            error,
        }
    }
}

/// Clears hook tracking for a failed first open so stale state never remains even if an overlay is open.
/// Pre-existing active hooks and panes (`remove_active_hook == false`) are preserved on a failed re-open.
pub(super) fn clear_failed_task_hook(
    id: &str,
    is_subagent: bool,
    remove_active_hook: bool,
    app: &mut AppState,
) {
    if !remove_active_hook {
        return;
    }
    if is_subagent {
        app.open_subagent_panes.remove(id);
        app.active_subagent_hooks.remove(id);
        if let Some(worker) = app.team.by_session_mut(id) {
            worker.pane_opened = None;
            worker.pane_kept = false;
        }
    } else {
        app.active_bg_hooks.remove(id);
    }
}

/// Shows here what the hook could not show.
pub(super) fn open_without_task_hook(
    id: &str,
    is_subagent: bool,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if is_subagent {
        // Opening it again would close it.
        if app.open_subagent_id.as_deref() != Some(id) {
            open_subagent_action(id, app, tx, false);
        }
    } else if app.open_bg_task_id.as_deref() != Some(id) {
        open_background_task_action(id, app, client, tx, false);
    }
}

pub(super) fn bg_task_hook_values(
    app: &AppState,
    task: &BackgroundTaskItem,
    action: &str,
) -> Vec<(&'static str, String)> {
    vec![
        ("log_file", task.log_path.clone().unwrap_or_default()),
        ("task_id", task.task_id.clone()),
        ("item_id", task.item_id.clone().unwrap_or_default()),
        ("kind", task.kind.clone()),
        ("label", task.label.clone()),
        ("command", task.command.clone().unwrap_or_default()),
        ("cwd", app.cwd.clone()),
        ("session_id", app.session_id.clone()),
        ("driver", app.driver.clone()),
        ("action", action.to_string()),
    ]
}

pub(super) fn spawn_bg_task_hook(
    app: &mut AppState,
    task: &BackgroundTaskItem,
    action: &str,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    opens: bool,
) {
    spawn_bg_task_hook_inner(app, task, action, tx, opens, false);
}

pub(super) fn spawn_bg_task_hook_open(
    app: &mut AppState,
    task: &BackgroundTaskItem,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let was_new = app.active_bg_hooks.insert(task.task_id.clone());
    spawn_bg_task_hook_inner(app, task, "open", tx, true, was_new);
}

fn spawn_bg_task_hook_inner(
    app: &mut AppState,
    task: &BackgroundTaskItem,
    action: &str,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    opens: bool,
    remove_active_on_fail: bool,
) {
    let template = app.settings.background_task_hook.trim();
    if template.is_empty() {
        return;
    }
    let values = bg_task_hook_values(app, task, action);
    let hook = Hook::new(template, "EIXO_BG_", &values, &app.cwd);
    let on_failure = hook_failure(&task.task_id, false, opens, remove_active_on_fail);
    enqueue_hook(app, hook, on_failure, tx);
    if opens {
        app.set_toast(format!("Opening bg task via hook: {}", task.label));
    }
}

pub(super) fn subscribe_bg_task_output(
    session_id: &str,
    task: &BackgroundTaskItem,
    client: &BridgeClient,
) {
    if session_id.is_empty() {
        return;
    }
    let target_id = task
        .item_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&task.task_id)
        .to_string();
    let sid = session_id.to_string();
    let c = client.clone();
    tokio::spawn(async move {
        let _ = c
            .call(
                "command.subscribe",
                Some(json!({ "sessionId": sid, "itemId": target_id })),
            )
            .await;
    });
}

pub(super) fn sync_subagent_hook_lifecycle(
    app: &mut AppState,
    sa: &SubagentState,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let hook_set = !app.settings.subagent_hook.trim().is_empty();
    if sa.is_active() {
        if app.settings.subagent_hook_auto
            && hook_set
            && app.active_subagent_hooks.insert(sa.id.clone())
        {
            spawn_subagent_hook(app, sa, "started", tx, false);
        }
    } else if app.active_subagent_hooks.remove(&sa.id) && hook_set {
        app.open_subagent_panes.remove(&sa.id);
        spawn_subagent_hook(app, sa, "ended", tx, false);
    } else {
        app.open_subagent_panes.remove(&sa.id);
    }
}

fn stub_bg_task(task_id: String) -> BackgroundTaskItem {
    BackgroundTaskItem {
        task_id,
        kind: "command".into(),
        item_id: None,
        native_item_id: None,
        command: None,
        description: None,
        label: String::new(),
        awaited: false,
        needs_user_action: false,
        started_at_ms: 0,
        log_path: None,
    }
}

pub(super) fn cleanup_active_hooks(app: &mut AppState, tx: &mpsc::UnboundedSender<InternalMsg>) {
    let sa_hook_set = !app.settings.subagent_hook.trim().is_empty();
    let sa_ids: Vec<String> = app.active_subagent_hooks.drain().collect();
    if sa_hook_set {
        for sid in sa_ids {
            match app.subagents.iter().find(|s| s.id == sid).cloned() {
                // The view of an executor stays until the executor is closed.
                Some(sa) if sa.worker => {
                    app.active_subagent_hooks.insert(sid);
                }
                Some(sa) => {
                    app.open_subagent_panes.remove(&sid);
                    spawn_subagent_hook(app, &sa, "ended", tx, false);
                }
                None => {
                    app.open_subagent_panes.remove(&sid);
                }
            }
        }
    }
    let worker_ids: std::collections::HashSet<&str> = app
        .subagents
        .iter()
        .filter(|s| s.worker)
        .map(|s| s.id.as_str())
        .collect();
    app.open_subagent_panes
        .retain(|id| worker_ids.contains(id.as_str()));
    let bg_hook_set = !app.settings.background_task_hook.trim().is_empty();
    let bg_ids: Vec<String> = app.active_bg_hooks.drain().collect();
    if bg_hook_set {
        for tid in bg_ids {
            let task = app
                .background_tasks
                .iter()
                .find(|t| t.task_id == tid)
                .cloned()
                .unwrap_or_else(|| stub_bg_task(tid));
            spawn_bg_task_hook(app, &task, "ended", tx, false);
        }
    }
}

pub(super) fn sync_background_tasks(
    app: &mut AppState,
    next_tasks: Vec<BackgroundTaskItem>,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let prev_tasks = std::mem::replace(&mut app.background_tasks, next_tasks);
    let hook_set = !app.settings.background_task_hook.trim().is_empty();
    let auto_hook = app.settings.background_task_hook_auto && hook_set;
    let subagent_hook_set = !app.settings.subagent_hook.trim().is_empty();

    let next_ids: std::collections::HashSet<String> = app
        .background_tasks
        .iter()
        .map(|t| t.task_id.clone())
        .collect();
    let mut ended: Vec<BackgroundTaskItem> = prev_tasks
        .iter()
        .filter(|t| !next_ids.contains(&t.task_id) && app.active_bg_hooks.remove(&t.task_id))
        .cloned()
        .collect();
    let orphaned: Vec<String> = app
        .active_bg_hooks
        .iter()
        .filter(|id| !next_ids.contains(*id))
        .cloned()
        .collect();
    for tid in orphaned {
        app.active_bg_hooks.remove(&tid);
        ended.push(stub_bg_task(tid));
    }
    if hook_set {
        for task in ended {
            spawn_bg_task_hook(app, &task, "ended", tx, false);
        }
    }

    if auto_hook {
        let started: Vec<BackgroundTaskItem> = app
            .background_tasks
            .iter()
            .filter(|t| {
                !(subagent_hook_set && t.kind == "subagent")
                    && app.active_bg_hooks.insert(t.task_id.clone())
            })
            .cloned()
            .collect();
        for task in started {
            spawn_bg_task_hook(app, &task, "started", tx, false);
        }
    }

    if let Some(open_id) = app.open_bg_task_id.clone() {
        if let Some(cur) = app
            .background_tasks
            .iter()
            .find(|t| t.task_id == open_id)
            .cloned()
        {
            app.closed_bg_snapshot = None;
            let prev_item_id = prev_tasks
                .iter()
                .find(|t| t.task_id == open_id)
                .and_then(|t| t.item_id.as_deref());
            if cur.item_id.as_deref() != prev_item_id && cur.item_id.is_some() {
                subscribe_bg_task_output(&app.session_id, &cur, client);
            }
        } else if app
            .closed_bg_snapshot
            .as_ref()
            .map(|s| s.task.task_id.as_str())
            != Some(open_id.as_str())
        {
            if let Some(old) = prev_tasks.into_iter().find(|t| t.task_id == open_id) {
                app.closed_bg_snapshot = Some(ClosedBgTaskSnapshot {
                    task: old,
                    status_label: "finished".into(),
                });
            }
        }
    }
}

pub(super) fn open_background_task_action(
    task_id: &str,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    use_hook: bool,
) {
    let Some(task) = app
        .background_tasks
        .iter()
        .find(|t| t.task_id == task_id)
        .cloned()
    else {
        app.set_toast("Background task is no longer running");
        return;
    };

    if task.kind == "subagent" {
        if let Some(sa_id) = app
            .subagents
            .iter()
            .find(|sa| {
                sa.id == task.task_id
                    || sa.native_task_id.as_deref() == Some(task.task_id.as_str())
                    || sa.child_thread_id.as_deref() == Some(task.task_id.as_str())
            })
            .map(|sa| sa.id.clone())
        {
            open_subagent_action(&sa_id, app, tx, use_hook);
            return;
        }
    }

    if app.open_bg_task_id.as_deref() == Some(task_id) {
        app.close_bg_terminal();
        return;
    }

    if use_hook && !app.settings.background_task_hook.trim().is_empty() {
        spawn_bg_task_hook_open(app, &task, tx);
        return;
    }

    app.closed_bg_snapshot = None;
    app.open_bg_terminal(task.task_id.clone());
    subscribe_bg_task_output(&app.session_id, &task, client);
}

pub(super) fn kill_background_task_action(
    task_id: &str,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let removed = if let Some(pos) = app
        .background_tasks
        .iter()
        .position(|t| t.task_id == task_id)
    {
        Some(app.background_tasks.remove(pos))
    } else {
        None
    };

    if let Some(ref task) = removed {
        if app.active_bg_hooks.remove(&task.task_id)
            && !app.settings.background_task_hook.trim().is_empty()
        {
            spawn_bg_task_hook(app, task, "ended", tx, false);
        }
        if app.open_bg_task_id.as_deref() == Some(task_id) {
            app.closed_bg_snapshot = Some(ClosedBgTaskSnapshot {
                task: task.clone(),
                status_label: "terminated".into(),
            });
        }
    }

    if app.background_tasks.is_empty() {
        app.pending_background_tasks = 0;
        if !app.is_running
            && app.activity == ActivityState::Waiting
            && app.pending_requests.is_empty()
        {
            app.activity = ActivityState::Idle;
            app.activity_detail = None;
        }
    }

    let label = removed
        .as_ref()
        .map(|t| t.label.clone())
        .unwrap_or_else(|| task_id.to_string());
    app.set_toast(format!("Terminating background task: {label}"));

    if app.session_id.is_empty() {
        return;
    }
    let sid = app.session_id.clone();
    let tid = task_id.to_string();
    let c = client.clone();
    let tx2 = tx.clone();
    tokio::spawn(async move {
        match c
            .call(
                "background.stop",
                Some(json!({ "sessionId": sid, "taskId": tid })),
            )
            .await
        {
            Ok(val) => {
                let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
                if ok {
                    let _ = tx2.send(InternalMsg::Toast(format!("Terminated: {label}")));
                } else {
                    let err = val
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("failed to terminate");
                    let _ = tx2.send(InternalMsg::Toast(format!("Kill failed: {err}")));
                }
            }
            Err(e) => {
                let _ = tx2.send(InternalMsg::Toast(format!("Kill failed: {e}")));
            }
        }
    });
}

pub(super) fn toggle_bg_terminal_action(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.open_bg_task_id.is_some() || app.open_subagent_id.is_some() {
        app.close_bg_terminal();
        return;
    }
    if let Some(sa) = app.subagents.iter().find(|s| s.in_bar()).cloned() {
        open_subagent_action(&sa.id, app, tx, true);
        return;
    }
    if let Some(first) = app.background_tasks.first().cloned() {
        open_background_task_action(&first.task_id, app, client, tx, true);
    } else if let Some(sa) = app.subagents.last().cloned() {
        open_subagent_action(&sa.id, app, tx, true);
    } else {
        app.set_toast("No active background tasks or subagents");
    }
}

pub(super) fn subagent_hook_values(
    app: &AppState,
    sa: &SubagentState,
    action: &str,
) -> Vec<(&'static str, String)> {
    let task_id = sa.native_task_id.as_ref().unwrap_or(&sa.id);
    let command = sa.command.as_ref().unwrap_or(&sa.prompt);
    vec![
        ("log_file", sa.log_path.clone().unwrap_or_default()),
        ("subagent_id", sa.id.clone()),
        ("task_id", task_id.clone()),
        ("kind", "subagent".into()),
        ("label", sa.title.clone()),
        ("model", sa.model.clone().unwrap_or_default()),
        ("prompt", sa.prompt.clone()),
        ("command", command.clone()),
        ("cwd", app.cwd.clone()),
        ("session_id", app.session_id.clone()),
        ("driver", sa.osc_app.as_ref().unwrap_or(&app.driver).clone()),
        ("action", action.to_string()),
    ]
}

pub(super) fn spawn_subagent_hook(
    app: &mut AppState,
    sa: &SubagentState,
    action: &str,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    opens: bool,
) {
    spawn_subagent_hook_inner(app, sa, action, tx, opens, false);
}

pub(super) fn spawn_subagent_hook_open(
    app: &mut AppState,
    sa: &SubagentState,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let was_new = app.active_subagent_hooks.insert(sa.id.clone());
    spawn_subagent_hook_inner(app, sa, "open", tx, true, was_new);
}

fn spawn_subagent_hook_inner(
    app: &mut AppState,
    sa: &SubagentState,
    action: &str,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    opens: bool,
    remove_active_on_fail: bool,
) {
    let template = app.settings.subagent_hook.trim();
    if template.is_empty() {
        return;
    }
    let values = subagent_hook_values(app, sa, action);
    let mut hook = Hook::new(template, "EIXO_BG_", &values, &app.cwd);
    hook.env("EIXO_BG_COMMAND", &sa.prompt);
    hook.env("EIXO_SUBAGENT_ID", &sa.id);
    hook.env(
        "EIXO_SUBAGENT_LOG_FILE",
        sa.log_path.as_deref().unwrap_or(""),
    );
    hook.env("EIXO_SUBAGENT_TITLE", &sa.title);
    hook.env("EIXO_SUBAGENT_MODEL", sa.model.as_deref().unwrap_or(""));
    hook.env("EIXO_SUBAGENT_STATUS", &sa.status);
    hook.env(
        "EIXO_SUBAGENT_EXTERNAL",
        if sa.external { "1" } else { "0" },
    );
    hook.env("EIXO_SUBAGENT_COMMAND", sa.command.as_deref().unwrap_or(""));
    hook.env("EIXO_SUBAGENT_ACTION", action);
    // The command only shows the executor. Ending it does not end the executor.
    hook.env("EIXO_SUBAGENT_VIEWER", if sa.worker { "1" } else { "0" });
    if action == "ended" {
        app.open_subagent_panes.remove(&sa.id);
    }
    enqueue_subagent_hook(
        app,
        hook,
        sa.id.clone(),
        action.to_string(),
        hook_failure(&sa.id, true, opens, remove_active_on_fail),
        tx,
    );
    if opens {
        app.set_toast(format!("Subagent pane: {}", sa.title));
    }
}

pub(super) fn open_subagent_action(
    subagent_id: &str,
    app: &mut AppState,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    use_hook: bool,
) {
    let Some(sa) = app.subagents.iter().find(|s| s.id == subagent_id).cloned() else {
        app.set_toast("Subagent not found");
        return;
    };
    if app.open_subagent_id.as_deref() == Some(subagent_id) {
        app.close_bg_terminal();
        return;
    }
    let use_hook = use_hook && !app.settings.subagent_hook.trim().is_empty();
    if sa.worker {
        view_worker(app, &sa, use_hook, tx);
        return;
    }
    if use_hook {
        spawn_subagent_hook_open(app, &sa, tx);
        return;
    }
    app.open_subagent_viewer(sa.id);
}

pub(super) fn kill_subagent_action(
    subagent_id: &str,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.team.by_session(subagent_id).is_some() {
        stop_or_close_worker(app, subagent_id, client, tx);
        return;
    }
    let title = app
        .subagents
        .iter()
        .find(|s| s.id == subagent_id)
        .map(|s| s.title.clone())
        .unwrap_or_else(|| subagent_id.to_string());
    app.set_toast(format!("Stopping subagent: {title}"));
    if app.session_id.is_empty() {
        let _ = tx.send(InternalMsg::SubagentStopResult {
            session_id: String::new(),
            subagent_id: subagent_id.to_string(),
            title,
            ok: false,
            clear_local: true,
            error: Some("No active session".into()),
        });
        return;
    }
    let sid = app.session_id.clone();
    let target = subagent_id.to_string();
    let c = client.clone();
    let tx2 = tx.clone();
    tokio::spawn(async move {
        match c
            .call(
                "subagent.stop",
                Some(json!({ "sessionId": sid, "subagentId": target })),
            )
            .await
        {
            Ok(val) => {
                let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                let err = val.get("error").and_then(|v| v.as_str()).map(String::from);
                let clear_local = ok
                    || err.as_deref().is_some_and(|e| {
                        e.contains("No active runtime") || e.contains("Unknown session")
                    });
                let _ = tx2.send(InternalMsg::SubagentStopResult {
                    session_id: sid,
                    subagent_id: target,
                    title,
                    ok,
                    clear_local,
                    error: err,
                });
            }
            Err(e) => {
                let _ = tx2.send(InternalMsg::Toast(format!("Stop subagent failed: {e}")));
            }
        }
    });
}

pub(super) fn handle_bg_command(
    arg: &str,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        toggle_bg_terminal_action(app, client, tx);
        return;
    }
    let mut parts = trimmed.split_whitespace();
    let first = parts.next().unwrap_or("").to_ascii_lowercase();
    match first.as_str() {
        "close" | "hide" => {
            app.close_bg_terminal();
        }
        "kill" | "stop" => {
            let target_id = if let Some(idx_str) = parts.next() {
                if let Ok(n) = idx_str.parse::<usize>() {
                    n.checked_sub(1)
                        .and_then(|i| app.background_tasks.get(i))
                        .map(|t| t.task_id.clone())
                } else {
                    app.background_tasks
                        .iter()
                        .find(|t| t.task_id == idx_str)
                        .map(|t| t.task_id.clone())
                }
            } else {
                app.open_bg_task_id
                    .clone()
                    .or_else(|| app.background_tasks.first().map(|t| t.task_id.clone()))
            };
            if let Some(tid) = target_id {
                kill_background_task_action(&tid, app, client, tx);
            } else {
                app.set_toast("No matching background task to terminate");
            }
        }
        "hook" => {
            if app.settings.background_task_hook.trim().is_empty() {
                app.set_toast("No background_task_hook configured");
                return;
            }
            let target_id = if let Some(idx_str) = parts.next() {
                if let Ok(n) = idx_str.parse::<usize>() {
                    n.checked_sub(1)
                        .and_then(|i| app.background_tasks.get(i))
                        .map(|t| t.task_id.clone())
                } else {
                    app.background_tasks
                        .iter()
                        .find(|t| t.task_id == idx_str)
                        .map(|t| t.task_id.clone())
                }
            } else {
                app.open_bg_task_id
                    .clone()
                    .or_else(|| app.background_tasks.first().map(|t| t.task_id.clone()))
            };
            if let Some(tid) = target_id {
                if let Some(task) = app
                    .background_tasks
                    .iter()
                    .find(|t| t.task_id == tid)
                    .cloned()
                {
                    spawn_bg_task_hook_open(app, &task, tx);
                } else {
                    app.set_toast("Background task is no longer running");
                }
            } else {
                app.set_toast("No matching background task to open");
            }
        }
        _ => {
            if let Ok(n) = first.parse::<usize>() {
                if let Some(task) = n
                    .checked_sub(1)
                    .and_then(|i| app.background_tasks.get(i))
                    .cloned()
                {
                    open_background_task_action(&task.task_id, app, client, tx, true);
                } else {
                    app.set_toast(format!(
                        "No background task #{n} ({} active)",
                        app.background_tasks.len()
                    ));
                }
            } else {
                app.set_toast("Usage: /bg [close | <num> | hook [num] | kill [num]]");
            }
        }
    }
}

#[cfg(test)]
mod hook_security_tests {
    use super::*;

    const PAGE: &str = include_str!("../../skills/customize-eixo/hooks.md");

    fn open_values(kind: &str, path: &str) -> Vec<(&'static str, String)> {
        let request = OpenRequest::from_local_path(Path::new("/tmp"), None, false).unwrap();
        let app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
        let mut values = open_hook_values(&request, false, &app);
        for (name, value) in &mut values {
            match *name {
                "kind" => *value = kind.into(),
                "path" => *value = path.into(),
                "line" => *value = "7".into(),
                _ => {}
            }
        }
        values
    }

    #[test]
    fn the_skill_names_every_value_of_a_hook() {
        let app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
        let task = json!({ "taskId": "t", "kind": "command", "label": "l" });
        let task: BackgroundTaskItem = serde_json::from_value(task).unwrap();
        let agent = json!({ "id": "a", "title": "t", "status": "running", "prompt": "p" });
        let agent: SubagentState = serde_json::from_value(agent).unwrap();
        let values = bg_task_hook_values(&app, &task, "open")
            .into_iter()
            .chain(subagent_hook_values(&app, &agent, "open"))
            .chain(open_values("text", "/x"));
        for (name, _) in values {
            assert!(PAGE.contains(&format!("`{{{name}}}`")), "{name}");
        }
        let source = include_str!("hooks.rs");
        for part in source.split("hook.env(").skip(1) {
            let name = part.split('"').nth(1).unwrap_or_default();
            // These two say the same as another one, under an older name.
            let is_double = ["LOG_FILE", "TITLE", "STATUS", "ACTION"]
                .iter()
                .any(|n| name.ends_with(n));
            if name.starts_with("EIXO_") && !is_double {
                assert!(PAGE.contains(name), "{name}");
            }
        }
    }

    /// Runs the examples with programs that write down what they get.
    #[test]
    fn the_examples_of_open_hooks_take_texts_and_leave_the_rest() {
        let dir = std::env::temp_dir().join(format!("eixo-hook-examples-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["code", "tmux"] {
            let path = dir.join(name);
            std::fs::write(&path, "#!/bin/sh\nfor a; do printf '%s\\n' \"$a\"; done\n").unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(&path, mode).unwrap();
        }
        let run = |hook: &str, kind: &str| {
            let command = expand_hook(hook, &open_values(kind, "/a b/it's.rs"));
            let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
            let mut sh = std::process::Command::new("sh");
            sh.args(["-c", &command])
                .env("PATH", path)
                .env("EDITOR", "vi");
            let out = sh.output().unwrap();
            (out.status.success(), String::from_utf8(out.stdout).unwrap())
        };
        let mut found = 0;
        for block in PAGE.split("```json\n").skip(1) {
            let block: Value = serde_json::from_str(block.split("```").next().unwrap()).unwrap();
            let Some(hook) = block["open_hook"].as_str() else {
                continue;
            };
            found += 1;
            assert_eq!(run(hook, "image"), (false, String::new()), "{hook}");
            let (is_shown, args) = run(hook, "text");
            assert!(is_shown, "{hook}");
            let last = args.lines().last().unwrap();
            let is_whole = last == "/a b/it's.rs:7" || last == r"vi '/a b/it'\''s.rs'";
            assert!(is_whole, "{hook}: {last}");
        }
        assert_eq!(found, 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn expand_hook_neutralizes_backtick_injection() {
        let payload = "a`echo PWNED`b\\c$HOME\"d'e".to_string();
        for template in [
            "x=`printf '%s' {label}`; printf '%s' \"$x\"",
            "printf '%s' \"`printf '%s' {label}`\"",
        ] {
            let expanded = expand_hook(template, &[("label", payload.clone())]);
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(&expanded)
                .output()
                .expect("run sh");
            assert!(out.status.success(), "{template} -> {expanded}");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                payload,
                "{template} -> {expanded}"
            );
        }
    }
}
