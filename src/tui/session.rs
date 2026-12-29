//! Opening, resuming, saving and reconnecting sessions.

use super::*;

pub(crate) enum PendingResumeState {
    /// The new session starts with a copy of the old one's turns.
    Forked {
        old_session_id: String,
    },
    SwitchHarness {
        old_session_id: String,
    },
    Resumed {
        turns: Vec<TurnState>,
        hidden: usize,
        owner_lease: std::sync::Arc<history::SessionOwnerLease>,
        title: String,
        used_tokens: Option<u64>,
        context_window: Option<u64>,
    },
    Loaded {
        turns: Vec<TurnState>,
        hidden: usize,
        title: String,
        used_tokens: Option<u64>,
        context_window: Option<u64>,
        restore_prompt: Option<String>,
        restore_attachments: Vec<Attachment>,
    },
}

pub fn format_exit_resume_hint(session_id: &str, socket: Option<&str>) -> Option<String> {
    let sid = session_id.trim();
    if sid.is_empty() {
        return None;
    }
    let mut cmd = format!("eixo --resume {}", crate::posix_shell_quote(sid));
    if let Some(sock) = socket.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.push_str(" --socket ");
        cmd.push_str(&crate::posix_shell_quote(sock));
    }
    Some(format!("To resume this session, run: {cmd}"))
}

pub(super) fn driver_cli_flags(driver: &str, acp_agent_id: Option<&str>) -> Vec<String> {
    match driver {
        "antigravity" => vec!["--agy".into()],
        "claudeAgent" => vec!["--claude".into()],
        "codex" => vec!["--codex".into()],
        "cursor" => vec!["--cursor".into()],
        "pi" => vec!["--pi".into()],
        "opencode" => vec!["--opencode".into()],
        "kiro" => vec!["--kiro".into()],
        "muse" => vec!["--muse".into()],
        "fx" => vec!["--fx".into()],
        "acpRegistry" => {
            let mut v = vec!["--acp".into()];
            if let Some(id) = acp_agent_id.map(str::trim).filter(|s| !s.is_empty()) {
                v.push(id.to_string());
            }
            v
        }
        _ => Vec::new(),
    }
}

pub(super) fn has_persisted_turns(app: &AppState) -> bool {
    !app.session_id.is_empty() && (!app.turns.is_empty() || app.hidden_earlier_turns > 0)
}

pub(super) fn build_herdr_resume_argv(exe_path: &str, app: &AppState) -> Vec<String> {
    let mut argv = vec![exe_path.to_string()];
    if has_persisted_turns(app) {
        argv.push("--resume".into());
        argv.push(app.session_id.clone());
    } else {
        argv.extend(driver_cli_flags(&app.driver, app.acp_agent_id.as_deref()));
        if !app.model.is_empty() && app.model != "default" {
            argv.push("-m".into());
            argv.push(app.model.clone());
        }
        if let Some(eff) = app.effort.as_deref() {
            match eff {
                "low" => argv.push("--low".into()),
                "medium" => argv.push("--medium".into()),
                "high" => argv.push("--high".into()),
                "xhigh" => argv.push("--xhigh".into()),
                "max" => argv.push("--max".into()),
                _ => {}
            }
        }
        if let Some(spd) = app.speed.as_deref() {
            match spd {
                "fast" => argv.push("--fast".into()),
                "ultrafast" => argv.push("--ultrafast".into()),
                _ => {}
            }
        }
        // In plan mode also the one to go back to.
        let back = PermissionMode::from_wire("default", &app.runtime_mode);
        let mut modes = vec![app.permission_mode()];
        modes.extend((back != modes[0]).then_some(back));
        argv.extend(
            modes
                .iter()
                .map(|m| format!("--{}", m.label().to_lowercase())),
        );
    }
    if let Some(sock) = app
        .cli_socket
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        argv.push("--socket".into());
        argv.push(sock.to_string());
    }
    argv
}

pub(super) fn sync_herdr_resume(app: &AppState, proto: &TerminalProto) {
    if app.role != PaneRole::Main {
        return;
    }
    let argv = build_herdr_resume_argv(proto.exe_path(), app);
    proto.register_resume_argv(&argv, &app.cwd);
}

pub(super) fn session_index_meta(app: &AppState) -> SessionIndexEntry {
    SessionIndexEntry {
        session_id: app.session_id.clone(),
        harness: app.driver.clone(),
        model: app.model.clone(),
        effort: app.effort.clone(),
        speed: app.speed.clone(),
        cwd: app.cwd.clone(),
        title: app.title.clone(),
        native_thread_id: app.native_thread_id.clone(),
        acp_agent_id: app.acp_agent_id.clone(),
        interaction_mode: (!app.interaction_mode.is_empty()).then(|| app.interaction_mode.clone()),
        runtime_mode: (!app.runtime_mode.is_empty()).then(|| app.runtime_mode.clone()),
        permission_schema: history::PERMISSION_SCHEMA,
        updated_at: now_secs(),
        turn_count: app.turns.len() + app.hidden_earlier_turns,
        used_tokens: app.used_tokens,
        context_window: app.context_window,
        unlisted: app.role == PaneRole::Worker,
        keep_sessions: app.settings.max_saved_sessions,
    }
}

pub(super) fn surface_background_save_error(app: &mut AppState) {
    if let Some(e) = app
        .session_owner
        .as_ref()
        .and_then(|lease| lease.take_toast_error())
    {
        app.set_toast(format!("Failed to save session: {e}"));
    }
}

