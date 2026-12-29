//! Applies what the bridge reports to the app state.

use super::*;

/// Drops completed command-output buffers that no active background task or open viewer needs.
fn prune_stale_bg_task_outputs(app: &mut AppState) {
    let open_id = app.open_bg_task_id.as_deref();
    let snap_id = app
        .closed_bg_snapshot
        .as_ref()
        .map(|s| s.task.task_id.as_str());
    let snap_item = app
        .closed_bg_snapshot
        .as_ref()
        .and_then(|s| s.task.item_id.as_deref());
    let keep: std::collections::HashSet<String> = app
        .background_tasks
        .iter()
        .flat_map(|t| std::iter::once(t.task_id.clone()).chain(t.item_id.clone()))
        .chain(open_id.map(str::to_string))
        .chain(snap_id.map(str::to_string))
        .chain(snap_item.map(str::to_string))
        .collect();
    app.bg_task_outputs
        .retain(|k, buf| buf.running || keep.contains(k));
}

pub(super) fn apply_token_usage_json(app: &mut AppState, u: &Value) {
    // Null when it is not known, as after a compaction whose result the harness does not tell.
    if let Some(used) = u.get("usedTokens") {
        app.used_tokens = used.as_u64();
        if used.is_null() {
            app.token_details.input_tokens = None;
            app.token_details.cached_input_tokens = None;
            app.token_details.output_tokens = None;
            app.token_details.reasoning_output_tokens = None;
            app.token_details.cache_hit_percent = None;
            app.token_details.prompt_cache_expires_at = None;
            app.token_details.prompt_cache_ttl_ms = None;
        }
    }
    if let Some(win) = u
        .get("contextWindow")
        .or_else(|| u.get("maxTokens"))
        .and_then(|v| v.as_u64())
        .filter(|&w| w > 0)
    {
        app.context_window = Some(win);
    }
    if u.is_object() {
        app.auto_compact_threshold = u.get("autoCompactThreshold").and_then(|v| v.as_u64());
    }
    if let Some(inp) = u.get("inputTokens").and_then(|v| v.as_u64()) {
        app.token_details.input_tokens = Some(inp);
    }
    if let Some(cached) = u.get("cachedInputTokens").and_then(|v| v.as_u64()) {
        app.token_details.cached_input_tokens = Some(cached);
    }
    if let Some(out) = u.get("outputTokens").and_then(|v| v.as_u64()) {
        app.token_details.output_tokens = Some(out);
    }
    if let Some(reas) = u.get("reasoningOutputTokens").and_then(|v| v.as_u64()) {
        app.token_details.reasoning_output_tokens = Some(reas);
    }
    if let Some(hit) = u.get("cacheHitPercent").and_then(|v| v.as_f64()) {
        app.token_details.cache_hit_percent = Some(hit.clamp(0.0, 100.0));
    } else if let (Some(inp), Some(cached)) = (
        app.token_details.input_tokens,
        app.token_details.cached_input_tokens,
    ) {
        if inp > 0 {
            app.token_details.cache_hit_percent =
                Some(((cached.min(inp) as f64 / inp as f64) * 100.0).clamp(0.0, 100.0));
        }
    }
    if let Some(exp) = u
        .get("promptCacheExpiresAt")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        app.token_details.prompt_cache_expires_at = Some(exp.to_string());
    }
    if let Some(ttl) = u.get("promptCacheTtlMs").and_then(|v| v.as_u64()) {
        app.token_details.prompt_cache_ttl_ms = Some(ttl);
    }
}

pub(super) fn apply_session_usage_json(app: &mut AppState, su: &Value) {
    if let Some(n) = su.get("turns").and_then(|v| v.as_u64()) {
        app.token_details.session_turns = n;
    }
    if let Some(n) = su.get("inputTokens").and_then(|v| v.as_u64()) {
        app.token_details.session_input_tokens = n;
    }
    if let Some(n) = su.get("cachedInputTokens").and_then(|v| v.as_u64()) {
        app.token_details.session_cached_input_tokens = n;
    }
    if let Some(n) = su.get("outputTokens").and_then(|v| v.as_u64()) {
        app.token_details.session_output_tokens = n;
    }
    if let Some(n) = su.get("reasoningOutputTokens").and_then(|v| v.as_u64()) {
        app.token_details.session_reasoning_tokens = n;
    }
    if let Some(v) = su.get("estimatedCostUsd").and_then(|v| v.as_f64()) {
        app.token_details.session_cost_usd = v.max(0.0);
    }
    if let Some(v) = su.get("cacheSavingsUsd").and_then(|v| v.as_f64()) {
        app.token_details.session_cache_savings_usd = v.max(0.0);
    }
    if let Some(v) = su.get("speedPremiumUsd").and_then(|v| v.as_f64()) {
        app.token_details.session_speed_premium_usd = v.max(0.0);
    }
    if let Some(n) = su.get("pricedTurns").and_then(|v| v.as_u64()) {
        app.token_details.session_priced_turns = n;
    }
}

pub(super) fn apply_harness_state(app: &mut AppState, st: &str) {
    app.conn_status = match st {
        "running" => "Running",
        "reaped" => "Reaped",
        "cold" => "Cold",
        "error" => "Error",
        _ => "Warm",
    }
    .into();
    match st {
        "reaped" | "cold" if !app.is_running => {
            app.activity = ActivityState::Reaped;
            app.activity_detail = None;
            app.pending_background_tasks = 0;
            app.pause_active_todos();
        }
        "error" if !app.is_running => {
            app.activity = ActivityState::Error;
            app.activity_detail = None;
            app.pending_background_tasks = 0;
            app.pause_active_todos();
        }
        "warm" if !app.is_running && app.activity != ActivityState::Compacting => {
            if app.pending_background_tasks > 0 {
                app.activity = ActivityState::Waiting;
                app.activity_detail = Some(if app.pending_background_tasks == 1 {
                    "background task".into()
                } else {
                    format!("{} background tasks", app.pending_background_tasks)
                });
            } else {
                app.activity = ActivityState::Idle;
                app.activity_detail = None;
            }
            app.pause_active_todos();
        }
        "running" if !app.is_running && app.activity != ActivityState::Compacting => {
            app.activity = ActivityState::Thinking;
        }
        _ => {}
    }
}

