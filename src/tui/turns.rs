//! Starting, steering, rewinding and resuming turns.

use super::*;

fn parse_turn_count(cmd: &str, arg: &str) -> Result<usize, String> {
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        return Ok(1);
    }
    match trimmed.parse::<usize>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err(format!("Usage: {cmd} [count] (e.g. {cmd} or {cmd} 2)")),
    }
}

pub(super) fn parse_rewind_count(arg: &str) -> Result<usize, String> {
    parse_turn_count("/rewind", arg)
}

pub(super) fn parse_rollback_count(arg: &str) -> Result<usize, String> {
    parse_turn_count("/rollback", arg)
}

pub(super) async fn call_rewind_or_reseed(
    client: &BridgeClient,
    session_id: String,
    turns: usize,
    total_visible: usize,
    remaining_turns: usize,
    kept_summary: Option<String>,
    supports_rewind: bool,
    rollback_files: Option<bool>,
    fallback_params: SessionCreateParams,
) -> Result<Value, String> {
    if let Some(include_outside_repo) = rollback_files {
        let mut params = json!({
            "sessionId": session_id,
            "turns": turns,
            "totalVisibleTurns": total_visible,
            "includeOutsideRepo": include_outside_repo,
        });
        if let Some(ref summary) = kept_summary {
            params["keptTranscriptSummary"] = Value::String(summary.clone());
        }
        return client.call("session.rollback", Some(params)).await;
    }
    if supports_rewind {
        let mut params = json!({
            "sessionId": session_id,
            "turns": turns,
            "totalVisibleTurns": total_visible,
        });
        if let Some(ref summary) = kept_summary {
            params["keptTranscriptSummary"] = Value::String(summary.clone());
        }
        match client.call("session.rewind", Some(params)).await {
            Ok(v) => return Ok(v),
            Err(e) if e.contains("Unknown RPC method") => {}
            Err(e) => return Err(e),
        }
    }
    let val = serde_json::to_value(fallback_params).map_err(|e| e.to_string())?;
    let created = client.call("session.create", Some(val)).await?;
    let native_id = created
        .get("nativeThreadId")
        .cloned()
        .unwrap_or(Value::Null);
    Ok(json!({
        "ok": true,
        "rewound": turns,
        "remainingTurns": remaining_turns,
        "nativeThreadId": native_id,
        "mode": "reseeded",
        "reseeded": true,
    }))
}

pub(super) fn trigger_rewind(
    app: &mut AppState,
    arg: &str,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.is_running {
        app.set_toast("Stop the active turn first (Esc) before rewinding");
        return;
    }
    if app.session_state != SessionState::Live {
        app.set_toast("Session not ready yet");
        return;
    }
    if app.turns.is_empty() {
        app.set_toast("No turns to rewind");
        return;
    }
    let requested = match parse_rewind_count(arg) {
        Ok(n) => n,
        Err(msg) => {
            app.set_toast(msg);
            return;
        }
    };
    let count = requested.min(app.turns.len());
    app.set_toast(format!(
        "Rewinding {count} turn{}…",
        if count == 1 { "" } else { "s" }
    ));
    rewind_turns(app, count, true, None, client, tx);
}

/// The session on screen, to be opened again with a new provider thread that starts from `handoff`.
pub(super) fn reseed_params(app: &AppState, handoff: Option<String>) -> SessionCreateParams {
    SessionCreateParams {
        native_thread_id: None,
        handoff_context: handoff,
        ..params_without_handoff(app)
    }
}

/// Drops the last `count` turns from the conversation (and optionally rolls back files).
fn rewind_turns(
    app: &mut AppState,
    count: usize,
    restore_prompt: bool,
    rollback_files: Option<bool>,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let kept = app.turns.len().saturating_sub(count);
    let mut kept_turns = load_all_session_turns(app);
    kept_turns.truncate(app.hidden_earlier_turns + kept);
    let output_chars = app.settings.handoff_output_chars;
    let total_visible = app.hidden_earlier_turns + app.turns.len();
    let remaining = app.hidden_earlier_turns + kept;
    let supports_rewind = app.daemon_supports_rewind;
    let mut fallback_params = reseed_params(app, None);
    let request = app.begin_session_request();
    let c = client.clone();
    let sid = app.session_id.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let kept_summary = full_transcript_handoff(&c, &sid, kept_turns, output_chars).await;
        fallback_params.handoff_context = kept_summary.clone();
        let result = call_rewind_or_reseed(
            &c,
            sid,
            count,
            total_visible,
            remaining,
            kept_summary,
            supports_rewind,
            rollback_files,
            fallback_params,
        )
        .await;
        let _ = txc.send(InternalMsg::RewindDone {
            request,
            turns: count,
            restore_prompt,
            rollback_files: rollback_files.is_some(),
            result,
        });
    });
}