pub(super) fn acquire_session_ownership(app: &mut AppState, session_id: &str) {
    if app.role == PaneRole::Viewer || session_id.is_empty() {
        app.session_owner = None;
        return;
    }
    if app
        .session_owner
        .as_ref()
        .is_some_and(|lease| lease.session_id() == session_id)
    {
        return;
    }
    app.session_owner = None;
    match history::try_acquire_session_owner(session_id) {
        Ok(lease) => {
            app.session_owner = Some(lease);
        }
        Err(history::OwnerAcquireError::Busy) => {
            if app.role == PaneRole::Main {
                app.role = PaneRole::Viewer;
                app.team = Default::default();
                app.session_extras = Default::default();
                show_saved_turns(app);
                app.set_toast(format!(
                    "Session {session_id} is open in another terminal — viewing read-only (use --view {session_id} or /fork from the owner)"
                ));
            } else {
                app.session_state = SessionState::Failed;
                app.open_error = Some(format!(
                    "Session {session_id} is already open in another terminal"
                ));
            }
        }
        Err(history::OwnerAcquireError::Io(e)) => {
            app.set_toast(format!("Could not lock session {session_id}: {e}"));
        }
    }
}

pub(super) fn persist_session_inner(
    app: &mut AppState,
    allow_empty: bool,
    sync: bool,
) -> Result<(), String> {
    if app.session_id.is_empty() || app.role == PaneRole::Viewer {
        return Ok(());
    }
    if !allow_empty && app.turns.is_empty() {
        if sync {
            if let Some(lease) = app
                .session_owner
                .as_ref()
                .filter(|l| l.session_id() == app.session_id)
            {
                history::flush_history_writer_checked()?;
                if let Some(e) = lease.last_error() {
                    app.set_toast(format!("Failed to save session: {e}"));
                    return Err(e);
                }
            }
        }
        return Ok(());
    }
    let Some(lease) = app
        .session_owner
        .as_ref()
        .filter(|l| l.session_id() == app.session_id)
        .cloned()
    else {
        let err = format!(
            "session {} is not owned by this terminal — use --view or /fork",
            app.session_id
        );
        if sync {
            app.set_toast(format!("Failed to save session: {err}"));
        }
        return Err(err);
    };
    let meta = session_index_meta(app);
    if sync {
        lease
            .save_sync(&meta, &app.turns, app.hidden_earlier_turns)
            .map(|_| ())
            .map_err(|e| {
                app.set_toast(format!("Failed to save session: {e}"));
                e
            })
    } else {
        surface_background_save_error(app);
        lease.save_async(meta, app.turns.clone(), app.hidden_earlier_turns);
        Ok(())
    }
}

pub(super) fn persist_session(app: &mut AppState) {
    let _ = persist_session_inner(app, false, false);
}

pub(super) fn persist_session_sync(app: &mut AppState) -> Result<(), String> {
    persist_session_inner(app, false, true)
}

pub(super) fn persist_session_even_if_empty(app: &mut AppState) {
    let _ = persist_session_inner(app, true, false);
}

pub(super) fn spawn_earlier_turns_prefetch(
    app: &mut AppState,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    requested_chunk: usize,
) {
    if app.hidden_earlier_turns == 0 || app.history_prefetch_in_flight || app.session_id.is_empty()
    {
        return;
    }
    let chunk = requested_chunk.clamp(1, app.hidden_earlier_turns);
    let end = app.hidden_earlier_turns;
    let start = end - chunk;
    let session_id = app.session_id.clone();
    let txc = tx.clone();
    app.history_prefetch_in_flight = true;
    tokio::task::spawn_blocking(move || {
        let _ = txc.send(InternalMsg::EarlierTurnsLoaded {
            turns: history::load_turn_range(&session_id, start, end),
            session_id,
            range: start..end,
        });
    });
}

/// Puts turns `range` of the session, which were hidden until now, before those on screen.
pub(super) fn apply_earlier_turns_loaded(
    app: &mut AppState,
    session_id: &str,
    range: std::ops::Range<usize>,
    turns: Vec<TurnState>,
) {
    if app.session_id != session_id || app.hidden_earlier_turns != range.end {
        return;
    }
    let loaded = turns.len();
    let mut merged = turns;
    let jumps = filtered_turn_jumps(app).len();
    merged.append(&mut app.turns);
    app.turns = merged;
    app.hidden_earlier_turns = range.end.saturating_sub(loaded);
    if app.overlay == Overlay::TurnJump {
        let next_jumps = filtered_turn_jumps(app).len();
        if jumps > 0 {
            app.overlay_selected = (app.overlay_selected + next_jumps.saturating_sub(jumps))
                .min(next_jumps.saturating_sub(1));
        } else {
            app.overlay_selected = app.overlay_selected.min(next_jumps.saturating_sub(1));
        }
    }
    for (turn_idx, _) in &mut app.find_matches {
        *turn_idx += loaded;
    }
    if let Some(ref mut idx) = app.focused_turn {
        *idx = idx.saturating_add(loaded);
    }
    if let Some(ref mut target) = app.message_action_target {
        target.turn_idx = target.turn_idx.saturating_add(loaded);
    }
    // `app.scroll_offset` is measured from the bottom, so prepending above preserves
    // the exact visible rows on screen with zero jump.
}

