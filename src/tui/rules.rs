//! `/rules`: the list of standing instructions, its keys, and the toast about them.

use super::*;

const FILE_IS_GONE: &str = "The file of this rule is gone";

pub(super) fn request_rules(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    app.overlay = Overlay::Rules;
    app.overlay_query.clear();
    app.overlay_selected = 0;
    app.overlay_data = Value::Null;
    app.rules_filter_mode = false;
    let (client, tx) = (client.clone(), tx.clone());
    let params = rules_params(app);
    tokio::spawn(async move {
        let list = client.call("rules.list", Some(params)).await;
        let _ = tx.send(InternalMsg::RulesList(list));
    });
}

/// Without a session, the list is the one that a new session of the harness would get.
fn rules_params(app: &AppState) -> Value {
    if app.session_id.is_empty() {
        json!({ "driver": app.driver })
    } else {
        json!({ "sessionId": app.session_id })
    }
}

pub(super) fn show_rules(app: &mut AppState, list: Result<Value, String>) {
    if app.overlay != Overlay::Rules {
        return;
    }
    match list {
        Ok(list) => app.overlay_data = list,
        Err(e) => {
            app.overlay_data = json!({ "rules": [] });
            app.set_toast(format!("Rules error: {e}"));
        }
    }
    let count = filtered_rules(app).len();
    app.overlay_selected = step_index(app.overlay_selected, count, 0);
}

pub(super) fn toggle_rule(
    app: &mut AppState,
    idx: usize,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let Some(rule) = filtered_rules(app).into_iter().nth(idx) else {
        return;
    };
    if rule.is_gone() {
        app.set_toast(FILE_IS_GONE);
        return;
    }
    let mut params = rules_params(app);
    params["id"] = json!(rule.id);
    params["enabled"] = json!(!rule.enabled);
    let (client, tx) = (client.clone(), tx.clone());
    tokio::spawn(async move {
        let result = client.call("rules.toggle", Some(params)).await;
        let _ = tx.send(InternalMsg::RuleToggled {
            id: rule.id,
            enabled: !rule.enabled,
            result,
        });
    });
}

pub(super) fn on_rule_toggled(
    app: &mut AppState,
    id: &str,
    enabled: bool,
    result: Result<Value, String>,
) {
    let id = one_line(id);
    match result {
        Ok(list) => {
            let on_off = if enabled { "on" } else { "off" };
            let from = if list["taken"] == true {
                "from the next /new"
            } else {
                "in this session"
            };
            show_rules(app, Ok(list));
            app.set_toast(format!("Rule {id} is {on_off} {from}"));
        }
        Err(e) => app.set_toast(format!("Could not switch rule {id}: {e}")),
    }
}

pub(super) fn open_rule(app: &mut AppState, idx: usize) {
    let Some(rule) = filtered_rules(app).into_iter().nth(idx) else {
        return;
    };
    let title = one_line(&rule.id);
    match &rule.path {
        Some(path) => open_doc_path_at_line(app, Path::new(path), &title, None),
        None => open_doc_text(app, &title, sanitize_terminal_text(&rule.text)),
    }
}

/// Esc first leaves the filter, then empties it. False if there is nothing left but to close.
pub(super) fn leave_rules_filter(app: &mut AppState) -> bool {
    if app.rules_filter_mode {
        app.rules_filter_mode = false;
        return true;
    }
    if app.overlay_query.is_empty() {
        return false;
    }
    app.overlay_query.clear();
    app.overlay_selected = 0;
    true
}

pub(super) fn on_rules_key(
    ev: KeyEvent,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    proto: &TerminalProto,
) {
    let count = filtered_rules(app).len();
    let step = |app: &mut AppState, delta| {
        app.overlay_selected = step_index(app.overlay_selected, count, delta);
    };
    let is_plain = !ev
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    match ev.code {
        KeyCode::Up => step(app, -1),
        KeyCode::Down => step(app, 1),
        KeyCode::PageUp => step(app, -8),
        KeyCode::PageDown => step(app, 8),
        KeyCode::Home => app.overlay_selected = 0,
        KeyCode::End => app.overlay_selected = count.saturating_sub(1),
        KeyCode::Backspace => {
            app.overlay_query.pop();
            app.overlay_selected = 0;
        }
        KeyCode::Enter if app.rules_filter_mode => app.rules_filter_mode = false,
        KeyCode::Enter => open_rule(app, app.overlay_selected),
        KeyCode::Char(c) if is_plain && app.rules_filter_mode => {
            app.overlay_query.push(c);
            app.overlay_selected = 0;
        }
        KeyCode::Char(' ') if is_plain => toggle_rule(app, app.overlay_selected, client, tx),
        KeyCode::Char('/') if is_plain => app.rules_filter_mode = true,
        KeyCode::Char('k') if is_plain => step(app, -1),
        KeyCode::Char('j') if is_plain => step(app, 1),
        KeyCode::Char('y') if is_plain => {
            let Some(rule) = filtered_rules(app).into_iter().nth(app.overlay_selected) else {
                return;
            };
            match rule.path {
                Some(path) => {
                    copy_text_everywhere(&path, proto);
                    app.set_toast("Copied path via OSC 52 / wl-copy");
                }
                None if rule.built_in => app.set_toast("Built in: this rule has no file"),
                None => app.set_toast(FILE_IS_GONE),
            }
        }
        _ => {}
    }
}

/// What to say when a session has taken its rules: files that are new or changed, and rules that
/// were left out. A toast has little room, so the reasons of several are only in `/rules`.
pub(super) fn rules_notice(payload: &Value) -> Option<String> {
    let entries = |key: &str| payload[key].as_array().cloned().unwrap_or_default();
    let id = |entry: &Value| one_line(entry["id"].as_str().unwrap_or("?"));
    let changed = entries("changed");
    let mut parts = Vec::new();
    for (is_new, word) in [(true, "New"), (false, "Changed")] {
        let of_kind = changed.iter().filter(|entry| entry["isNew"] == is_new);
        let ids: Vec<String> = of_kind.map(id).collect();
        if !ids.is_empty() {
            let plural = if ids.len() == 1 { "" } else { "s" };
            parts.push(format!("{word} rule{plural}: {}", ids.join(", ")));
        }
    }
    match entries("skipped").as_slice() {
        [] => {}
        [entry] => {
            let reason = one_line(entry["reason"].as_str().unwrap_or("error"));
            let reason = reason.trim_end_matches('.');
            parts.push(format!("Rule {} was left out: {reason}", id(entry)));
        }
        several => {
            let ids: Vec<String> = several.iter().map(id).collect();
            parts.push(format!("Left out: {}", ids.join(", ")));
        }
    }
    if let Some(problem) = payload["problem"].as_str() {
        parts.push(one_line(problem));
    }
    (!parts.is_empty()).then(|| format!("{} (see /rules)", parts.join(" · ")))
}