fn single_line_turn_preview(app: &AppState, turn_idx: usize, role: MessageRole) -> String {
    let Some(turn) = app.turns.get(turn_idx) else {
        return String::new();
    };
    let raw = match role {
        MessageRole::User => {
            if !turn.user_prompt.trim().is_empty() {
                turn.user_prompt.clone()
            } else if !turn.attachments.is_empty() {
                let n = turn.attachments.len();
                format!("Attached {n} item{}", if n == 1 { "" } else { "s" })
            } else {
                "(empty prompt)".into()
            }
        }
        MessageRole::Assistant => {
            let reply = turn.visible_assistant_text(app.global_collapsed);
            if !reply.trim().is_empty() {
                reply
            } else {
                "(assistant message)".into()
            }
        }
    };
    crate::ui::text::sanitize_terminal_text(&raw)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn open_rollback_confirm(
    app: &mut AppState,
    turns_to_drop: usize,
    restore_prompt: bool,
    target_label: String,
    target_preview: String,
) {
    let split_at = app.turns.len().saturating_sub(turns_to_drop);
    let first_dropped_turn_id = app.turns.get(split_at).map(|t| t.id.clone());
    app.message_action_target = None;
    app.rollback_confirm = Some(RollbackConfirmState {
        session_id: app.session_id.clone(),
        total_turns: app.hidden_earlier_turns + app.turns.len(),
        turns_to_drop,
        restore_prompt,
        first_dropped_turn_id,
        target_label,
        target_preview,
        include_outside_repo: false,
        step: RollbackConfirmStep::Review,
    });
    app.overlay = Overlay::RollbackConfirm;
    app.overlay_query.clear();
    // Safe default: Cancel (row 2 on Review step).
    app.overlay_selected = 2;
}

pub(super) fn trigger_rollback_command(app: &mut AppState, arg: &str) {
    if app.is_running {
        app.set_toast("Stop the active turn first (Esc) before rolling back");
        return;
    }
    if app.session_state != SessionState::Live {
        app.set_toast("Session not ready yet");
        return;
    }
    if app.turns.is_empty() {
        app.set_toast("No turns to roll back");
        return;
    }
    let requested = match parse_rollback_count(arg) {
        Ok(n) => n,
        Err(msg) => {
            app.set_toast(msg);
            return;
        }
    };
    let count = requested.min(app.turns.len());
    let first_dropped_idx = app.turns.len().saturating_sub(count);
    let abs_turn = app.hidden_earlier_turns + first_dropped_idx + 1;
    let abs_total = app.hidden_earlier_turns + app.turns.len();
    let target_label = format!("Turn {abs_turn}/{abs_total}");
    let target_preview = single_line_turn_preview(app, first_dropped_idx, MessageRole::User);
    open_rollback_confirm(app, count, true, target_label, target_preview);
}

pub(super) fn open_rollback_confirm_from_target(app: &mut AppState, target: MessageActionTarget) {
    if app.is_running {
        app.set_toast("Stop the active turn first (Esc) before rolling back");
        return;
    }
    if app.session_state != SessionState::Live {
        app.set_toast("Session not ready yet");
        return;
    }
    if target.turn_idx >= app.turns.len() {
        app.close_overlay();
        app.set_toast("Session changed — rollback cancelled; please reselect");
        return;
    }
    let count = target.dropped_turns(app.turns.len());
    if count == 0 {
        app.set_toast("Already at the latest message — use Fork to branch");
        return;
    }
    let abs_turn = app.hidden_earlier_turns + target.turn_idx + 1;
    let abs_total = app.hidden_earlier_turns + app.turns.len();
    let role_label = match target.role {
        MessageRole::User => "You",
        MessageRole::Assistant => "Assistant",
    };
    let target_label = format!("Turn {abs_turn}/{abs_total} · {role_label}");
    let target_preview = single_line_turn_preview(app, target.turn_idx, target.role);
    open_rollback_confirm(
        app,
        count,
        target.restores_prompt(),
        target_label,
        target_preview,
    );
}

pub(super) fn validate_rollback_state(
    app: &AppState,
    state: &RollbackConfirmState,
) -> Result<(), &'static str> {
    if app.is_running {
        return Err("Stop the active turn first (Esc) before rolling back");
    }
    if app.session_state != SessionState::Live {
        return Err("Session not ready yet");
    }
    if app.session_id != state.session_id {
        return Err("Session changed — rollback cancelled; please reselect");
    }
    let current_total = app.hidden_earlier_turns + app.turns.len();
    if current_total != state.total_turns
        || state.turns_to_drop == 0
        || state.turns_to_drop > app.turns.len()
    {
        return Err("Conversation changed — rollback cancelled; please reselect");
    }
    let split_at = app.turns.len().saturating_sub(state.turns_to_drop);
    let current_first_id = app.turns.get(split_at).map(|t| t.id.as_str());
    if current_first_id != state.first_dropped_turn_id.as_deref() {
        return Err("Conversation changed — rollback cancelled; please reselect");
    }
    Ok(())
}