pub(super) fn maybe_prefetch_earlier_turns(
    app: &mut AppState,
    areas: &Option<LayoutAreas>,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.hidden_earlier_turns == 0
        || app.history_prefetch_in_flight
        || app.session_id.is_empty()
        || app.has_selection()
    {
        return;
    }
    let Some(a) = areas.as_ref() else {
        return;
    };
    let vp_h = app.timeline_viewport_height as usize;
    let prefetch_margin = (vp_h.saturating_mul(2)).max(48);
    let near_top_focus = app.focused_turn.is_some_and(|i| i <= 2);
    if a.scroll_y > prefetch_margin && !near_top_focus {
        return;
    }
    let base_window = clamp_resume_window_turns(app.settings.resume_window_turns);
    let chunk = (base_window / 2).clamp(8, 24).min(app.hidden_earlier_turns);
    spawn_earlier_turns_prefetch(app, tx, chunk);
}

pub(super) fn evict_distant_turns_if_safe(
    app: &mut AppState,
    areas: &Option<LayoutAreas>,
    persist_before_evict: bool,
) -> usize {
    surface_background_save_error(app);
    if app.is_running
        || app.session_id.is_empty()
        || app.history_prefetch_in_flight
        || app.has_selection()
        || !matches!(app.overlay, Overlay::None)
        || app.pending_quick_return.is_some()
    {
        return 0;
    }
    let keep_window = clamp_resume_window_turns(app.settings.resume_window_turns).max(10);
    let spill_threshold = keep_window.saturating_add((keep_window / 2).max(8));
    if app.turns.len() <= spill_threshold {
        return 0;
    }
    let evict_count = app.turns.len().saturating_sub(keep_window);
    if evict_count == 0 {
        return 0;
    }
    let vp_h = app.timeline_viewport_height as usize;
    let safety_margin = (vp_h.saturating_mul(2)).max(48);
    let safe_to_evict = if app.follow_tail {
        true
    } else if let Some(a) = areas.as_ref() {
        a.prompt_indices
            .get(evict_count)
            .is_some_and(|&cut_line| a.scroll_y >= cut_line.saturating_add(safety_margin))
    } else {
        false
    };
    if !safe_to_evict {
        return 0;
    }
    let target_hidden = app.hidden_earlier_turns.saturating_add(evict_count);
    if app.role != PaneRole::Viewer {
        let Some(lease) = app
            .session_owner
            .as_ref()
            .filter(|l| l.session_id() == app.session_id)
        else {
            return 0;
        };
        if lease.has_error() {
            return 0;
        }
        if lease.durable_turns() < target_hidden {
            if persist_before_evict && !lease.has_in_flight() {
                persist_session(app);
            }
            return 0;
        }
    }
    app.turns.drain(..evict_count);
    app.hidden_earlier_turns = target_hidden;
    if let Some(idx) = app.focused_turn {
        app.focused_turn = idx.checked_sub(evict_count);
    }
    evict_count
}

pub(super) fn maybe_evict_distant_turns(app: &mut AppState, areas: &Option<LayoutAreas>) {
    let _ = evict_distant_turns_if_safe(app, areas, true);
}

