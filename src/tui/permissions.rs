//! Changing what the agent may do without asking.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(crate) fn permission_mode_wire_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Plan => "plan",
        PermissionMode::Ask => "ask",
        PermissionMode::Edits => "edits",
        PermissionMode::Auto => "auto",
        PermissionMode::Bypass => "bypass",
    }
}

/// The effective mode the session runs in, taking global bypass into account (Plan stays Plan).
pub(super) fn effective_permission_mode(app: &AppState) -> PermissionMode {
    let mode = app.permission_mode();
    if app.bypass_all && mode != PermissionMode::Plan {
        PermissionMode::Bypass
    } else {
        mode
    }
}

/// The explicit permission mode passed on the command line (`--plan`, `--ask`, `--edits`,
/// `--auto`, `--bypass`), or `None` if the user did not pass a mode flag.
pub(crate) fn explicit_cli_mode(opts: &CliOptions) -> Option<PermissionMode> {
    if opts.interaction_mode.is_none() && opts.runtime_mode.is_none() {
        return None;
    }
    let interaction = opts.interaction_mode.as_deref().unwrap_or("default");
    let runtime = opts.runtime_mode.as_deref().unwrap_or("approval-required");
    Some(PermissionMode::from_wire(interaction, runtime))
}

/// The effective mode of a `SessionInfo` returned by the daemon, including global bypass.
pub(crate) fn effective_session_mode(info: &SessionInfo) -> PermissionMode {
    let mode = PermissionMode::from_wire(&info.interaction_mode, &info.runtime_mode);
    if info.bypass_all && mode != PermissionMode::Plan {
        PermissionMode::Bypass
    } else {
        mode
    }
}