pub(super) fn advance_rollback_to_confirm(app: &mut AppState) {
    let Some(state) = app.rollback_confirm.clone() else {
        app.close_overlay();
        return;
    };
    if let Err(msg) = validate_rollback_state(app, &state) {
        app.close_overlay();
        app.set_toast(msg);
        return;
    }
    if let Some(ref mut live) = app.rollback_confirm {
        live.step = RollbackConfirmStep::ConfirmDestructive;
    }
    // Safe default: Cancel (row 0 on ConfirmDestructive step).
    app.overlay_selected = 0;
}

pub(super) fn return_rollback_to_review(app: &mut AppState) {
    let Some(state) = app.rollback_confirm.clone() else {
        app.close_overlay();
        return;
    };
    if let Err(msg) = validate_rollback_state(app, &state) {
        app.close_overlay();
        app.set_toast(msg);
        return;
    }
    if let Some(ref mut live) = app.rollback_confirm {
        live.step = RollbackConfirmStep::Review;
    }
    app.overlay_selected = 2;
}

pub(super) fn confirm_and_execute_rollback(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let Some(state) = app.rollback_confirm.clone() else {
        app.close_overlay();
        return;
    };
    if state.step != RollbackConfirmStep::ConfirmDestructive {
        return;
    }
    if let Err(msg) = validate_rollback_state(app, &state) {
        app.close_overlay();
        app.set_toast(msg);
        return;
    }
    app.close_overlay();
    let count = state.turns_to_drop;
    app.set_toast(format!(
        "Rolling back {count} turn{} & files…",
        if count == 1 { "" } else { "s" }
    ));
    rewind_turns(
        app,
        count,
        state.restore_prompt,
        Some(state.include_outside_repo),
        client,
        tx,
    );
}

pub(super) fn open_message_actions(app: &mut AppState, turn_idx: usize, role: MessageRole) {
    if turn_idx >= app.turns.len() {
        return;
    }
    app.message_action_target = Some(MessageActionTarget { turn_idx, role });
    app.overlay = Overlay::MessageActions;
    app.overlay_query.clear();
    app.overlay_selected = 0;
    app.focused_turn = Some(turn_idx);
}

pub(super) fn trigger_fork_at_target(
    app: &mut AppState,
    target: MessageActionTarget,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if !can_leave_session(app) || !can_leave_team(app) {
        return;
    }
    if app.session_state != SessionState::Live {
        app.set_toast("Session not ready yet");
        return;
    }
    if target.turn_idx >= app.turns.len() {
        return;
    }
    leave_team(app);
    persist_session(app);
    let keep_visible = target.kept_turns().min(app.turns.len());
    let mut kept_all = if app.hidden_earlier_turns > 0 {
        history::load_hidden_prefix(&app.session_id, app.hidden_earlier_turns)
    } else {
        Vec::new()
    };
    kept_all.extend_from_slice(&app.turns[..keep_visible]);
    let output_chars = app.settings.handoff_output_chars;
    let total_all = app.hidden_earlier_turns + app.turns.len();
    let keep_all = app.hidden_earlier_turns + keep_visible;
    let target_user_prompt = kept_all
        .last()
        .map(|t| t.user_prompt.clone())
        .filter(|s| !s.trim().is_empty());
    let (restore_prompt, restore_attachments) = if target.restores_prompt() {
        app.turns
            .get(target.turn_idx)
            .map(|t| {
                let prompt = t.user_prompt.trim().to_string();
                let prompt = (!prompt.is_empty()).then_some(prompt);
                (prompt, t.attachments.clone())
            })
            .unwrap_or((None, Vec::new()))
    } else {
        (None, Vec::new())
    };
    let abs_turn = app.hidden_earlier_turns + target.turn_idx + 1;
    let label = format!("Forked from turn {abs_turn}");
    let title = app.title.clone();
    let use_bounded_reseed = !app.daemon_supports_bounded_fork && keep_all < total_all;
    let mut fallback_params = SessionCreateParams {
        session_id: None,
        ..reseed_params(app, None)
    };
    let request = app.begin_session_request();
    app.set_toast(format!("Forking from turn {abs_turn}…"));
    let c = client.clone();
    let sid = app.session_id.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let kept_summary = full_transcript_handoff(&c, &sid, kept_all.clone(), output_chars).await;
        let res = if use_bounded_reseed {
            fallback_params.handoff_context = kept_summary;
            attach_or_create_session(&c, fallback_params).await
        } else {
            let mut params = json!({
                "sessionId": sid,
                "closeSource": true,
                "keepTurns": keep_all,
                "totalVisibleTurns": total_all,
            });
            if let Some(summary) = kept_summary {
                params["keptTranscriptSummary"] = Value::String(summary);
            }
            if let Some(prompt) = target_user_prompt {
                params["targetUserPrompt"] = Value::String(prompt);
            }
            c.call("session.fork", Some(params))
                .await
                .and_then(|v| serde_json::from_value::<SessionInfo>(v).map_err(|e| e.to_string()))
        };
        let _ = txc.send(InternalMsg::SessionSwitched {
            request,
            info: res,
            label,
            resume: Some(PendingResumeState::Loaded {
                turns: kept_all,
                hidden: 0,
                title,
                used_tokens: None,
                context_window: None,
                restore_prompt,
                restore_attachments,
            }),
        });
    });
}