pub(super) fn apply_session_info(
    app: &mut AppState,
    info: SessionInfo,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    reset_transient: bool,
) {
    let is_other =
        reset_transient || app.session_id != info.session_id || app.driver != info.driver;
    if is_other
        && matches!(
            app.overlay,
            Overlay::MessageActions | Overlay::RollbackConfirm
        )
    {
        app.close_overlay();
    } else if is_other {
        app.message_action_target = None;
        app.rollback_confirm = None;
    }
    app.session_state = SessionState::Live;
    app.open_error = None;
    app.session_id = info.session_id.clone();
    app.driver = info.driver;
    app.osc_app = info.osc_app;
    app.display_name = info.display_name;
    app.model = info.model;
    app.model_name = info.model_name;
    app.effort = info.effort;
    app.speed = info.speed;
    if let Some(orch) = info.orchestrator {
        app.orchestrator = orch;
    }
    app.interaction_mode = info.interaction_mode;
    app.runtime_mode = info.runtime_mode;
    app.runtime_modes = info.runtime_modes;
    app.bypass_all = info.bypass_all;
    app.mode_next_turn = info.mode_next_turn;
    // What was sent to another session gets no answer here.
    if app
        .mode_choice
        .take_if(|choice| choice.due.is_none())
        .is_some()
        || is_other
    {
        app.mode_sync_failed = false;
        invalidate_pending_mode(app);
    }
    let sid = app.session_id.clone();
    acquire_session_ownership(app, &sid);
    app.native_thread_id = info.native_thread_id;
    if let Some(t) = info.title.filter(|t| !t.is_empty() && t != "eixo") {
        if app.title != t {
            app.title = t;
            proto.set_title(&app.title);
        }
    }
    if app.cwd != info.cwd {
        app.cwd = info.cwd.clone();
        let (branch, worktree) = read_git_info(&info.cwd);
        app.git_branch = branch;
        app.git_worktree = worktree;
        proto.set_cwd(&info.cwd);
    }
    let slugs = |models: &[ModelInfo]| models.iter().map(|m| m.slug.clone()).collect::<Vec<_>>();
    let other_models = slugs(&app.models) != slugs(&info.models);
    app.models = info.models;
    app.option_descriptors = info.option_descriptors;
    app.slash_commands = without_ours(info.slash_commands);
    app.capabilities = info.capabilities;
    app.pending_background_tasks = info.pending_background_tasks;
    if reset_transient {
        let hook_set = !app.settings.background_task_hook.trim().is_empty();
        let bg_ids: Vec<String> = app.active_bg_hooks.drain().collect();
        if hook_set {
            for tid in bg_ids {
                let task = app
                    .background_tasks
                    .iter()
                    .find(|t| t.task_id == tid)
                    .cloned()
                    .unwrap_or_else(|| BackgroundTaskItem {
                        task_id: tid,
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
                    });
                spawn_bg_task_hook(app, &task, "ended", tx, false);
            }
        }
        app.background_tasks = info.background_tasks;
    } else {
        sync_background_tasks(app, info.background_tasks, client, tx);
    }
    sync_subagents_from_snapshot(app, info.subagents, proto, tx, reset_transient);
    if reset_transient {
        app.is_running = false;
        app.active_turn_status_msg = None;
        app.turn_started_at = None;
        app.last_turn_duration = None;
        app.pending_quick_return = None;
        app.pending_recovery = None;
        app.history_prefetch_in_flight = false;
        crate::ui::timeline::clear_turn_render_cache();
        app.pending_requests.clear();
        app.todos.clear();
        app.todos_expanded = None;
        app.bg_panel_expanded = true;
        app.bg_list_scroll = 0;
        app.bg_task_outputs.clear();
        app.close_bg_terminal();
        app.status_bar_expanded = false;
        app.status_drawer_scroll = 0;
        app.status_drawer_follow_tail = true;
        app.used_tokens = None;
        app.context_window = None;
        app.auto_compact_threshold = None;
        app.token_details = Default::default();
        app.prompt_suggestion = None;
        app.clear_selection();
        app.active_steers.clear();
    }
    if let Some(st) = info.bg_compaction_state.as_deref() {
        app.bg_compaction = crate::state::app::BackgroundCompactionState::from_wire(st);
    } else if reset_transient {
        app.bg_compaction = crate::state::app::BackgroundCompactionState::Idle;
    }
    if let Some(cm) = info.compaction_mode.as_deref() {
        app.compaction_mode = cm.to_string();
    } else if reset_transient {
        app.compaction_mode.clear();
    }
    if !info.is_running {
        end_compaction(app);
    }
    apply_harness_state(app, &info.harness_state);
    app.pending_recovery = info.pending_recovery;
    if is_other {
        app.tell_plugins("session.changed", Value::Null);
    }
    let mut usage = info.usage_summary.filter(Value::is_object);
    if let Some(usage) = &usage {
        if let Some(u) = usage.get("tokenUsage") {
            apply_token_usage_json(app, u);
        }
        if let Some(su) = usage.get("sessionUsage") {
            apply_session_usage_json(app, su);
        }
    }
    if let Some(pill) = info.quota_pill {
        usage.get_or_insert_with(|| json!({}))["quotaPill"] = pill.into();
    }
    if let Some(usage) = usage {
        app.tell_plugins("usage.updated", usage);
    }
    if let Some(usage) = info.session_usage {
        apply_session_usage_json(app, &usage);
    }
    if other_models {
        picker_harness_changed(app, client, tx);
    }
    if info.is_running {
        // Joined in the middle of a turn, after a reconnect or from a second terminal.
        app.is_running = true;
        app.conn_status = "Running".into();
        app.activity = ActivityState::Thinking;
        app.turn_started_at.get_or_insert_with(Instant::now);
        if let Some(turn) = app.turns.last_mut().filter(|t| !t.completed) {
            turn.status = "running".into();
        }
        proto.report_status(
            OscState::Working,
            &app.osc_app,
            None,
            None,
            Some(&app.title),
            Some("Thinking..."),
        );
    } else {
        proto.report_status(
            OscState::Idle,
            &app.osc_app,
            None,
            None,
            Some(&app.title),
            Some("Ready"),
        );
    }
    for request in &info.pending_requests {
        apply_runtime_request(request, app);
    }
    sync_herdr_resume(app, proto);
    persist_last_config(app);
}

/// The session on screen, as the daemon needs it to open it again.
pub(super) fn session_params(app: &AppState) -> SessionCreateParams {
    SessionCreateParams {
        // Only used when the harness no longer has the conversation.
        handoff_context: session_handoff(app),
        ..params_without_handoff(app)
    }
}

pub(super) fn params_without_handoff(app: &AppState) -> SessionCreateParams {
    let compaction = app.current_compaction_config();
    let mode = app.permission_mode();
    SessionCreateParams {
        session_id: (!app.session_id.is_empty()).then(|| app.session_id.clone()),
        driver: app.driver.clone(),
        cwd: app.cwd.clone(),
        model: (!app.model.is_empty() && app.model != "default").then(|| app.model.clone()),
        effort: app.effort.clone(),
        speed: app.speed.clone(),
        orchestrator: app.is_orchestrator().then(|| app.orchestrator.clone()),
        interaction_mode: Some(mode.interaction().into()),
        runtime_mode: Some(mode.runtime().unwrap_or(&app.runtime_mode).into()),
        native_thread_id: app.native_thread_id.clone(),
        acp_agent_id: app.acp_agent_id.clone(),
        title: (!app.title.is_empty() && app.title != "eixo").then(|| app.title.clone()),
        background_compaction_enabled: Some(compaction.background_compaction),
        auto_compact_percent: compaction.auto_compact_percent,
        media_enabled: Some(app.kitty_enabled),
        headless: (app.role == PaneRole::Worker || app.team.without_user).then_some(true),
        user_present: Some(!app.team.without_user),
        extras: app.session_extras.clone(),
        ..Default::default()
    }
}