/// Checks whether the daemon supports `expectedMode` enforcement on `turn.start`.
/// When an explicit mode was requested on the CLI, an older daemon that cannot enforce it is refused.
pub(crate) fn check_daemon_supports_expected_mode(
    daemon_info: Option<&Value>,
    explicit: Option<PermissionMode>,
) -> Result<bool, String> {
    let supported = daemon_info
        .and_then(|v| v.get("supportsExpectedMode"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if let Some(mode) = explicit {
        if !supported {
            return Err(format!(
                "the running bridge daemon does not support enforcing {} mode on turn start \
                 (restart or reload the daemon first)",
                mode.label()
            ));
        }
    }
    Ok(supported)
}

/// Verifies that an attached or newly created session's effective mode matches an explicit CLI flag.
pub(crate) fn check_session_mode_match(
    info: &SessionInfo,
    explicit: Option<PermissionMode>,
    attached: bool,
) -> Result<(), String> {
    let Some(requested) = explicit else {
        return Ok(());
    };
    let actual = effective_session_mode(info);
    if actual == requested {
        return Ok(());
    }
    let via_bypass = info.bypass_all && info.interaction_mode != "plan";
    let actual_desc = if via_bypass {
        format!("{} (global bypass is active)", actual.label())
    } else {
        actual.label().to_string()
    };
    if attached {
        Err(format!(
            "session {} is already open in {} mode, which conflicts with requested {} mode \
             (switch or close the other terminal, or omit the mode flag to use its current mode)",
            info.session_id,
            actual_desc,
            requested.label()
        ))
    } else {
        Err(format!(
            "session {} opened in {} mode, which conflicts with requested {} mode",
            info.session_id,
            actual_desc,
            requested.label()
        ))
    }
}

/// Attaches to an existing live session or creates a new one for headless `-p` / `-p --team`,
/// rejecting any conflicting explicit permission mode without changing another terminal's mode.
pub(crate) async fn attach_or_create_session_for_headless(
    client: &BridgeClient,
    params: SessionCreateParams,
    explicit: Option<PermissionMode>,
) -> Result<(SessionInfo, bool), String> {
    let (info, attached) = attach_or_create_session_status(client, params).await?;
    if let Err(e) = check_session_mode_match(&info, explicit, attached) {
        let _ = client
            .call(
                "session.close",
                Some(json!({ "sessionId": info.session_id })),
            )
            .await;
        return Err(e);
    }
    Ok((info, attached))
}

/// Invalidates any in-flight `mode.set` so its reply cannot overwrite newer state or release a turn.
pub(super) fn invalidate_pending_mode(app: &mut AppState) {
    app.mode_seq.fetch_add(1, Ordering::SeqCst);
    app.mode_sent = None;
    app.mode_sync_failed = false;
}

/// What the daemon needs to know of our settings, for `permissions.set`.
pub(super) fn permission_params(app: &AppState) -> Value {
    let mut params = json!({
        "safetyPrompts": app.settings.bypass_safety_prompts,
        "secretHook": app.settings.secret_hook,
        "secretHookTimeoutMs": app.settings.secret_hook_timeout_secs * 1_000,
    });
    // The user may have chosen otherwise in another terminal since, and then that holds.
    if app.bypass_all {
        params["restoreBypassAll"] = Value::Bool(true);
    }
    params
}

pub(super) fn send_permissions(params: Value, client: &BridgeClient) {
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let client = client.clone();
    rt.spawn(async move {
        let _ = client.call("permissions.set", Some(params)).await;
    });
}

/// Turns bypass for all sessions on or off, until eixo closes.
pub(super) fn set_bypass_all(app: &mut AppState, on: bool, client: &BridgeClient) {
    app.bypass_all = on;
    send_permissions(json!({ "bypassAll": on }), client);
    app.set_toast(if on {
        "Bypass is on for all sessions, except in Plan. Only safety checks ask. /bypass turns it off"
    } else {
        "Bypass is off. Each session goes by its own mode again"
    });
}

/// The next mode that the harness has, once the user stays with it for a moment.
pub(super) fn cycle_mode(app: &mut AppState) {
    let all = PermissionMode::ALL;
    let at = all.iter().position(|m| *m == app.permission_mode());
    let after = all.iter().cycle().skip(at.unwrap_or(0) + 1);
    let Some(mode) = after.take(all.len()).find(|m| app.has_mode(**m)) else {
        return;
    };
    invalidate_pending_mode(app);
    let delay = Duration::from_millis(app.settings.mode_switch_debounce_ms as u64);
    app.mode_choice = Some(ModeChoice {
        mode: *mode,
        due: Some(Instant::now() + delay),
    });
}

/// Leaves plan mode for the mode from before it, or enters it.
pub(super) fn toggle_plan(app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    let mode = match app.permission_mode() {
        PermissionMode::Plan => PermissionMode::from_wire("default", &app.runtime_mode),
        _ => PermissionMode::Plan,
    };
    choose_mode(app, mode, client, tx);
}

pub(super) fn open_mode_picker(app: &mut AppState) {
    let mode = app.permission_mode();
    app.overlay = Overlay::Mode;
    app.overlay_query.clear();
    app.overlay_selected = PermissionMode::ALL
        .iter()
        .position(|m| *m == mode)
        .unwrap_or(0);
}

pub(super) fn choose_mode(
    app: &mut AppState,
    mode: PermissionMode,
    client: &BridgeClient,
    tx: &Tx,
) {
    if !app.has_mode(mode) {
        app.set_toast(format!("{} has no {} mode", app.osc_app, mode.label()));
        return;
    }
    invalidate_pending_mode(app);
    app.mode_choice = Some(ModeChoice {
        mode,
        due: Some(Instant::now()),
    });
    apply_mode_choice(app, client, tx);
}

/// Puts the picked mode into force, whether its delay is over or not.
pub(super) fn apply_mode_choice(app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    let Some(choice) = app.mode_choice.as_mut().filter(|c| c.due.is_some()) else {
        return;
    };
    let mode = choice.mode;
    match app.session_state {
        // It is sent when the session is there.
        SessionState::Opening => {}
        SessionState::Failed => {
            app.mode_choice = None;
            app.set_permission_mode(mode);
            persist_session(app);
        }
        SessionState::Live => {
            choice.due = None;
            let seq = app.mode_seq.fetch_add(1, Ordering::SeqCst) + 1;
            let (done, sent) = tokio::sync::oneshot::channel();
            app.mode_sent = Some(sent);
            let (interaction, runtime) = (mode.interaction(), mode.runtime());
            send_mode_set(
                app.session_id.clone(),
                seq,
                Arc::clone(&app.mode_seq),
                Some(interaction.into()),
                runtime.map(String::from),
                Some(done),
                client,
                tx,
            );
        }
    }
}

/// Sends a mode change for a team executor, updates `session.mode_choice` so pending turns
/// capture the target `expectedMode`, and wires `session.mode_sent` so they wait for confirmation.
pub(super) fn send_worker_mode_set(
    session: &mut AppState,
    target_mode: PermissionMode,
    interaction: Option<String>,
    runtime: Option<String>,
    client: &BridgeClient,
    tx: &Tx,
) {
    if interaction.is_none() && runtime.is_none() {
        return;
    }
    let seq = session.mode_seq.fetch_add(1, Ordering::SeqCst) + 1;
    session.mode_sync_failed = false;
    session.mode_choice = Some(ModeChoice {
        mode: target_mode,
        due: None,
    });
    let (done, sent) = tokio::sync::oneshot::channel();
    session.mode_sent = Some(sent);
    send_mode_set(
        session.session_id.clone(),
        seq,
        Arc::clone(&session.mode_seq),
        interaction,
        runtime,
        Some(done),
        client,
        tx,
    );
}

fn mode_reply_confirms(value: &Value, interaction: Option<&str>, runtime: Option<&str>) -> bool {
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    if let Some(req) = interaction {
        if value.get("interactionMode").and_then(Value::as_str) != Some(req) {
            return false;
        }
    }
    if let Some(req) = runtime {
        if value.get("runtimeMode").and_then(Value::as_str) != Some(req) {
            return false;
        }
    }
    true
}

/// Sends a mode to the bridge. `done` receives `()` only when the bridge confirms the requested
/// mode and no newer mode choice has superseded this request.
#[allow(clippy::too_many_arguments)]
pub(super) fn send_mode_set(
    session_id: String,
    seq: u64,
    current_seq: Arc<AtomicU64>,
    interaction: Option<String>,
    runtime: Option<String>,
    done: Option<tokio::sync::oneshot::Sender<()>>,
    client: &BridgeClient,
    tx: &Tx,
) {
    let (client, tx) = (client.clone(), tx.clone());
    tokio::spawn(async move {
        let mut params = json!({ "sessionId": session_id });
        if let Some(ref interaction) = interaction {
            params["interactionMode"] = Value::String(interaction.clone());
        }
        if let Some(ref runtime) = runtime {
            params["runtimeMode"] = Value::String(runtime.clone());
        }
        let (confirmed, value) = match client.call("mode.set", Some(params)).await {
            Ok(value) => {
                let ok = mode_reply_confirms(&value, interaction.as_deref(), runtime.as_deref());
                let value = if ok {
                    value
                } else {
                    let msg = value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("The bridge did not confirm the requested permission mode");
                    json!({ "ok": false, "message": msg })
                };
                (ok, value)
            }
            Err(e) => (
                false,
                json!({ "ok": false, "message": format!("The mode did not change: {e}") }),
            ),
        };
        if current_seq.load(Ordering::SeqCst) != seq {
            // Superseded by a newer mode choice: drop `done` without sending and suppress stale reply.
            return;
        }
        if confirmed {
            if let Some(done) = done {
                let _ = done.send(());
            }
        }
        let _ = tx.send(InternalMsg::ModeUpdated {
            session_id,
            seq,
            value,
        });
    });
}

/// Takes what the bridge says about the mode of a session, with an event or as an answer.
pub(super) fn take_mode(app: &mut AppState, value: &Value) {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(String::from);
    if let Some(interaction) = text("interactionMode") {
        app.interaction_mode = interaction;
    }
    if let Some(runtime) = text("runtimeMode") {
        app.runtime_mode = runtime;
    }
    if let Some(modes) = value.get("runtimeModes").and_then(Value::as_array) {
        let modes = modes.iter().filter_map(Value::as_str);
        app.runtime_modes = modes.map(String::from).collect();
    }
    if let Some(on) = value.get("bypassAll").and_then(Value::as_bool) {
        app.bypass_all = on;
    }
    if let Some(later) = value.get("modeNextTurn").and_then(Value::as_bool) {
        app.mode_next_turn = later;
    }
}

/// `mode.set` was answered.
pub(super) fn mode_updated(app: &mut AppState, seq: u64, value: &Value, proto: &TerminalProto) {
    if app.mode_seq.load(Ordering::SeqCst) != seq {
        return;
    }
    // This request is settled; clear `mode_sent` so a refused change never poisons a later prompt.
    app.mode_sent = None;
    // The user may have gone on to another mode since.
    if app.mode_choice.as_ref().is_some_and(|c| c.due.is_none()) {
        app.mode_choice = None;
    }
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        app.mode_sync_failed = true;
        let message = value.get("message").and_then(Value::as_str);
        app.set_toast(message.unwrap_or("The harness does not have this mode"));
        return;
    }
    app.mode_sync_failed = false;
    take_mode(app, value);
    persist_session(app);
    sync_herdr_resume(app, proto);
}

/// When the mode that the user has cycled to is to take effect.
pub(super) fn mode_due(app: &AppState) -> Option<Instant> {
    let choice = app.mode_choice.as_ref()?;
    choice
        .due
        .filter(|_| app.session_state != SessionState::Opening)
}