pub(super) fn restore_turn_into_composer(
    app: &mut AppState,
    prompt: Option<String>,
    attachments: Vec<Attachment>,
) -> (bool, bool) {
    let mut restored_prompt = false;
    let mut restored_atts = false;
    if app.composer_text.trim().is_empty() {
        if let Some(prompt) = prompt.filter(|s| !s.trim().is_empty()) {
            app.set_composer_text(&prompt);
            restored_prompt = true;
        }
    }
    if app.attachments.is_empty() && !attachments.is_empty() {
        restore_attachments(app, attachments);
        restored_atts = true;
    }
    (restored_prompt, restored_atts)
}

pub(super) fn composer_restore_toast_suffix(
    restored_prompt: bool,
    restored_atts: bool,
) -> &'static str {
    match (restored_prompt, restored_atts) {
        (true, true) => " — message & attachments restored to composer",
        (false, true) => " — attachments restored to composer",
        (true, false) => " — prompt restored to composer",
        (false, false) => "",
    }
}

pub(super) fn apply_rewind_success(
    app: &mut AppState,
    turns: usize,
    restore_prompt: bool,
    native_thread_id: Option<Option<String>>,
    reseeded: bool,
    aborted_before_start: bool,
) {
    apply_rewind_with_outcome(
        app,
        turns,
        restore_prompt,
        native_thread_id,
        reseeded,
        aborted_before_start,
        false,
        true,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_rewind_with_outcome(
    app: &mut AppState,
    turns: usize,
    restore_prompt: bool,
    native_thread_id: Option<Option<String>>,
    reseeded: bool,
    aborted_before_start: bool,
    rollback_files: bool,
    files_ok: bool,
    daemon_message: Option<&str>,
) {
    app.team.rewound |= !aborted_before_start && !app.team.workers.is_empty();
    let actual = turns.min(app.turns.len());
    let split_at = app.turns.len().saturating_sub(actual);
    let dropped = app.turns.split_off(split_at);
    let (restored_prompt, restored_atts) = if restore_prompt {
        let (prompt, attachments) = dropped
            .first()
            .map(|t| {
                let prompt = t.user_prompt.trim().to_string();
                let prompt = (!prompt.is_empty()).then_some(prompt);
                (prompt, t.attachments.clone())
            })
            .unwrap_or((None, Vec::new()));
        restore_turn_into_composer(app, prompt, attachments)
    } else {
        (false, false)
    };
    if let Some(nt_opt) = native_thread_id {
        app.native_thread_id = nt_opt;
    }
    if reseeded {
        app.used_tokens = None;
    }
    // The turn they were for is gone from the conversation.
    let unseen = std::mem::take(&mut app.team.given);
    app.team.put_back(unseen);
    app.expanded_tools.clear();
    app.focused_turn = None;
    app.message_action_target = None;
    app.rollback_confirm = None;
    app.pending_quick_return = None;
    app.prompt_suggestion = None;
    app.clear_selection();
    app.follow_tail = true;
    app.scroll_offset = 0;
    persist_session_even_if_empty(app);
    let note = composer_restore_toast_suffix(restored_prompt, restored_atts);
    if aborted_before_start {
        app.set_toast(format!("Cancelled before sending{note}"));
    } else if rollback_files {
        let daemon_msg = daemon_message
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(crate::ui::text::sanitize_terminal_text);
        if !files_ok {
            if let Some(msg) = daemon_msg {
                if msg.starts_with('⚠') {
                    app.set_toast(format!("{msg}{note}"));
                } else {
                    app.set_toast(format!("⚠ {msg}{note}"));
                }
            } else {
                let plural = if actual == 1 { "" } else { "s" };
                app.set_toast(format!(
                    "⚠ File rollback partially failed (conversation rewound -{actual} turn{plural}){note}"
                ));
            }
        } else if let Some(msg) = daemon_msg {
            app.set_toast(format!("{msg}{note}"));
        } else {
            let plural = if actual == 1 { "" } else { "s" };
            app.set_toast(format!("Rolled back {actual} turn{plural} & files{note}"));
        }
    } else {
        let plural = if actual == 1 { "" } else { "s" };
        app.set_toast(format!(
            "Context cleaned (-{actual} turn{plural}, files kept){note}"
        ));
    }
}

pub(super) fn take_matching_quick_return(app: &mut AppState) -> Option<usize> {
    let pqr = app.pending_quick_return.take()?;
    if pqr.session_id != app.session_id {
        return None;
    }
    app.turns.iter().rposition(|t| t.id == pqr.turn_id)
}

pub(super) fn arm_or_interrupt_active_turn(app: &mut AppState, client: &BridgeClient) {
    let now = now_ms();
    let already_quick_returning = app
        .pending_quick_return
        .as_ref()
        .is_some_and(|p| p.session_id == app.session_id);
    let quick_return = if already_quick_returning {
        true
    } else if app.can_quick_return_active_turn() {
        if let Some(last_turn) = app.turns.last() {
            app.pending_quick_return = Some(PendingQuickReturn {
                session_id: app.session_id.clone(),
                turn_id: last_turn.id.clone(),
            });
            true
        } else {
            false
        }
    } else {
        false
    };
    let force_window_ms = clamp_double_esc_force_ms(app.settings.double_esc_force_ms) as u128;
    let force = if already_quick_returning {
        true
    } else if quick_return {
        false
    } else {
        now.saturating_sub(app.last_esc_ms) < force_window_ms
    };
    app.last_esc_ms = now;
    let c = client.clone();
    let sid = app.session_id.clone();
    tokio::spawn(async move {
        let _ = c
            .call(
                "turn.interrupt",
                Some(json!({ "sessionId": sid, "force": force })),
            )
            .await;
    });
    if quick_return {
        app.set_toast(if force {
            "Force stopping & returning message to composer…"
        } else {
            "Interrupting & returning message to composer… (Esc again to force stop)"
        });
    } else {
        app.set_toast(if force {
            "Force stopping..."
        } else {
            "Interrupting turn (Esc again to force stop)"
        });
    }
}

pub(super) fn trigger_return_to_target(
    app: &mut AppState,
    target: MessageActionTarget,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.is_running {
        app.set_toast("Stop the active turn first (Esc) before returning to an earlier message");
        return;
    }
    if app.session_state != SessionState::Live {
        app.set_toast("Session not ready yet");
        return;
    }
    if target.turn_idx >= app.turns.len() {
        return;
    }
    let count = target.dropped_turns(app.turns.len());
    if count == 0 {
        app.set_toast("Already at the latest message — no later turns to clear");
        return;
    }
    let abs_turn = app.hidden_earlier_turns + target.turn_idx + 1;
    app.set_toast(format!("Cleaning context back to turn {abs_turn}…"));
    rewind_turns(app, count, target.restores_prompt(), None, client, tx);
}

pub(super) fn trigger_continue_turn(
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.is_running {
        app.set_toast("A turn is already running");
        return;
    }
    if app.session_state != SessionState::Live {
        app.set_toast("Still connecting to bridge daemon...");
        return;
    }
    if app.turns.is_empty() && app.native_thread_id.is_none() {
        app.set_toast("Nothing to continue yet");
        return;
    }
    app.pending_recovery = None;
    app.pending_quick_return = None;
    app.quick_return_turn = None;
    if let Some(turn) = app.turns.last_mut() {
        turn.completed = false;
        turn.status = "running".into();
        turn.error = None;
    } else {
        let turn_id = format!("t-{}", app.turns.len() + app.hidden_earlier_turns + 1);
        let mut turn = TurnState::new(turn_id, String::new());
        turn.harness = Some(app.osc_app.clone());
        app.turns.push(turn);
        persist_session(app);
        sync_herdr_resume(app, proto);
    }
    app.follow_tail = true;
    app.is_running = true;
    app.conn_status = "Running".into();
    app.activity = ActivityState::Thinking;
    app.activity_detail = Some("Continuing...".into());
    app.turn_started_at = Some(std::time::Instant::now());
    proto.report_status(
        OscState::Working,
        &app.osc_app,
        None,
        None,
        Some(&app.title),
        Some("Continuing..."),
    );

    let c = client.clone();
    let sid = app.session_id.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let res = c
            .call(
                "turn.resume",
                Some(json!({
                    "sessionId": &sid,
                    "reason": "manual",
                })),
            )
            .await;
        match res {
            Ok(val) => {
                let mode = val
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("native")
                    .to_string();
                let _ = txc.send(InternalMsg::TurnResumed { mode });
            }
            Err(error) => {
                let _ = txc.send(InternalMsg::TurnError {
                    session_id: sid,
                    prompt: None,
                    error,
                });
            }
        }
    });
}