/// Another terminal may have the session open, so this joins it before it creates one.
/// Returns `(info, attached)` and surfaces malformed `attached: true` replies as errors.
pub(crate) async fn attach_or_create_session_status(
    client: &BridgeClient,
    params: SessionCreateParams,
) -> Result<(SessionInfo, bool), String> {
    if let Some(ref sid) = params.session_id {
        if !sid.is_empty() {
            if let Ok(v) = client
                .call("session.attach", Some(json!({ "sessionId": sid })))
                .await
            {
                if v.get("attached").and_then(|x| x.as_bool()) == Some(true) {
                    let sess_val = v.get("session").ok_or_else(|| {
                        "session.attach returned attached=true without session".to_string()
                    })?;
                    let info = serde_json::from_value::<SessionInfo>(sess_val.clone())
                        .map_err(|e| format!("invalid session.attach payload: {e}"))?;
                    return Ok((info, true));
                }
            }
        }
    }
    create_session(client, params)
        .await
        .map(|info| (info, false))
}

/// Another terminal may have the session open, so this joins it before it creates one.
pub(crate) async fn attach_or_create_session(
    client: &BridgeClient,
    params: SessionCreateParams,
) -> Result<SessionInfo, String> {
    attach_or_create_session_status(client, params)
        .await
        .map(|(info, _)| info)
}

pub(super) async fn create_session(
    client: &BridgeClient,
    params: SessionCreateParams,
) -> Result<SessionInfo, String> {
    let params = serde_json::to_value(params).map_err(|e| e.to_string())?;
    let info = client.call("session.create", Some(params)).await?;
    serde_json::from_value(info).map_err(|e| e.to_string())
}

/// Why there is no daemon, with the file that says more.
pub(super) fn with_daemon_log(error: &str) -> String {
    let log = default_data_dir().join("logs/daemon.log");
    format!("{}\nDaemon log: {}", error.trim_end(), log.display())
}

/// Keeps the reason on screen until a session opens. The toast is gone after a few seconds.
pub(super) fn show_open_error(app: &mut AppState, what: &str, error: String) {
    app.conn_status = "Error".into();
    let reason = error.lines().next().unwrap_or_default();
    app.set_toast(format!("{what}: {reason} — send a prompt to retry"));
    app.open_error = Some(error);
}