pub(super) fn subagent_osc_state(status: &str, turn_running: bool) -> OscState {
    match status {
        "completed" | "idle" => {
            if turn_running {
                OscState::Done
            } else {
                OscState::Clear
            }
        }
        "failed" => OscState::Error,
        "blocked" => OscState::Blocked,
        "cancelled" | "interrupted" => OscState::Clear,
        _ => OscState::Working,
    }
}

pub(super) fn sync_subagents_from_snapshot(
    app: &mut AppState,
    mut next_subagents: Vec<SubagentState>,
    proto: &mut TerminalProto,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    reset_transient: bool,
) {
    // The harness knows nothing of the team, whose rows stay as they are.
    let (workers, prev_subagents): (Vec<_>, Vec<_>) =
        app.subagents.drain(..).partition(|s| s.worker);
    next_subagents.extend(workers);
    app.subagents = next_subagents;
    let next_ids: std::collections::HashSet<String> =
        app.subagents.iter().map(|s| s.id.clone()).collect();
    let next_active_ids: std::collections::HashSet<String> = app
        .subagents
        .iter()
        .filter(|s| s.is_active())
        .map(|s| s.id.clone())
        .collect();
    let hook_set = !app.settings.subagent_hook.trim().is_empty();

    for prev in &prev_subagents {
        if reset_transient || !next_active_ids.contains(&prev.id) {
            proto.report_subagent(&prev.id, OscState::Clear, &app.osc_app, None, None);
            app.open_subagent_panes.remove(&prev.id);
            if app.active_subagent_hooks.remove(&prev.id) && hook_set {
                spawn_subagent_hook(app, prev, "ended", tx, false);
            }
        }
    }

    if !reset_transient {
        let current_snapshot: Vec<SubagentState> = app.subagents.clone();
        for sa in current_snapshot.iter().filter(|sa| !sa.worker) {
            sync_subagent_hook_lifecycle(app, sa, tx);
        }
    }

    if let Some(ref open_id) = app.open_subagent_id {
        if !next_ids.contains(open_id) {
            app.open_subagent_id = None;
        }
    }
}

pub(super) fn handle_auth_updated_event(
    p: &Value,
    app: &mut AppState,
    proto: &TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let phase = p.get("phase").and_then(|v| v.as_str()).unwrap_or("");
    let flow_id = p.get("flowId").and_then(|v| v.as_str());
    let message = p.get("message").and_then(|v| v.as_str()).unwrap_or("");
    let auth_url = p
        .get("authorizationUrl")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match phase {
        "starting" | "waiting" | "verifying" => {
            if let Some(id) = flow_id {
                app.active_auth_flow_id = Some(id.to_string());
            }
            if let Some(url) = auth_url {
                if app.last_auth_url.as_deref() != Some(url) {
                    app.last_auth_url = Some(url.to_string());
                    copy_text_everywhere(url, proto);
                    open_timeline_link(app, url, proto, tx);
                }
                let hint = if message.is_empty() {
                    format!("Sign-in URL copied & opened: {url}")
                } else {
                    format!("{message} (URL copied)")
                };
                app.set_toast(hint);
            } else if !message.is_empty() {
                app.set_toast(message);
            }
        }
        "succeeded" => {
            app.active_auth_flow_id = None;
            app.last_auth_url = None;
            app.set_toast(if message.is_empty() {
                "Signed in successfully."
            } else {
                message
            });
            if app.overlay == Overlay::Status {
                request_status(app, client, tx);
            }
        }
        "failed" | "cancelled" | "idle" => {
            app.active_auth_flow_id = None;
            app.last_auth_url = None;
            if !message.is_empty() {
                app.set_toast(message);
            }
            if app.overlay == Overlay::Status {
                request_status(app, client, tx);
            }
        }
        _ => {}
    }
}