pub(super) fn cancel_pending_recovery(app: &mut AppState, client: &BridgeClient) {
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
    if !app.session_id.is_empty() {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let c = client.clone();
            let sid = app.session_id.clone();
            rt.spawn(async move {
                let _ = c
                    .call("turn.cancelRecovery", Some(json!({ "sessionId": sid })))
                    .await;
            });
        }
    }
    app.set_toast("Cancelled auto-resume — use /continue to resume manually");
}

pub(super) fn trigger_compact(
    app: &mut AppState,
    instructions: &str,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.session_state != SessionState::Live {
        app.set_toast("Session not ready yet");
        return;
    }
    if app.is_running {
        app.set_toast("Wait for the active turn to finish before compacting");
        return;
    }
    if app.activity == ActivityState::Compacting {
        app.set_toast("Compaction already in progress");
        return;
    }
    app.activity = ActivityState::Compacting;
    app.activity_detail = Some("context".into());
    app.set_toast("Compacting thread…");
    let c = client.clone();
    let sid = app.session_id.clone();
    let instr = instructions.to_string();
    let txc = tx.clone();
    tokio::spawn(async move {
        let mut params = json!({ "sessionId": sid });
        if !instr.is_empty() {
            params["instructions"] = Value::String(instr);
        }
        let (begun, message) = match c.call("session.compact", Some(params)).await {
            Ok(v) => (
                v["ok"] == true && v["appliedPrepared"] != true,
                v["message"]
                    .as_str()
                    .unwrap_or("Compaction updated.")
                    .into(),
            ),
            Err(e) => (false, format!("compact failed: {e}")),
        };
        let _ = txc.send(InternalMsg::CompactAnswered {
            session_id: sid,
            begun,
            message,
        });
    });
}