pub(super) fn spawn_bridge_reconnect(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.reconnecting_bridge
        && app.session_state == SessionState::Opening
        && app.reconnecting_request.is_some()
    {
        return;
    }
    if app.role == PaneRole::Viewer {
        view_session(app, client, tx);
        return;
    }
    app.reconnecting_bridge = true;
    app.conn_status = "Connecting".into();
    let params = session_params(app);
    let permissions = permission_params(app);
    let request = app.begin_session_request();
    app.reconnecting_request = Some(request.id);
    let c = client.clone();
    let txc = tx.clone();
    let wait_legacy_pid = if app.bridge_update_pending || app.bridge_reloading {
        app.daemon_pid
    } else {
        None
    };
    tokio::spawn(async move {
        // Give an exiting daemon time to finish unlinking its socket. If we are replacing
        // a legacy daemon (which unlinks on exit after dispose), wait until its PID exits.
        tokio::time::sleep(Duration::from_millis(120)).await;
        #[cfg(unix)]
        if let Some(pid) = wait_legacy_pid.filter(|&p| p > 0) {
            for _ in 0..120 {
                if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        let mut last_err = String::new();
        let mut connected = false;
        let started = Instant::now();
        for attempt in 0..5u64 {
            match c.connect_or_spawn().await {
                Ok(()) => {
                    connected = true;
                    break;
                }
                Err(e) => {
                    last_err = e;
                    // A daemon that did not come up in all that time will not do so now.
                    if started.elapsed() > Duration::from_secs(5) {
                        break;
                    }
                    if attempt < 4 {
                        tokio::time::sleep(Duration::from_millis(150 * (attempt + 1))).await;
                    }
                }
            }
        }
        if !connected {
            let _ = txc.send(InternalMsg::BridgeReconnected {
                request,
                result: Err(with_daemon_log(&last_err)),
            });
            return;
        }
        let daemon_info = c.call("daemon.info", None).await.ok();
        // A new daemon knows none of it.
        let _ = c.call("permissions.set", Some(permissions)).await;
        let result = attach_or_create_session(&c, params)
            .await
            .map(|info| (info, daemon_info));
        let _ = txc.send(InternalMsg::BridgeReconnected { request, result });
    });
}

pub(super) fn trigger_bridge_reload(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    force: bool,
) {
    app.set_toast(if force {
        "Force-reloading bridge daemon…"
    } else {
        "Reloading bridge daemon…"
    });
    let c = client.clone();
    let txc = tx.clone();
    let known_pid = app.daemon_pid;
    let is_idle = !app.is_running && app.pending_requests.is_empty();
    tokio::spawn(async move {
        let res = c
            .call("daemon.reload", Some(json!({ "force": force })))
            .await
            .map(|v| {
                v.get("reloadingNow")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(true)
            });
        if let Err(ref e) = res {
            if e.contains("Unknown RPC method") && is_idle {
                #[cfg(unix)]
                if let Some(pid) = known_pid.filter(|&p| p > 0) {
                    let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
                    if rc == 0 {
                        // Wait for the legacy daemon to exit before reconnecting so its
                        // late socket cleanup can never unlink the replacement socket.
                        for _ in 0..120 {
                            let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0;
                            if !alive {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        let _ = txc.send(InternalMsg::BridgeReloadResult(Ok(true)));
                        return;
                    }
                }
            }
        }
        let _ = txc.send(InternalMsg::BridgeReloadResult(res));
    });
}

pub(super) fn trigger_reload_command(
    arg: &str,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    match arg.trim().to_ascii_lowercase().as_str() {
        "bridge" | "daemon" => {
            trigger_bridge_reload(app, client, tx, false);
        }
        "force" | "bridge force" | "daemon force" => {
            app.pending_binary_reload = true;
            app.reload_trusts_files = true;
            trigger_bridge_reload(app, client, tx, true);
        }
        "all" | "both" => {
            app.pending_binary_reload = true;
            app.reload_trusts_files = true;
            trigger_bridge_reload(app, client, tx, false);
        }
        _ => {
            if app.role != PaneRole::Main {
                app.set_toast("Reload is only available in the main session");
                return;
            }
            app.reload_trusts_files = true;
            if app.is_running
                || app.team.is_busy()
                || !app.pending_requests.is_empty()
                || !app.queued_prompts.is_empty()
                || app.activity == ActivityState::Compacting
                || app.reconnecting_bridge
                || app.bridge_reloading
            {
                app.pending_binary_reload = true;
                app.set_toast("Busy — will hot-reload as soon as idle");
            } else if app.bridge_update_pending {
                app.pending_binary_reload = true;
                trigger_bridge_reload(app, client, tx, false);
            } else {
                app.hot_reload_requested = Some("manual reload".into());
            }
        }
    }
}

pub(super) fn should_save_last_config(app: &AppState) -> bool {
    app.role == PaneRole::Main && !app.team.without_user && !app.driver.trim().is_empty()
}

pub(super) fn last_config_from_app(app: &AppState) -> Option<LastConfig> {
    let slug = app.effective_model_slug();
    let model = (!slug.is_empty()).then_some(slug);
    let orchestrator = app.is_orchestrator().then(|| app.orchestrator.clone());
    let effort = if orchestrator.is_some() {
        None
    } else {
        app.effort.clone()
    };
    LastConfig {
        driver: app.driver.clone(),
        acp_agent_id: app.acp_agent_id.clone(),
        model,
        effort,
        speed: app.speed.clone(),
        orchestrator,
        team_on: app.team.on,
    }
    .normalized()
}

pub(super) fn persist_last_config(app: &AppState) {
    if !should_save_last_config(app) {
        return;
    }
    let Some(cfg) = last_config_from_app(app) else {
        return;
    };
    let _ = cfg.save();
}

/// Decides the harness, ACP agent ID, and whether to restore `last_config` on startup.
/// `last_config` is only used on bare interactive launch (no explicit harness, no resume/continue,
/// no `--view`, not hot-reload) when its harness is still installed/available.
pub(crate) fn resolve_startup_config<'a>(
    opts: &CliOptions,
    resumed_entry: Option<&SessionIndexEntry>,
    is_reload: bool,
    reload_driver: Option<&str>,
    last_config: Option<&'a LastConfig>,
    driver_available: impl Fn(&LastConfig) -> bool,
    fallback_driver: impl FnOnce() -> String,
) -> (String, Option<String>, Option<&'a LastConfig>) {
    let can_use_last = !is_reload
        && opts.harness.is_none()
        && resumed_entry.is_none()
        && opts.resume_id.is_none()
        && !opts.continue_last
        && opts.view.is_none();
    let active_last = if can_use_last {
        last_config.filter(|cfg| driver_available(cfg))
    } else {
        None
    };
    let driver = reload_driver
        .filter(|d| !d.is_empty())
        .map(String::from)
        .or_else(|| opts.harness.clone())
        .or_else(|| resumed_entry.map(|e| e.harness.clone()))
        .or_else(|| active_last.map(|cfg| cfg.driver.clone()))
        .unwrap_or_else(fallback_driver);
    let acp_agent_id = opts
        .acp_agent_id
        .clone()
        .or_else(|| resumed_entry.and_then(|e| e.acp_agent_id.clone()))
        .or_else(|| active_last.and_then(|cfg| cfg.acp_agent_id.clone()));
    (driver, acp_agent_id, active_last)
}

pub(crate) fn resolve_startup_model_selection(
    opts: &CliOptions,
    resumed_entry: Option<&SessionIndexEntry>,
    settings: &Settings,
    driver: &str,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<OrchestratorConfig>,
) {
    resolve_startup_model_selection_with_last(opts, resumed_entry, settings, driver, None)
}

pub(crate) fn resolve_startup_model_selection_with_last(
    opts: &CliOptions,
    resumed_entry: Option<&SessionIndexEntry>,
    settings: &Settings,
    driver: &str,
    last_config: Option<&LastConfig>,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<OrchestratorConfig>,
) {
    if let Some(ref cli_model) = opts.model {
        return (
            Some(cli_model.clone()),
            opts.effort
                .clone()
                .or_else(|| resumed_entry.and_then(|e| e.effort.clone())),
            opts.speed
                .clone()
                .or_else(|| resumed_entry.and_then(|e| e.speed.clone())),
            None,
        );
    }
    if let Some(entry) = resumed_entry {
        return (
            Some(entry.model.clone()),
            opts.effort.clone().or_else(|| entry.effort.clone()),
            opts.speed.clone().or_else(|| entry.speed.clone()),
            None,
        );
    }
    if let Some(last) = last_config {
        if let Some(ref model) = last.model {
            if !is_placeholder_model(model) {
                return (
                    Some(model.clone()),
                    opts.effort.clone().or_else(|| last.effort.clone()),
                    opts.speed.clone().or_else(|| last.speed.clone()),
                    last.orchestrator.clone(),
                );
            }
        }
    }
    let acp_agent_id = opts
        .acp_agent_id
        .as_deref()
        .or_else(|| last_config.and_then(|c| c.acp_agent_id.as_deref()));
    if let Some(saved) = settings
        .default_model_for(driver, acp_agent_id)
        .filter(|d| !is_placeholder_model(&d.model))
    {
        return (
            Some(saved.model.clone()),
            opts.effort.clone().or_else(|| saved.effort.clone()),
            opts.speed.clone().or_else(|| saved.speed.clone()),
            saved.orchestrator.clone(),
        );
    }
    (None, opts.effort.clone(), opts.speed.clone(), None)
}

pub(super) fn saved_default_for_harness_switch(
    app: &AppState,
    driver: &str,
) -> Option<HarnessDefaultModel> {
    if Settings::config_path().exists() {
        return Settings::load()
            .0
            .default_model_for(driver, None)
            .filter(|d| !is_placeholder_model(&d.model))
            .cloned();
    }
    app.settings
        .default_model_for(driver, None)
        .filter(|d| !is_placeholder_model(&d.model))
        .cloned()
}

pub(super) fn catalog_default_for_harness_switch(
    app: &AppState,
    driver: &str,
) -> Option<HarnessDefaultModel> {
    let catalog = app.catalog_for(driver)?;
    let model = catalog.default_model()?;
    Some(HarnessDefaultModel {
        model: model.slug.clone(),
        effort: catalog.default_effort_for(Some(&model.slug)),
        speed: None,
        orchestrator: None,
    })
}

/// Whether the session on screen can be replaced now. Tells the user what to do if not.
pub(super) fn can_leave_session(app: &mut AppState) -> bool {
    if app.is_running {
        app.set_toast("Stop the active turn first (Esc)");
        return false;
    }
    if app.activity == ActivityState::Compacting {
        app.set_toast("Wait for compaction to finish first");
        return false;
    }
    true
}

/// Tries again with another harness when the session could not be opened with the first.
fn open_on_other_harness(
    app: &mut AppState,
    driver: String,
    model: Option<HarnessDefaultModel>,
    carry_context: bool,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if !carry_context && !can_leave_team(app) {
        return;
    }
    let chosen = model
        .or_else(|| saved_default_for_harness_switch(app, &driver))
        .or_else(|| catalog_default_for_harness_switch(app, &driver))
        .unwrap_or_default();
    app.osc_app = osc_app_for_driver(&driver);
    app.driver = driver;
    app.model = chosen.model;
    app.effort = chosen.effort;
    app.speed = chosen.speed;
    if let Some(orchestrator) = chosen.orchestrator {
        app.orchestrator = orchestrator;
    }
    app.native_thread_id = None;
    if !carry_context {
        leave_team(app);
        app.turns.clear();
        app.hidden_earlier_turns = 0;
        app.session_id.clear();
        app.session_owner = None;
    }
    spawn_bridge_reconnect(app, client, tx);
}

pub(super) fn trigger_switch_harness(
    app: &mut AppState,
    driver: String,
    model: Option<HarnessDefaultModel>,
    carry_context: bool,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if !can_leave_session(app) {
        return;
    }
    if app.session_state == SessionState::Failed {
        open_on_other_harness(app, driver, model, carry_context, client, tx);
        return;
    }
    if app.session_id.is_empty() {
        app.set_toast("Still connecting...");
        return;
    }
    if persist_session_sync(app).is_err() {
        return;
    }
    let turns = if carry_context {
        load_all_session_turns(app)
    } else {
        Vec::new()
    };
    let output_chars = app.settings.handoff_output_chars;
    let request = app.begin_session_request();
    app.conn_status = "Connecting".into();
    app.set_toast(format!("Switching harness to {driver}…"));
    let c = client.clone();
    let sid = app.session_id.clone();
    let old_sid_for_state = sid.clone();
    let txc = tx.clone();
    let target_compaction = app.settings.compaction_for(&driver);
    let chosen = model
        .or_else(|| saved_default_for_harness_switch(app, &driver))
        .or_else(|| catalog_default_for_harness_switch(app, &driver));
    let label = format!(
        "Switched to {driver}{}",
        if carry_context { " (with context)" } else { "" }
    );
    tokio::spawn(async move {
        let mut params = json!({
            "sessionId": &sid,
            "driver": driver,
            "carryContext": carry_context,
            "backgroundCompactionEnabled": target_compaction.background_compaction,
            "autoCompactPercent": target_compaction.auto_compact_percent,
        });
        if let Some(def) = chosen {
            params["model"] = Value::String(def.model);
            if let Some(eff) = def.effort {
                params["effort"] = Value::String(eff);
            }
            if let Some(spd) = def.speed {
                params["speed"] = Value::String(spd);
            }
            if let Some(orch) = def.orchestrator {
                if let Ok(v) = serde_json::to_value(orch) {
                    params["orchestrator"] = v;
                }
            }
        }
        if let Some(s) = full_transcript_handoff(&c, &sid, turns, output_chars).await {
            params["transcriptSummary"] = Value::String(s);
        }
        let res = c
            .call("session.switchHarness", Some(params))
            .await
            .and_then(|v| serde_json::from_value::<SessionInfo>(v).map_err(|e| e.to_string()));
        let _ = txc.send(InternalMsg::SessionSwitched {
            request,
            info: res,
            label,
            resume: Some(PendingResumeState::SwitchHarness {
                old_session_id: old_sid_for_state,
            }),
        });
    });
}

pub(super) fn open_resume_overlay(app: &mut AppState) {
    app.resume_cache = history::load_index_for_cwd(&app.cwd);
    app.overlay = Overlay::Resume;
    app.overlay_query.clear();
    app.overlay_selected = 0;
}

pub(super) fn resume_entry(
    app: &mut AppState,
    entry: SessionIndexEntry,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if !history::cwd_matches(&entry.cwd, &app.cwd) {
        app.set_toast(format!(
            "Session {} belongs to another folder ({})",
            entry.session_id,
            crate::ui::modal::short_cwd_label(&entry.cwd)
        ));
        return;
    }
    if !app.session_id.is_empty() && entry.session_id == app.session_id {
        app.set_toast("Already in this session");
        return;
    }
    if !can_leave_session(app) || !can_leave_team(app) {
        return;
    }
    if persist_session_sync(app).is_err() {
        return;
    }
    let owner_lease = match history::try_acquire_session_owner(&entry.session_id) {
        Ok(lease) => lease,
        Err(history::OwnerAcquireError::Busy) => {
            app.set_toast(format!(
                "Session {} is open in another terminal — run `eixo --view {}` to watch, or fork from the owner",
                entry.session_id, entry.session_id
            ));
            return;
        }
        Err(history::OwnerAcquireError::Io(e)) => {
            app.set_toast(format!("Could not lock session {}: {e}", entry.session_id));
            return;
        }
    };
    let target_cwd = app.cwd.clone();
    let entry_compaction = app.settings.compaction_for(&entry.harness);
    let resume_window = clamp_resume_window_turns(app.settings.resume_window_turns);
    let (turns, hidden) = match history::load_turns_windowed(&entry.session_id, resume_window) {
        Ok(loaded) => loaded,
        Err(e) => {
            app.set_toast(format!("Could not resume: {e}"));
            return;
        }
    };
    owner_lease.note_durable_turns(hidden + turns.len());
    let title = entry.title.clone();
    let saved_used_tokens = entry.used_tokens;
    let saved_context_window = entry.context_window;
    let label = format!("Resumed {}", entry.session_id);
    app.set_toast(format!("Resuming {}…", entry.session_id));
    let (interaction, runtime) =
        modes_to_start_in(&Default::default(), Some(&entry), &app.settings);
    let params = SessionCreateParams {
        session_id: Some(entry.session_id.clone()),
        driver: entry.harness,
        cwd: target_cwd,
        model: Some(entry.model),
        effort: entry.effort,
        speed: entry.speed,
        interaction_mode: Some(interaction),
        runtime_mode: Some(runtime),
        native_thread_id: entry.native_thread_id,
        acp_agent_id: entry.acp_agent_id,
        handoff_context: transcript_handoff(&entry.session_id, &app.settings),
        title: Some(entry.title),
        background_compaction_enabled: Some(entry_compaction.background_compaction),
        auto_compact_percent: entry_compaction.auto_compact_percent,
        media_enabled: Some(app.kitty_enabled),
        extras: match crate::team::saved::load(&entry.session_id) {
            Some(team) if team.on => orchestrator_extras(),
            _ => Default::default(),
        },
        ..Default::default()
    };
    leave_team(app);
    let request = app.begin_session_request();
    let c = client.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let info = attach_or_create_session(&c, params).await;
        let _ = txc.send(InternalMsg::SessionSwitched {
            request,
            info,
            label,
            resume: Some(PendingResumeState::Resumed {
                turns,
                hidden,
                owner_lease,
                title,
                used_tokens: saved_used_tokens,
                context_window: saved_context_window,
            }),
        });
    });
}

pub(super) fn start_new_session(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if !can_leave_session(app) || !can_leave_team(app) {
        return;
    }
    // Persist the current conversation synchronously so unsaved changes are never silently lost.
    if persist_session_sync(app).is_err() {
        return;
    }
    // A mode picked for this conversation does not go along.
    app.mode_choice = None;
    let (interaction, runtime) = modes_to_start_in(&Default::default(), None, &app.settings);
    let params = SessionCreateParams {
        session_id: None,
        native_thread_id: None,
        title: None,
        interaction_mode: Some(interaction),
        runtime_mode: Some(runtime),
        ..params_without_handoff(app)
    };
    leave_team(app);
    let request = app.begin_session_request();
    app.set_toast("Starting new session…");
    let c = client.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let info = attach_or_create_session(&c, params).await;
        let _ = txc.send(InternalMsg::SessionSwitched {
            request,
            info,
            label: "New session started".into(),
            resume: Some(PendingResumeState::Loaded {
                turns: Vec::new(),
                hidden: 0,
                title: "eixo".into(),
                used_tokens: None,
                context_window: None,
                restore_prompt: None,
                restore_attachments: Vec::new(),
            }),
        });
    });
}
