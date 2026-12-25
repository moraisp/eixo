//! Changing what the agent may do without asking.

use super::*;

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
            let (done, sent) = tokio::sync::oneshot::channel();
            app.mode_sent = Some(sent);
            let (interaction, runtime) = (mode.interaction(), mode.runtime());
            send_mode_set(
                app.session_id.clone(),
                Some(interaction.into()),
                runtime.map(String::from),
                Some(done),
                client,
                tx,
            );
        }
    }
}

/// Sends a mode to the bridge. `done` is dropped when it has answered.
pub(super) fn send_mode_set(
    session_id: String,
    interaction: Option<String>,
    runtime: Option<String>,
    done: Option<tokio::sync::oneshot::Sender<()>>,
    client: &BridgeClient,
    tx: &Tx,
) {
    let (client, tx) = (client.clone(), tx.clone());
    tokio::spawn(async move {
        let mut params = json!({ "sessionId": session_id });
        if let Some(interaction) = interaction {
            params["interactionMode"] = Value::String(interaction);
        }
        if let Some(runtime) = runtime {
            params["runtimeMode"] = Value::String(runtime);
        }
        let value = match client.call("mode.set", Some(params)).await {
            Ok(value) => value,
            Err(e) => json!({ "ok": false, "message": format!("The mode did not change: {e}") }),
        };
        drop(done);
        let _ = tx.send(InternalMsg::ModeUpdated { session_id, value });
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
pub(super) fn mode_updated(app: &mut AppState, value: &Value, proto: &TerminalProto) {
    // The user may have gone on to another mode since.
    if app.mode_choice.as_ref().is_some_and(|c| c.due.is_none()) {
        app.mode_choice = None;
    }
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        let message = value.get("message").and_then(Value::as_str);
        app.set_toast(message.unwrap_or("The harness does not have this mode"));
        return;
    }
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