/// Stops waiting for a compaction that the bridge will not report the end of.
pub(super) fn end_compaction(app: &mut AppState) {
    if !app.is_running && app.activity == ActivityState::Compacting {
        app.activity = ActivityState::Idle;
        app.activity_detail = None;
    }
}

/// Keeps a prompt until the session can take it, and tries again if it could not be opened.
pub(super) fn queue_until_ready(
    prompt: QueuedPrompt,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    app.queued_prompts.push(prompt);
    app.set_toast("Queued — sends when the session is ready");
    if app.session_state == SessionState::Failed {
        spawn_bridge_reconnect(app, client, tx);
    }
}

/// Sends the first queued prompt now: into the running turn, or as the next one.
pub(super) fn send_first_queued(
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    // The bridge takes no prompt while it compacts.
    let compacting = !app.is_running && app.activity == ActivityState::Compacting;
    if app.queued_prompts.is_empty() || compacting {
        return;
    }
    let next = app.queued_prompts.remove(0);
    if app.is_running {
        steer_queued_prompt(next, app, client, tx);
    } else {
        dispatch_turn_with_attachments(next.text, next.attachments, app, proto, client, tx);
    }
}

/// Sends queued prompts while nothing stands in the way. A queued command may leave the session
/// idle, so this goes on until a turn starts, a command needs the user, or the queue is empty.
pub(super) fn send_queued(
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let overlay = app.overlay.clone();
    while app.session_state == SessionState::Live
        && !app.is_running
        && !app.should_quit
        && app.activity != ActivityState::Compacting
        && app.overlay == overlay
        && !app.queued_prompts.is_empty()
    {
        let next = app.queued_prompts.remove(0);
        dispatch_turn_with_attachments(next.text, next.attachments, app, proto, client, tx);
    }
}

/// Ends the turn on screen when the bridge will not report its end.
pub(super) fn fail_active_turn(app: &mut AppState, error: &str) {
    app.is_running = false;
    app.pause_active_todos();
    app.active_steers.clear();
    app.pending_requests.clear();
    app.pending_background_tasks = 0;
    app.active_turn_status_msg = None;
    if let Some(started) = app.turn_started_at.take() {
        app.last_turn_duration = Some(started.elapsed());
    }
    app.quick_return_turn = None;
    app.activity = ActivityState::Error;
    app.activity_detail = None;
    if let Some(turn) = app.turns.last_mut().filter(|t| !t.completed) {
        turn.fail(error);
    }
    persist_session(app);
}

pub(super) fn dispatch_turn(
    text: String,
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let trimmed = text.trim();
    if is_local_slash(trimmed, &app.plugins) {
        dispatch_turn_with_attachments(text, Vec::new(), app, proto, client, tx);
        return;
    }
    let atts = std::mem::take(&mut app.attachments);
    dispatch_turn_with_attachments(text, atts, app, proto, client, tx);
}

pub(super) fn restore_attachments(app: &mut AppState, attachments: Vec<Attachment>) {
    if !attachments.is_empty() {
        app.attachments.extend(attachments);
    }
}

pub(super) fn dispatch_turn_with_attachments(
    text: String,
    attachments: Vec<Attachment>,
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() && attachments.is_empty() {
        return;
    }
    if app.role == PaneRole::Main && try_handle_local_slash(&trimmed, app, proto, client, tx) {
        restore_attachments(app, attachments);
        return;
    }
    if app.session_state != SessionState::Live {
        queue_until_ready(QueuedPrompt::new(trimmed, attachments), app, client, tx);
        return;
    }
    start_turn(trimmed, attachments, app, proto, client, tx);
}

const MODE_CHANGE_ABORT_ERROR: &str = "Permission mode change was not confirmed — prompt not sent";