pub(super) fn apply_bridge_event(
    ev: BridgeEvent,
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if ev.session_id.is_none() {
        match ev.event.as_str() {
            "auth.updated" => {
                handle_auth_updated_event(&ev.payload, app, proto, client, tx);
            }
            "daemon.update_pending" => {
                app.bridge_update_pending = true;
                if app.is_running || !app.pending_requests.is_empty() {
                    app.set_toast("Bridge updated — will reload when idle");
                }
            }
            "permissions.updated" => take_mode(app, &ev.payload),
            "daemon.restarting" => {
                app.bridge_reloading = true;
                app.conn_status = "Connecting".into();
                app.set_toast("Bridge reloading…");
            }
            "bridge.disconnected" if !app.should_quit => {
                // Whether a running turn survived is known once the session is attached again.
                app.pending_requests.clear();
                app.pending_background_tasks = 0;
                cleanup_active_hooks(app, tx);
                app.background_tasks.clear();
                let (workers, subagents): (Vec<_>, Vec<_>) =
                    app.subagents.drain(..).partition(|s| s.worker);
                app.subagents = workers;
                for sa in subagents {
                    proto.report_subagent(&sa.id, OscState::Clear, &app.osc_app, None, None);
                    app.open_subagent_panes.remove(&sa.id);
                }
                app.open_subagent_id = None;
                app.pause_active_todos();
                spawn_bridge_reconnect(app, client, tx);
            }
            _ => {}
        }
        return;
    }
    if ev.session_id.as_deref() != Some(app.session_id.as_str()) {
        return;
    }
    let p = &ev.payload;
    match ev.event.as_str() {
        "background_tasks.updated" => {
            if let Some(bg) = p.get("pendingBackgroundTasks").and_then(|v| v.as_u64()) {
                app.pending_background_tasks = bg as usize;
            }
            if let Some(arr) = p.get("tasks") {
                if let Ok(tasks) = serde_json::from_value::<Vec<BackgroundTaskItem>>(arr.clone()) {
                    sync_background_tasks(app, tasks, client, tx);
                }
            }
            prune_stale_bg_task_outputs(app);
            if !app.is_running && app.activity != ActivityState::Compacting {
                if app.pending_background_tasks > 0 {
                    app.activity = ActivityState::Waiting;
                    app.activity_detail = Some(if app.pending_background_tasks == 1 {
                        "background task".into()
                    } else {
                        format!("{} background tasks", app.pending_background_tasks)
                    });
                } else if app.activity == ActivityState::Waiting && app.pending_requests.is_empty()
                {
                    app.activity = ActivityState::Idle;
                    app.activity_detail = None;
                    if proto.is_working() && !(app.role == PaneRole::Main && app.team.will_wake()) {
                        proto.report_status(
                            OscState::Idle,
                            &app.osc_app,
                            None,
                            None,
                            Some(&app.title),
                            Some("Ready"),
                        );
                    }
                }
            }
        }
        "provider_thread.updated" => {
            if let Some(nt) = p.get("nativeThreadId").and_then(|v| v.as_str()) {
                let changed = app.native_thread_id.as_deref() != Some(nt);
                app.native_thread_id = Some(nt.to_string());
                if changed && !app.turns.is_empty() {
                    persist_session(app);
                    sync_herdr_resume(app, proto);
                }
            }
            if let Some(bg) = p.get("pendingBackgroundTasks").and_then(|v| v.as_u64()) {
                app.pending_background_tasks = bg as usize;
            }
            if let Some(arr) = p.get("backgroundTasks") {
                if let Ok(tasks) = serde_json::from_value::<Vec<BackgroundTaskItem>>(arr.clone()) {
                    sync_background_tasks(app, tasks, client, tx);
                }
            }
        }
        "session.status" => {
            let prev_native_id = app.native_thread_id.clone();
            let prev_model = app.model.clone();
            let prev_effort = app.effort.clone();
            let prev_speed = app.speed.clone();
            let prev_orch = app.orchestrator.clone();
            let prev_im = app.interaction_mode.clone();
            let prev_rm = app.runtime_mode.clone();
            if let Some(bg) = p.get("pendingBackgroundTasks").and_then(|v| v.as_u64()) {
                app.pending_background_tasks = bg as usize;
            }
            if let Some(arr) = p.get("backgroundTasks") {
                if let Ok(tasks) = serde_json::from_value::<Vec<BackgroundTaskItem>>(arr.clone()) {
                    sync_background_tasks(app, tasks, client, tx);
                }
            }
            if let Some(st) = p.get("harnessState").and_then(|v| v.as_str()) {
                if st == "error" && app.role == PaneRole::Viewer && app.is_running {
                    // The provider refused the turn. Only the pane that sent it hears so, and saves why.
                    fail_active_turn(app, "The turn could not start");
                    reload_viewed_turns(app, tx);
                }
                apply_harness_state(app, st);
            }
            if let Some(osc_app) = p.get("oscApp").and_then(|v| v.as_str()) {
                app.osc_app = osc_app.to_string();
            }
            if let Some(nt) = p.get("nativeThreadId") {
                app.native_thread_id = nt.as_str().map(String::from);
            }
            if let Some(m) = p.get("model").and_then(|v| v.as_str()) {
                app.model = m.to_string();
            }
            if let Some(mn) = p.get("modelName") {
                app.model_name = mn.as_str().map(String::from);
            }
            if let Some(eff) = p.get("effort") {
                app.effort = eff.as_str().map(String::from);
            }
            if let Some(spd) = p.get("speed") {
                app.speed = spd.as_str().map(String::from);
            }
            if let Some(orch) = p.get("orchestrator") {
                if !orch.is_null() {
                    if let Ok(parsed) = serde_json::from_value::<OrchestratorConfig>(orch.clone()) {
                        app.orchestrator = parsed;
                    }
                }
            }
            take_mode(app, p);
            if let Some(desc) = p.get("optionDescriptors") {
                if let Ok(parsed) = serde_json::from_value(desc.clone()) {
                    app.option_descriptors = parsed;
                }
            }
            if let Some(bg) = p.get("bgCompactionState").and_then(|v| v.as_str()) {
                app.bg_compaction = crate::state::app::BackgroundCompactionState::from_wire(bg);
            }
            if let Some(cm) = p.get("compactionMode").and_then(|v| v.as_str()) {
                app.compaction_mode = cm.to_string();
            }
            if app.native_thread_id != prev_native_id && !app.turns.is_empty() {
                persist_session(app);
            }
            if app.model != prev_model
                || app.effort != prev_effort
                || app.speed != prev_speed
                || app.orchestrator != prev_orch
            {
                persist_last_config(app);
            }
            if !has_persisted_turns(app)
                && (app.model != prev_model
                    || app.effort != prev_effort
                    || app.speed != prev_speed
                    || app.interaction_mode != prev_im
                    || app.runtime_mode != prev_rm)
            {
                sync_herdr_resume(app, proto);
            }
        }
        "session.compaction_state" => {
            if let Some(st) = p.get("state").and_then(|v| v.as_str()) {
                app.bg_compaction = crate::state::app::BackgroundCompactionState::from_wire(st);
            }
            if let Some(cm) = p.get("compactionMode").and_then(|v| v.as_str()) {
                app.compaction_mode = cm.to_string();
            }
        }
        "session.models_updated" => {
            if let Some(val) = p.get("models") {
                if let Ok(models) = serde_json::from_value(val.clone()) {
                    app.models = models;
                }
            }
            picker_models_changed(app);
            if let Some(val) = p.get("slashCommands") {
                if let Ok(cmds) = serde_json::from_value::<Vec<SlashCommandInfo>>(val.clone()) {
                    app.slash_commands = without_ours(cmds);
                }
            }
        }
        "auth.updated" => {
            handle_auth_updated_event(p, app, proto, client, tx);
            if matches!(
                p.get("phase").and_then(|v| v.as_str()),
                Some("succeeded" | "logged_out" | "signed_out")
            ) || matches!(
                p.get("status").and_then(|v| v.as_str()),
                Some("authenticated" | "unauthenticated")
            ) {
                request_drivers_list(app, client, tx, true);
            }
        }
        "session.title" => {
            if let Some(t) = p.get("title").and_then(|v| v.as_str()) {
                if !t.is_empty() {
                    app.title = t.to_string();
                    proto.update_status_title(t);
                    persist_session(app);
                }
            }
        }
        "assistant.delta" => {
            let item_id = p.get("itemId").and_then(|v| v.as_str()).unwrap_or("a");
            let delta = p.get("delta").and_then(|v| v.as_str()).unwrap_or("");
            let seq = p.get("seq").and_then(|v| v.as_u64());
            if !delta.is_empty() {
                if let Some(turn) = app.turns.last_mut() {
                    turn.append_assistant_delta_with_seq(item_id, delta, seq);
                }
                if app.is_running {
                    app.activity = ActivityState::Responding;
                    app.activity_detail = None;
                }
            }
        }
        "assistant.completed" => {
            let item_id = p.get("itemId").and_then(|v| v.as_str()).unwrap_or("a");
            let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let seq = p.get("seq").and_then(|v| v.as_u64());
            if let Some(turn) = app.turns.last_mut() {
                turn.set_assistant_final_with_seq(item_id, text, seq);
                for marker in text
                    .lines()
                    .filter_map(crate::ui::markdown::parse_syw_marker)
                {
                    let slot_id = marker.slot_id();
                    if let Some(source) =
                        crate::ui::kitty_media::load_syw_slot(slot_id).and_then(|slot| slot.source)
                    {
                        turn.media_sources.insert(slot_id, source);
                    }
                }
            }
        }
        "reasoning.delta" | "reasoning.completed" => {
            let item_id = p.get("itemId").and_then(|v| v.as_str()).unwrap_or("");
            let delta = p.get("delta").and_then(|v| v.as_str()).unwrap_or("");
            let full = p.get("text").and_then(|v| v.as_str());
            let summary = p.get("summary").and_then(|v| v.as_str()).unwrap_or("");
            let seq = p.get("seq").and_then(|v| v.as_u64());
            let completed = ev.event == "reasoning.completed";
            if ev.event == "reasoning.delta" && app.is_running {
                app.activity = ActivityState::Thinking;
                app.activity_detail = None;
            }
            if let Some(turn) = app.turns.last_mut() {
                turn.record_reasoning(item_id, delta, full, summary, completed, seq);
            }
        }
        "tool.updated" => {
            let Some(summary) = p.get("summary") else {
                return;
            };
            let seq = p.get("seq").and_then(|v| v.as_u64());
            let id = summary
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let item_type = summary
                .get("itemType")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            // One that waits for the user has done nothing yet, and one that was stopped is not done.
            let status = match summary.get("status").and_then(|v| v.as_str()) {
                None | Some("idle" | "pending" | "waiting") => "running",
                Some("cancelled" | "interrupted") => "failed",
                Some(status) => status,
            }
            .to_string();
            let label = summary
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or(&item_type)
                .to_string();
            let action_kind = summary
                .get("actionKind")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let kind_is_compaction = action_kind == "compaction";
            let file_path = summary
                .get("filePath")
                .and_then(|v| v.as_str())
                .map(String::from);
            let command = summary
                .get("command")
                .and_then(|v| v.as_str())
                .map(String::from);
            let exit_code = summary.get("exitCode").and_then(|v| v.as_i64());
            let viewed_image_path = summary
                .get("viewedImagePath")
                .and_then(|v| v.as_str())
                .map(String::from);
            let has_detail = summary
                .get("hasDetail")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let detail_preview = summary
                .get("detailPreview")
                .and_then(|v| v.as_str())
                .map(String::from);
            let mut drawer_fetch: Option<(String, bool, bool, bool)> = None;
            let mut started_new_running = false;
            if let Some(turn) = app.turns.last_mut() {
                if let Some(existing) = turn.tools.iter_mut().find(|t| t.id == id) {
                    existing.status = status.clone();
                    // A call of the team says more than the name of its tool.
                    if existing.action_kind != TEAM_ACTION {
                        existing.label = label.clone();
                        existing.action_kind = action_kind.clone();
                    }
                    if file_path.is_some() {
                        existing.file_path = file_path.clone();
                    }
                    if command.is_some() {
                        existing.command = command.clone();
                    }
                    existing.exit_code = exit_code;
                    existing.has_detail = has_detail || existing.has_detail;
                    if detail_preview.is_some() {
                        existing.detail_preview = detail_preview;
                    }
                    if viewed_image_path.is_some() {
                        existing.viewed_image_path = viewed_image_path;
                    }
                    if app.status_bar_expanded && status == "running" {
                        let needs = existing.expanded_output.is_none()
                            && existing.expanded_diff.is_none()
                            && existing.expanded_input.is_none();
                        let live = existing.item_type == "command_execution";
                        drawer_fetch =
                            Some((existing.id.clone(), existing.has_detail, needs, live));
                    }
                } else {
                    started_new_running = status == "running";
                    let live = item_type == "command_execution" && status == "running";
                    if app.status_bar_expanded && status == "running" {
                        drawer_fetch = Some((id.clone(), has_detail, true, live));
                    }
                    turn.tools.push(ToolItemState {
                        id: id.clone(),
                        item_type,
                        status: status.clone(),
                        label: label.clone(),
                        action_kind,
                        file_path,
                        command,
                        exit_code,
                        viewed_image_path,
                        viewed_image_size: None,
                        has_detail,
                        detail_preview,
                        expanded_input: None,
                        expanded_output: None,
                        expanded_diff: None,
                        live_output: String::new(),
                        live_running: true,
                        truncated: false,
                    });
                }
                turn.record_tool_in_timeline(&id, seq);
                if let Some(gs) = p.get("groupSummary").and_then(|v| v.as_str()) {
                    turn.group_summary = gs.to_string();
                } else {
                    turn.compute_group_summary();
                }
                // A command left in the background can end after its turn.
                if app.is_running {
                    let is_shown = |t: &&ToolItemState| {
                        t.status == "running" && (status != "running" || t.id == id)
                    };
                    if let Some(tool) = turn.tools.iter().rev().find(is_shown) {
                        app.activity = ActivityState::from_action_kind(&tool.action_kind);
                        app.activity_detail = short_activity_detail(
                            tool.file_path.as_deref(),
                            tool.command.as_deref(),
                            &tool.label,
                        );
                    } else {
                        app.activity = ActivityState::Thinking;
                        app.activity_detail = None;
                    }
                    app.active_turn_status_msg = Some(label.clone());
                    proto.report_status(
                        OscState::Working,
                        &app.osc_app,
                        None,
                        None,
                        Some(&app.title),
                        Some(&label),
                    );
                }
            }
            // It joins the tools of a turn that is over, where nobody would look for it.
            if !app.is_running && kind_is_compaction && status == "completed" {
                app.set_toast("Context compacted");
            }
            if started_new_running && app.status_bar_expanded {
                app.status_drawer_scroll = 0;
                app.status_drawer_follow_tail = true;
            }
            if let Some((tid, hd, needs, live)) = drawer_fetch {
                fetch_tool_detail(app.session_id.clone(), tid, hd, needs, live, client, tx);
            }
        }
        "command_output.frame" => {
            let item_id = p.get("itemId").and_then(|v| v.as_str()).unwrap_or("");
            let kind = p.get("kind").and_then(|v| v.as_str()).unwrap_or("append");
            let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let running = p.get("running").and_then(|v| v.as_bool()).unwrap_or(false);
            let truncated = p
                .get("truncated")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !item_id.is_empty() {
                let entry = app.bg_task_outputs.entry(item_id.to_string()).or_default();
                update_output(&mut entry.output, text, kind == "replace");
                entry.running = running;
                entry.truncated = truncated;
            }
            for turn in app.turns.iter_mut().rev() {
                if let Some(tool) = turn.tools.iter_mut().find(|t| t.id == item_id) {
                    update_output(&mut tool.live_output, text, kind == "replace");
                    tool.live_running = running;
                    tool.truncated = truncated;
                    break;
                }
            }
        }
        "media.sizes" => {
            if let Some(map) = p.get("mediaSizes").and_then(|v| v.as_object()) {
                if let Some(turn) = app.turns.last_mut() {
                    for (k, val) in map {
                        let w = val.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                        let h = val.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                        if w > 0 && h > 0 {
                            turn.media_sizes.insert(k.clone(), (w, h));
                        }
                    }
                }
            }
        }
        "plan.updated" => {
            if let Some(plan) = p.get("plan") {
                let text = plan
                    .get("markdown")
                    .or_else(|| plan.get("content"))
                    .or_else(|| plan.get("text"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !text.is_empty() {
                    if let Some(turn) = app.turns.last_mut() {
                        turn.proposed_plan = Some(text.to_string());
                    }
                }
            }
        }
        "turn.started" => {
            app.pending_recovery = None;
            if p.get("isContinuation").and_then(|v| v.as_bool()) == Some(true) {
                if let Some(turn) = app.turns.last_mut() {
                    turn.completed = false;
                    turn.status = "running".into();
                    turn.error = None;
                    turn.continue_after_end();
                } else {
                    let turn_id = format!("t-{}", app.turns.len() + app.hidden_earlier_turns + 1);
                    let mut turn = TurnState::new(turn_id, String::new());
                    turn.harness = Some(app.osc_app.clone());
                    app.turns.push(turn);
                    persist_session(app);
                    sync_herdr_resume(app, proto);
                }
            } else if app.role == PaneRole::Viewer {
                // The pane that sent the prompt has the turn already. This one has only the event.
                let shown = app.turns.len() + app.hidden_earlier_turns;
                let number = p.get("uiTurn").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let on_disk = app.turns.last().is_some_and(|t| !t.completed) && number == shown;
                if !on_disk {
                    let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    let turn_id = format!("t-{}", shown + 1);
                    let mut turn = TurnState::new(turn_id, text.to_string());
                    turn.harness = Some(app.osc_app.clone());
                    app.turns.push(turn);
                }
                app.follow_tail = true;
            }
            if app.role == PaneRole::Viewer
                || p.get("isContinuation").and_then(|v| v.as_bool()) == Some(true)
            {
                app.is_running = true;
                app.conn_status = "Running".into();
                app.activity = ActivityState::Thinking;
                app.activity_detail = p
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                app.turn_started_at = Some(std::time::Instant::now());
                proto.report_status(
                    OscState::Working,
                    &app.osc_app,
                    None,
                    None,
                    Some(&app.title),
                    Some("Continuing..."),
                );
            }
        }
        "steer.updated" => {
            let msg_id = p.get("messageId").and_then(|v| v.as_str()).unwrap_or("");
            let status = p.get("status").and_then(|v| v.as_str()).unwrap_or("");
            if !msg_id.is_empty() && !status.is_empty() {
                match status {
                    "sent" if app.role == PaneRole::Viewer => {
                        let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        if let Some(turn) = app.turns.last_mut() {
                            turn.record_steer(msg_id.into(), text.into(), Vec::new(), "sent");
                        }
                    }
                    "cancelled" if app.role == PaneRole::Viewer => {
                        let mut turns = app.turns.iter_mut().rev();
                        turns.find_map(|t| t.remove_steer(msg_id));
                    }
                    "cancelled" => {
                        let mut removed_from_completed = false;
                        let removed_from_turn = app.turns.iter_mut().rev().find_map(|t| {
                            let removed = t.remove_steer(msg_id)?;
                            removed_from_completed = t.completed;
                            Some(removed)
                        });
                        if removed_from_completed {
                            persist_session(app);
                        }
                        let stored_prompt = app
                            .active_steers
                            .iter()
                            .position(|(id, _)| id == msg_id)
                            .map(|idx| app.active_steers.remove(idx).1)
                            .or_else(|| {
                                removed_from_turn.map(|(text, attachments)| QueuedPrompt {
                                    raw_text: text.clone(),
                                    text,
                                    pasted_blocks: Vec::new(),
                                    attachments,
                                })
                            });
                        if let Some(prompt) = stored_prompt {
                            if app.is_running {
                                app.queued_prompts.insert(0, prompt);
                                app.set_toast("Steer wasn't read in time — queued for next turn");
                            } else if !app.session_id.is_empty() {
                                dispatch_turn_with_attachments(
                                    prompt.text,
                                    prompt.attachments,
                                    app,
                                    proto,
                                    client,
                                    tx,
                                );
                            } else {
                                app.queued_prompts.insert(0, prompt);
                            }
                        }
                    }
                    "completed" => {
                        let seq = p.get("seq").and_then(|v| v.as_u64());
                        for turn in app.turns.iter_mut().rev() {
                            if turn.update_steer_status(msg_id, "completed") {
                                if let Some(s) = seq {
                                    turn.update_steer_seq(msg_id, s);
                                }
                                break;
                            }
                        }
                        app.active_steers.retain(|(id, _)| id != msg_id);
                    }
                    "pending" => {
                        let seq = p.get("seq").and_then(|v| v.as_u64());
                        for turn in app.turns.iter_mut().rev() {
                            if turn.update_steer_status(msg_id, "pending") {
                                if let Some(s) = seq {
                                    turn.update_steer_seq(msg_id, s);
                                }
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "todos.updated" => {
            if let Some(arr) = p.get("steps").and_then(|v| v.as_array()) {
                let was_empty_or_done = app.todos.is_empty() || app.are_todos_all_done();
                app.todos = arr
                    .iter()
                    .filter_map(|s| {
                        let text = s.get("text")?.as_str()?.to_string();
                        let status = s
                            .get("status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("pending")
                            .to_string();
                        Some(TodoItem { text, status })
                    })
                    .collect();
                if !app.is_running {
                    app.pause_active_todos();
                }
                if app.todos.is_empty() || (was_empty_or_done && !app.are_todos_all_done()) {
                    app.todos_expanded = None;
                }
            }
        }
        "subagent.updated" => {
            if let Some(sa) = p.get("subagent") {
                let id = sa
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if !id.is_empty() {
                    let child_thread_id = sa
                        .get("childThreadId")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    let native_task_id = sa
                        .get("nativeTaskId")
                        .and_then(|v| v.as_str())
                        .or_else(|| {
                            sa.get("nativeTaskRef")
                                .and_then(|r| r.get("nativeId"))
                                .and_then(|v| v.as_str())
                        })
                        .map(String::from);
                    let title = sa
                        .get("title")
                        .or_else(|| sa.get("label"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("subagent")
                        .to_string();
                    let prompt = sa
                        .get("prompt")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let model = sa
                        .get("model")
                        .or_else(|| sa.get("executedModel"))
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    let status = sa
                        .get("status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("running")
                        .to_string();
                    let summary = sa
                        .get("summary")
                        .or_else(|| sa.get("result"))
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    let activity = sa
                        .get("activity")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    let step_count =
                        sa.get("stepCount").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let started_at_ms = sa
                        .get("startedAtMs")
                        .and_then(|v| v.as_u64())
                        .unwrap_or_else(|| now_ms() as u64);
                    let log_path = sa.get("logPath").and_then(|v| v.as_str()).map(String::from);
                    let external = sa
                        .get("external")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let command = sa.get("command").and_then(|v| v.as_str()).map(String::from);
                    let entries: Vec<SubagentEntry> = sa
                        .get("entries")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();

                    let updated_sa =
                        if let Some(existing) = app.subagents.iter_mut().find(|x| x.id == id) {
                            if child_thread_id.is_some() {
                                existing.child_thread_id = child_thread_id;
                            }
                            if native_task_id.is_some() {
                                existing.native_task_id = native_task_id;
                            }
                            if !title.is_empty() && title != "subagent" {
                                existing.title = title.clone();
                            }
                            if !prompt.is_empty() {
                                existing.prompt = prompt;
                            }
                            if model.is_some() {
                                existing.model = model;
                            }
                            existing.status = status.clone();
                            if summary.is_some() {
                                existing.summary = summary.clone();
                            }
                            if activity.is_some() || !existing.is_active() {
                                existing.activity = activity;
                            }
                            if step_count > existing.step_count {
                                existing.step_count = step_count;
                            }
                            if existing.started_at_ms == 0 {
                                existing.started_at_ms = started_at_ms;
                            }
                            if log_path.is_some() {
                                existing.log_path = log_path;
                            }
                            if external {
                                existing.external = true;
                            }
                            if command.is_some() {
                                existing.command = command;
                            }
                            if !entries.is_empty() {
                                existing.entries = entries;
                            }
                            existing.clone()
                        } else {
                            let created = SubagentState {
                                id: id.clone(),
                                child_thread_id,
                                native_task_id,
                                title: title.clone(),
                                prompt,
                                model,
                                status: status.clone(),
                                summary: summary.clone(),
                                activity,
                                step_count,
                                started_at: None,
                                started_at_ms,
                                log_path,
                                external,
                                command,
                                entries,
                                transcript: String::new(),
                                osc_app: None,
                                worker: false,
                            };
                            app.subagents.push(created.clone());
                            created
                        };

                    sync_subagent_hook_lifecycle(app, &updated_sa, tx);

                    let osc_st = subagent_osc_state(&status, app.is_running);
                    proto.report_subagent(
                        &id,
                        osc_st,
                        &app.osc_app,
                        Some(&updated_sa.title),
                        updated_sa.summary.as_deref(),
                    );
                }
            }
        }
        "subagent.activity" => {
            let sid = p.get("subagentId").and_then(|v| v.as_str()).unwrap_or("");
            if !sid.is_empty() {
                let updated_sa =
                    if let Some(existing) = app.subagents.iter_mut().find(|x| x.id == sid) {
                        if let Some(st) = p.get("status").and_then(|v| v.as_str()) {
                            existing.status = st.to_string();
                        }
                        if let Some(act) = p.get("activity") {
                            existing.activity = act.as_str().map(String::from);
                        }
                        if let Some(cnt) = p.get("stepCount").and_then(|v| v.as_u64()) {
                            existing.step_count = cnt as usize;
                        }
                        if let Some(lp) = p.get("logPath").and_then(|v| v.as_str()) {
                            existing.log_path = Some(lp.to_string());
                        }
                        if let Some(tr) = p.get("transcript").and_then(|v| v.as_str()) {
                            existing.transcript = tr.to_string();
                        }
                        if let Some(entries) = p.get("entries").and_then(|v| {
                            serde_json::from_value::<Vec<SubagentEntry>>(v.clone()).ok()
                        }) {
                            if !entries.is_empty() {
                                existing.entries = entries;
                            }
                        }
                        Some(existing.clone())
                    } else {
                        None
                    };
                if let Some(sa_snapshot) = updated_sa {
                    sync_subagent_hook_lifecycle(app, &sa_snapshot, tx);
                }
            }
        }
        "runtime_request.updated" => {
            if let Some(req) = p.get("request") {
                apply_runtime_request(req, app);
            }
        }
        "prompt_suggestion.updated" => {
            let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
            app.prompt_suggestion = if text.is_empty() {
                None
            } else {
                Some(text.to_string())
            };
        }
        "usage.updated" => {
            if let Some(u) = p.get("tokenUsage") {
                apply_token_usage_json(app, u);
            }
            if let Some(su) = p.get("sessionUsage") {
                apply_session_usage_json(app, su);
            }
        }
        "session.rules" if app.role == PaneRole::Main => {
            if let Some(notice) = rules_notice(p) {
                app.set_toast(notice);
            }
        }
        "skills.updated" => {
            if app.overlay == Overlay::Skills && p.get("skills").is_some() {
                app.overlay_data = p.clone();
                let len = filtered_skill_views(app).len();
                if len == 0 {
                    app.overlay_selected = 0;
                } else if app.overlay_selected >= len {
                    app.overlay_selected = len - 1;
                }
            }
        }
        "turn.completed" => {
            if p.get("isBackgroundCompaction").and_then(|v| v.as_bool()) == Some(true) {
                app.bg_compaction = crate::state::app::BackgroundCompactionState::Idle;
                if !app.is_running {
                    app.conn_status = "Warm".into();
                    end_compaction(app);
                }
                if let Some(nt) = p.get("nativeThreadId").and_then(|v| v.as_str()) {
                    app.native_thread_id = Some(nt.to_string());
                }
                return;
            }
            if let Some(bg) = p.get("pendingBackgroundTasks").and_then(|v| v.as_u64()) {
                app.pending_background_tasks = bg as usize;
            }
            if let Some(arr) = p.get("backgroundTasks") {
                if let Ok(tasks) = serde_json::from_value::<Vec<BackgroundTaskItem>>(arr.clone()) {
                    sync_background_tasks(app, tasks, client, tx);
                }
            }
            let was_compacting = !app.is_running && app.activity == ActivityState::Compacting;
            app.is_running = false;
            app.pause_active_todos();
            app.active_turn_status_msg = None;
            if p.get("status").and_then(|v| v.as_str()) != Some("completed") {
                // Nothing is left that waits for these.
                app.pending_requests.clear();
            }
            if let Some(started) = app.turn_started_at.take() {
                app.last_turn_duration = Some(started.elapsed());
            }
            let status = p
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("completed");
            if status != "failed" {
                app.pending_recovery = None;
            }
            app.conn_status = if status == "failed" { "Error" } else { "Warm" }.into();
            if status == "failed" {
                app.pending_background_tasks = 0;
                app.activity = ActivityState::Error;
                app.activity_detail = None;
            } else if status == "completed" && app.pending_background_tasks > 0 {
                app.activity = ActivityState::Waiting;
                app.activity_detail = Some(if app.pending_background_tasks == 1 {
                    "background task".into()
                } else {
                    format!("{} background tasks", app.pending_background_tasks)
                });
            } else {
                app.activity = ActivityState::Idle;
                app.activity_detail = None;
            }
            let failure = p["failure"]["message"].as_str().unwrap_or("Turn failed");
            if status == "failed" && was_compacting {
                app.set_toast(format!("Compaction failed: {failure}"));
            }
            // A compaction ends like this too, after a turn that was over long before.
            if let Some(turn) = app.turns.last_mut().filter(|t| !t.completed) {
                if status == "failed" {
                    turn.fail(failure);
                } else {
                    turn.completed = true;
                    turn.status = status.to_string();
                    turn.settle_pending_steers();
                    if status == "interrupted" {
                        // A forced stop kills the harness, so nobody else says that these ended.
                        let runs_on = |id: &str| {
                            app.background_tasks
                                .iter()
                                .any(|task| task.item_id.as_deref() == Some(id))
                        };
                        for tool in &mut turn.tools {
                            if tool.status == "running" && !runs_on(&tool.id) {
                                tool.status = "failed".into();
                            }
                        }
                    }
                }
                if let Some(arr) = p.get("retainedAssistantIds").and_then(|v| v.as_array()) {
                    for id in arr.iter().filter_map(|v| v.as_str()) {
                        turn.retained_assistant_ids.insert(id.to_string());
                    }
                }
            }
            app.active_steers.clear();
            prune_stale_bg_task_outputs(app);
            if let Some(nt) = p.get("nativeThreadId").and_then(|v| v.as_str()) {
                app.native_thread_id = Some(nt.to_string());
            }
            persist_session(app);
            sync_herdr_resume(app, proto);
            let finished_hook_sas: Vec<SubagentState> = app
                .subagents
                .iter()
                .filter(|sa| !sa.in_bar() && app.active_subagent_hooks.contains(&sa.id))
                .cloned()
                .collect();
            for sa in finished_hook_sas {
                sync_subagent_hook_lifecycle(app, &sa, tx);
            }
            for sa in app.subagents.iter().filter(|sa| !sa.worker) {
                if matches!(
                    sa.status.as_str(),
                    "idle" | "completed" | "cancelled" | "interrupted"
                ) {
                    proto.report_subagent(&sa.id, OscState::Clear, &app.osc_app, None, None);
                }
            }
            let team_waiting = team_waiting_after_turn(app, status);
            match app.role {
                PaneRole::Main => {
                    let c = client.clone();
                    let txc = tx.clone();
                    tokio::spawn(async move {
                        if let Ok(info) = c.call("daemon.info", None).await {
                            let _ = txc.send(InternalMsg::DaemonInfo(info));
                        }
                    });
                }
                PaneRole::Worker => {}
                PaneRole::Viewer => reload_viewed_turns(app, tx),
            }
            let aborted_before_start =
                p.get("abortedBeforeStart").and_then(|v| v.as_bool()) == Some(true);
            if let Some(turn_idx) = take_matching_quick_return(app) {
                if aborted_before_start {
                    let count = app.turns.len().saturating_sub(turn_idx).max(1);
                    apply_rewind_success(app, count, true, None, false, true);
                } else {
                    trigger_return_to_target(
                        app,
                        MessageActionTarget {
                            turn_idx,
                            role: MessageRole::User,
                        },
                        client,
                        tx,
                    );
                }
            } else if status == "completed" {
                send_queued(app, proto, client, tx);
            }
            if !app.is_running {
                if status == "failed" {
                    proto.report_status(
                        OscState::Error,
                        &app.osc_app,
                        None,
                        None,
                        Some(&app.title),
                        Some("Turn failed"),
                    );
                } else if team_waiting {
                    proto.report_status(
                        OscState::Working,
                        &app.osc_app,
                        None,
                        None,
                        Some(&app.title),
                        Some("Waiting on executors"),
                    );
                } else if status == "completed" && app.pending_background_tasks > 0 {
                    proto.report_status(
                        OscState::Working,
                        &app.osc_app,
                        None,
                        None,
                        Some(&app.title),
                        Some("Waiting on background tasks"),
                    );
                } else if app.role == PaneRole::Viewer {
                    proto.report_status(
                        OscState::Idle,
                        &app.osc_app,
                        None,
                        None,
                        Some(&app.title),
                        Some("Idle"),
                    );
                } else {
                    proto.report_status(
                        OscState::Done,
                        &app.osc_app,
                        None,
                        None,
                        Some(&app.title),
                        Some("Done"),
                    );
                }
            }
        }
        "turn.recovery_scheduled" => {
            if let Ok(rec) =
                serde_json::from_value::<crate::state::app::PendingRecoveryState>(p.clone())
            {
                let label = rec.countdown_label();
                app.pending_recovery = Some(rec);
                if !app.is_running {
                    app.activity = ActivityState::Waiting;
                    app.activity_detail = Some(label.clone());
                    proto.report_status(
                        OscState::Working,
                        &app.osc_app,
                        None,
                        None,
                        Some(&app.title),
                        Some(&label),
                    );
                }
            }
        }
        "turn.recovery_cleared" => {
            app.pending_recovery = None;
            if !app.is_running
                && app.activity == ActivityState::Waiting
                && app.pending_background_tasks == 0
            {
                let last_failed = app
                    .turns
                    .last()
                    .is_some_and(|t| t.status == "failed" || t.error.is_some());
                app.activity = if last_failed {
                    ActivityState::Error
                } else {
                    ActivityState::Idle
                };
                app.activity_detail = None;
            }
        }
        "session.closed" if app.role == PaneRole::Viewer => {
            app.is_running = false;
            app.pending_requests.clear();
            app.activity = ActivityState::Idle;
            app.activity_detail = None;
            proto.report_status(
                OscState::Clear,
                &app.osc_app,
                None,
                None,
                Some(&app.title),
                Some("Closed"),
            );
            view_session(app, client, tx);
        }
        "session.error" => {
            let msg = p
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("session error");
            fail_active_turn(app, msg);
            app.conn_status = "Error".into();
            app.set_toast(format!("Session error: {msg}"));
            proto.report_status(
                OscState::Error,
                &app.osc_app,
                None,
                None,
                Some(&app.title),
                Some(msg),
            );
            if let Some(turn_idx) = take_matching_quick_return(app) {
                trigger_return_to_target(
                    app,
                    MessageActionTarget {
                        turn_idx,
                        role: MessageRole::User,
                    },
                    client,
                    tx,
                );
            }
        }
        _ => {}
    }
}

/// Whether this completed orchestrator turn should stay in `Working` (suppressing a `"Done"`
/// notification) because it only yielded to wait for executors that will wake it again.
///
/// Direct user prompts (and wake turns steered by the user) that do not hand off to executors
/// still notify when they finish, even while earlier executors continue in the background.
fn team_waiting_after_turn(app: &AppState, status: &str) -> bool {
    if app.role != PaneRole::Main || status != "completed" || !app.team.will_wake() {
        return false;
    }
    let from_reports = app.turns.last().is_some_and(|t| {
        t.user_prompt.is_empty()
            && t.attachments.is_empty()
            && !t.team_reports.is_empty()
            && !t.work_timeline.iter().any(|e| {
                matches!(
                    e,
                    crate::state::app::WorkTimelineEntry::Steer { status, .. } if status != "cancelled"
                )
            })
    });
    from_reports || app.team.turn_handed_off
}

/// Adds to the output of a command, of which only the end is kept.
fn update_output(output: &mut String, text: &str, replace: bool) {
    const MAX_OUTPUT_BYTES: usize = 512 * 1024;
    if replace {
        output.clear();
    }
    output.push_str(text);
    let excess = output.len().saturating_sub(MAX_OUTPUT_BYTES);
    if excess > 0 {
        output.drain(..output.ceil_char_boundary(excess));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_output_keeps_its_end() {
        let mut output = String::new();
        update_output(&mut output, &"é".repeat(300 * 1024), false);
        update_output(&mut output, "done", false);
        assert!(output.len() <= 512 * 1024 && output.ends_with("édone"));
        update_output(&mut output, "new", true);
        assert_eq!(output, "new");
    }
}