pub(super) fn handle_turn_error(
    app: &mut AppState,
    prompt: Option<QueuedPrompt>,
    error: String,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    // The turn never started, so the orchestrator has not seen these.
    let unseen = std::mem::take(&mut app.team.given);
    app.team.put_back(unseen);
    if let Some(prompt) = prompt
        .as_ref()
        .filter(|_| error.contains("already running"))
    {
        // The harness started a turn by itself in the meantime. Wait for that one.
        if app.turns.last().is_some_and(|t| t.is_empty_reply()) {
            app.turns.pop();
            persist_session(app);
        }
        if prompt.text.is_empty() && prompt.attachments.is_empty() {
            return;
        }
        app.queued_prompts.insert(0, prompt.clone());
        app.set_toast("Another turn is running — your message is queued");
        return;
    }
    let is_mode_abort = error == MODE_CHANGE_ABORT_ERROR || error.contains("Permission mode is ");
    if is_mode_abort && app.role == PaneRole::Main && !app.team.without_user {
        app.is_running = false;
        app.pause_active_todos();
        app.active_steers.clear();
        app.pending_requests.clear();
        app.pending_background_tasks = 0;
        app.active_turn_status_msg = None;
        app.turn_started_at = None;
        app.quick_return_turn = None;
        app.pending_quick_return = None;
        app.activity = ActivityState::Idle;
        app.activity_detail = None;
        app.conn_status = if app.session_state == SessionState::Live {
            "Connected".into()
        } else {
            "Error".into()
        };
        let (has_prompt, has_atts, restored_prompt, restored_atts) = match prompt {
            Some(p) => {
                let hp = !p.text.is_empty();
                let ha = !p.attachments.is_empty();
                let (rp, ra) = restore_turn_into_composer(app, hp.then_some(p.text), p.attachments);
                (hp, ha, rp, ra)
            }
            None => (false, false, false, false),
        };
        let all_recovered = (!has_prompt || restored_prompt) && (!has_atts || restored_atts);
        if all_recovered && app.turns.last().is_some_and(|t| t.is_empty_reply()) {
            app.turns.pop();
            persist_session_even_if_empty(app);
        } else if let Some(turn) = app.turns.last_mut().filter(|t| !t.completed) {
            turn.fail(&error);
            persist_session(app);
        }
        let note = composer_restore_toast_suffix(restored_prompt, restored_atts);
        let effective = if app.is_lifted() {
            format!("Bypass all ({})", app.permission_mode().label())
        } else {
            app.permission_mode().label().to_string()
        };
        app.set_toast(format!("{error} (mode: {effective}){note}"));
        proto.report_status(
            OscState::Error,
            &app.osc_app,
            None,
            None,
            Some(&app.title),
            Some(&error),
        );
        return;
    }
    fail_active_turn(app, &error);
    // Another turn would most likely fail the same way.
    app.team.held = true;
    app.conn_status = "Error".into();
    proto.report_status(
        OscState::Error,
        &app.osc_app,
        None,
        None,
        Some(&app.title),
        Some(&error),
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

/// Starts a turn with a prompt, and with what executors have reported since the last one. Without
/// a prompt, their reports are all of it.
pub(super) fn start_turn(
    trimmed: String,
    attachments: Vec<Attachment>,
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let team_reports = reports_for_turn(app, &trimmed);
    if app.title == "eixo" && !(trimmed.is_empty() && attachments.is_empty()) {
        let short: String = if !trimmed.is_empty() {
            trimmed
                .lines()
                .next()
                .unwrap_or(&trimmed)
                .chars()
                .take(48)
                .collect()
        } else if let Some(first) = attachments.first() {
            first.name.chars().take(48).collect()
        } else {
            "Attachment".into()
        };
        app.title = short.clone();
        proto.set_title(&short);
    }
    if !trimmed.is_empty() && app.role == PaneRole::Main {
        app.prompt_history.push(trimmed.clone());
    }
    app.prompt_suggestion = None;
    app.clear_completed_todos_if_all_done();
    for sa in &app.subagents {
        if !sa.in_bar() {
            proto.report_subagent(&sa.id, OscState::Clear, &app.osc_app, None, None);
        }
    }
    if app.closed_bg_snapshot.is_some()
        || app.active_open_subagent().is_some_and(|s| !s.is_active())
    {
        app.close_bg_terminal();
    }
    let turn_id = format!("t-{}", app.turns.len() + app.hidden_earlier_turns + 1);
    let mut turn = TurnState::new(turn_id.clone(), trimmed.clone());
    turn.harness = Some(app.osc_app.clone());
    turn.attachments = attachments.clone();
    let sent_text = with_reports(&team_reports, &trimmed);
    turn.team_reports = team_reports;
    app.turns.push(turn);
    persist_session(app);
    sync_herdr_resume(app, proto);
    app.follow_tail = true;
    app.status_drawer_scroll = 0;
    app.status_drawer_follow_tail = true;
    app.is_running = true;
    app.pending_quick_return = None;
    app.pending_recovery = None;
    app.conn_status = "Running".into();
    app.activity = ActivityState::Thinking;
    app.activity_detail = None;
    let now = std::time::Instant::now();
    app.turn_started_at = Some(now);
    app.quick_return_turn =
        (!trimmed.is_empty() || !attachments.is_empty()).then_some((turn_id, now));
    proto.report_status(
        OscState::Working,
        &app.osc_app,
        None,
        None,
        Some(&app.title),
        Some("Thinking..."),
    );

    let c = client.clone();
    let sid = app.session_id.clone();
    let att_json: Vec<Value> = attachments
        .iter()
        .map(|a| a.to_chat_attachment_json())
        .collect();
    apply_mode_choice(app, client, tx);
    let effective_mode = effective_permission_mode(app);
    let preflight_error = if app.role == PaneRole::Worker && app.mode_sync_failed {
        Some(MODE_CHANGE_ABORT_ERROR.to_string())
    } else if let Some(req) = app.explicit_mode.filter(|&req| req != effective_mode) {
        let actual_desc = if app.bypass_all && effective_mode == PermissionMode::Bypass {
            format!("{} (global bypass is active)", effective_mode.label())
        } else {
            effective_mode.label().to_string()
        };
        Some(format!(
            "Permission mode is {actual_desc}, expected {} — turn not started.",
            req.label()
        ))
    } else {
        None
    };
    let expected_mode = app.explicit_mode.unwrap_or(effective_mode);
    let mode_sent = app.mode_sent.take();
    let params = json!({
        "sessionId": &sid,
        "text": sent_text,
        "attachments": att_json,
        // Lets a rewind find the provider's turns for this one.
        "uiTurn": app.turns.len() + app.hidden_earlier_turns,
        "expectedMode": permission_mode_wire_name(expected_mode),
    });
    let txc = tx.clone();
    tokio::spawn(async move {
        if let Some(error) = preflight_error {
            let _ = txc.send(InternalMsg::TurnError {
                session_id: sid,
                prompt: Some(QueuedPrompt::new(trimmed, attachments)),
                error,
            });
            return;
        }
        if let Some(sent) = mode_sent {
            // The turn is to run in the mode that the bar shows.
            // `done.send(())` fires only on confirmed success; drop means rejected, disconnected, or superseded.
            if sent.await.is_err() {
                let _ = txc.send(InternalMsg::TurnError {
                    session_id: sid,
                    prompt: Some(QueuedPrompt::new(trimmed, attachments)),
                    error: MODE_CHANGE_ABORT_ERROR.into(),
                });
                return;
            }
        }
        if let Err(error) = c.call("turn.start", Some(params)).await {
            let _ = txc.send(InternalMsg::TurnError {
                session_id: sid,
                prompt: Some(QueuedPrompt::new(trimmed, attachments)),
                error,
            });
        }
    });
}

const STEER_RETRIES: usize = 20;
const STEER_RETRY: Duration = Duration::from_millis(250);

pub(super) fn steer_queued_prompt(
    prompt: QueuedPrompt,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.role == PaneRole::Main && is_local_slash(prompt.text.trim(), &app.plugins) {
        app.queued_prompts.insert(0, prompt);
        app.set_toast("Commands run when the turn finishes");
        return;
    }
    let trimmed = prompt.text.trim().to_string();
    if trimmed.is_empty() && prompt.attachments.is_empty() {
        return;
    }
    if !trimmed.is_empty() && app.role == PaneRole::Main {
        app.prompt_history.push(trimmed.clone());
    }
    app.steer_seq = app.steer_seq.wrapping_add(1);
    let message_id = format!(
        "steer:{}:{}:{}",
        std::process::id(),
        now_ms(),
        app.steer_seq
    );
    if let Some(turn) = app.turns.last_mut() {
        turn.record_steer(
            message_id.clone(),
            trimmed.clone(),
            prompt.attachments.clone(),
            "sending",
        );
    }
    app.active_steers.push((message_id.clone(), prompt.clone()));
    app.follow_tail = true;

    let c = client.clone();
    let sid = app.session_id.clone();
    let sid_ok = sid.clone();
    let sid_err = sid.clone();
    let msg_id_rpc = message_id.clone();
    let msg_id_ok = message_id.clone();
    let msg_id_err = message_id;
    let txc = tx.clone();
    let att_json: Vec<Value> = prompt
        .attachments
        .iter()
        .map(|a| a.to_chat_attachment_json())
        .collect();
    let params = json!({
        "sessionId": sid,
        "messageId": msg_id_rpc,
        "text": trimmed,
        "attachments": att_json
    });
    tokio::spawn(async move {
        let mut answer = c.call("turn.steer", Some(params.clone())).await;
        // The provider needs a moment until it can take a message for a new turn.
        for _ in 0..STEER_RETRIES {
            if !answer.as_ref().is_err_and(|e| e.contains("still starting")) {
                break;
            }
            tokio::time::sleep(STEER_RETRY).await;
            answer = c.call("turn.steer", Some(params.clone())).await;
        }
        match answer {
            Ok(res) => {
                let seq = res.get("seq").and_then(|v| v.as_u64());
                let _ = txc.send(InternalMsg::SteerSent {
                    session_id: sid_ok,
                    message_id: msg_id_ok,
                    seq,
                });
            }
            Err(e) => {
                let _ = txc.send(InternalMsg::SteerFailed {
                    session_id: sid_err,
                    message_id: msg_id_err,
                    prompt,
                    error: e,
                });
            }
        }
    });
}
