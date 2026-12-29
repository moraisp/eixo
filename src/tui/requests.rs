//! What waits for the user: approvals, questions and secrets, and how keys and clicks answer them.

use super::*;
use crate::state::requests::{Confirmed, RequestOption, SecretPrompt, SecretScript};
use crate::ui::request_card::RequestHit;
use crossterm::event::KeyEventKind;

/// Shows, updates or removes something that the harness or the bridge asks.
pub(super) fn apply_runtime_request(value: &Value, app: &mut AppState) {
    let id = text_of(value, "id").unwrap_or_default();
    if text_of(value, "status").is_some_and(|status| status != "pending") {
        app.pending_requests.retain(|r| r.id != id);
        return;
    }
    let request = parse_request(id, value);
    match app.pending_requests.iter_mut().find(|r| r.id == request.id) {
        // It comes again with the same content, and must not undo what the user has typed.
        Some(shown) if shown.asks_the_same(&request) => {}
        Some(shown) => *shown = request,
        None => app.pending_requests.push(request),
    }
    app.activity = ActivityState::Waiting;
    app.activity_detail = None;
}

fn text_of(value: &Value, key: &str) -> Option<String> {
    let text = value.get(key).and_then(Value::as_str)?;
    (!text.trim().is_empty()).then(|| text.to_string())
}

fn texts_of(value: &Value, key: &str) -> Vec<String> {
    let items = value.get(key).and_then(Value::as_array);
    let texts = items.into_iter().flatten().filter_map(Value::as_str);
    texts.map(String::from).collect()
}

fn flag_of(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

fn parse_request(id: String, value: &Value) -> PendingRequest {
    let kind = text_of(value, "requestKind").or_else(|| text_of(value, "kind"));
    let kind = kind.as_deref().unwrap_or("permission");
    let base = PendingRequest {
        id,
        kind: BlockedKind::Permission.as_str().into(),
        reason: text_of(value, "reason").or_else(|| text_of(value, "message")),
        cwd: text_of(value, "cwd"),
        ..Default::default()
    };
    if let Some(secret) = value.get("secret").filter(|s| s.is_object()) {
        return PendingRequest {
            kind: BlockedKind::Auth.as_str().into(),
            title: "Secret".into(),
            prompt: text_of(value, "prompt").unwrap_or_default(),
            secret: Some(parse_secret(secret)),
            ..base
        };
    }
    if kind == "user_input"
        || text_of(value, "kind").as_deref() == Some("user_input")
        || value.get("questions").is_some()
    {
        let questions = value.get("questions").and_then(Value::as_array);
        let mut request = PendingRequest {
            kind: BlockedKind::Question.as_str().into(),
            title: "Input requested".into(),
            is_user_input: true,
            questions: questions
                .into_iter()
                .flatten()
                .filter_map(parse_question)
                .collect(),
            ..base
        };
        request.start_questions();
        return request;
    }
    let title = text_of(value, "appName")
        .or_else(|| text_of(value, "title"))
        .unwrap_or_else(|| {
            let name = match kind {
                "command" => "Run command",
                "file-read" => "Read files",
                "file-change" => "Change files",
                "mcp-elicitation" => "A tool asks",
                "permission" => "More permission",
                _ => "Approval requested",
            };
            name.into()
        });
    let options = value.get("options").and_then(Value::as_array);
    let mut options: Vec<RequestOption> = options
        .into_iter()
        .flatten()
        .map(|o| {
            let decision = text_of(o, "decision").or_else(|| text_of(o, "id"));
            let decision = decision.unwrap_or_else(|| "accept".into());
            RequestOption {
                label: text_of(o, "label").unwrap_or_else(|| decision.clone()),
                description: text_of(o, "description").unwrap_or_default(),
                warning: text_of(o, "warning"),
                value: decision,
                preview: None,
            }
        })
        .collect();
    if options.is_empty() {
        options = vec![
            RequestOption::new("accept", "Allow"),
            RequestOption::new("acceptForSession", "Allow for session"),
            RequestOption::new("decline", "Deny"),
        ];
    }
    let prompt = text_of(value, "prompt");
    PendingRequest {
        kind: match kind {
            "question" => BlockedKind::Question,
            "auth" => BlockedKind::Auth,
            _ => BlockedKind::Permission,
        }
        .as_str()
        .into(),
        title,
        // Without a prompt the reason is all there is, so it takes that place.
        reason: base.reason.clone().filter(|_| prompt.is_some()),
        prompt: prompt.or(base.reason.clone()).unwrap_or_default(),
        safety_check: text_of(value, "fullAccessOverride").is_some(),
        options,
        ..base
    }
}

fn parse_question(value: &Value) -> Option<UserInputQuestion> {
    let options = value.get("options").and_then(Value::as_array);
    let options = options.into_iter().flatten().filter_map(|o| {
        let label = text_of(o, "label")?;
        Some(RequestOption {
            value: text_of(o, "value").unwrap_or_else(|| label.clone()),
            description: text_of(o, "description").unwrap_or_default(),
            preview: text_of(o, "preview"),
            warning: text_of(o, "warning"),
            label,
        })
    });
    let least = value.get("minSelections").and_then(Value::as_u64);
    Some(UserInputQuestion {
        id: value.get("id")?.as_str()?.to_string(),
        header: text_of(value, "header").unwrap_or_else(|| "Question".into()),
        question: text_of(value, "question").unwrap_or_default(),
        options: options.collect(),
        multi_select: flag_of(value, "multiSelect").unwrap_or(false),
        // Upstream leaves it out where it is allowed.
        allow_custom: flag_of(value, "allowCustomAnswer").unwrap_or(true),
        min_selections: least.unwrap_or(0) as usize,
        initial: text_of(value, "initialAnswer"),
    })
}

fn parse_secret(value: &Value) -> SecretPrompt {
    let script = value.get("script").filter(|s| s.is_object());
    SecretPrompt {
        from: text_of(value, "from").unwrap_or_else(|| "program".into()),
        argv: texts_of(value, "argv"),
        program: text_of(value, "program"),
        goes_to: text_of(value, "goesTo").unwrap_or_default(),
        masked: flag_of(value, "masked").unwrap_or(true),
        again: flag_of(value, "again").unwrap_or(false),
        chain: texts_of(value, "chain"),
        warnings: texts_of(value, "warnings"),
        script: script.map(|s| SecretScript {
            path: text_of(s, "path").unwrap_or_default(),
            text: text_of(s, "text").unwrap_or_default(),
            truncated: flag_of(s, "truncated").unwrap_or(false),
        }),
        shows_script: false,
    }
}

/// What the terminal may say about a request. A secret gets no details: they end up in
/// notifications and in the history of whatever shows them.
fn status_text(request: &PendingRequest) -> String {
    let what = match &request.secret {
        Some(secret) => match secret.from.as_str() {
            "sudo" => "sudo asks for your password",
            "polkit" => "pkexec asks for your password",
            _ => "A secret is needed",
        }
        .to_string(),
        None if request.is_user_input || request.asked_by.is_none() => {
            let text = [&request.prompt, &request.title];
            let text = text.into_iter().find(|t| !t.trim().is_empty());
            text.cloned().unwrap_or_default()
        }
        None => request.title.clone(),
    };
    match &request.asked_by {
        Some(by) => format!("{}: {what}", by.worker_id),
        None => what,
    }
}

/// Tells the terminal what waits for the user. Each request notifies once, also while another one is
/// still open, and with the last answer the status goes on to what the session does.
pub(super) fn report_requests(app: &mut AppState, proto: &mut TerminalProto) {
    let waiting: Vec<String> = app
        .pending_requests
        .iter()
        .map(PendingRequest::key)
        .collect();
    if waiting == app.reported_requests && (waiting.is_empty() || proto.is_blocked()) {
        return;
    }
    let blocked = |proto: &mut TerminalProto, request: &PendingRequest, notifies: bool| {
        let kind = match request.kind.as_str() {
            "question" => BlockedKind::Question,
            "auth" => BlockedKind::Auth,
            _ => BlockedKind::Permission,
        };
        proto.report_blocked(
            &app.osc_app,
            kind,
            &app.title,
            &status_text(request),
            notifies,
        );
    };
    let reported = &app.reported_requests;
    let new: Vec<_> = app
        .pending_requests
        .iter()
        .filter(|r| !reported.contains(&r.key()))
        .collect();
    for request in &new {
        blocked(proto, request, true);
    }
    match app.pending_requests.first() {
        // The status is about the request on screen.
        Some(first) if new.len() != 1 || new[0].key() != first.key() => {
            blocked(proto, first, false)
        }
        Some(_) => {}
        None if proto.is_blocked() => {
            let working = app.is_running
                || (app.role == PaneRole::Main && app.team.will_wake())
                || app.pending_background_tasks > 0;
            let (state, text) = match working {
                true => (OscState::Working, "Resumed"),
                false => (OscState::Idle, "Ready"),
            };
            let title = Some(app.title.as_str());
            proto.report_status(state, &app.osc_app, None, None, title, Some(text));
        }
        None => {}
    }
    if waiting.is_empty() && app.activity == ActivityState::Waiting {
        app.activity = match app.is_running {
            true => ActivityState::Thinking,
            false => ActivityState::Idle,
        };
        app.activity_detail = None;
    }
    app.reported_requests = waiting;
}

/// Answers a request of the session, or of the executor that it came from.
pub(super) fn respond(
    app: &mut AppState,
    request: PendingRequest,
    mut answer: Value,
    client: &BridgeClient,
    tx: &Tx,
) {
    app.request_answered_at = Some(Instant::now());
    let mut session_id = app.session_id.clone();
    if let Some(origin) = request.asked_by {
        session_id = origin.session_id;
        if let Some(worker) = app.team.by_session_mut(&session_id) {
            worker.app.pending_requests.retain(|r| r.id != request.id);
        }
    }
    answer["sessionId"] = Value::String(session_id.clone());
    answer["requestId"] = Value::String(request.id);
    let (client, tx) = (client.clone(), tx.clone());
    tokio::spawn(async move {
        let msg = match client.call("request.respond", Some(answer)).await {
            // The agent did not wait for the answer, and its turn is over.
            Ok(v) => match v.get("prompt").and_then(Value::as_str) {
                Some(prompt) => InternalMsg::AnswerIsPrompt {
                    session_id,
                    prompt: prompt.to_string(),
                },
                None => return,
            },
            Err(e) => InternalMsg::Toast(format!("respond failed: {e}")),
        };
        let _ = tx.send(msg);
    });
}

pub(super) fn respond_with_decision(
    app: &mut AppState,
    request: PendingRequest,
    decision: &str,
    client: &BridgeClient,
    tx: &Tx,
) {
    let mut answer = json!({ "decision": decision });
    if !request.feedback.trim().is_empty() {
        answer["feedback"] = Value::String(request.feedback.trim().to_string());
    }
    note_refusal(app, &request, decision);
    respond(app, request, answer, client, tx);
}

/// Answers the request on screen with a decision.
fn decide(app: &mut AppState, decision: &str, client: &BridgeClient, tx: &Tx) {
    let request = app.pending_requests.remove(0);
    respond_with_decision(app, request, decision, client, tx);
}

/// Takes the answer to the question on screen, and sends them all after the last one.
fn confirm(app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    match app.pending_requests[0].confirm_question() {
        Confirmed::Stay => {}
        Confirmed::Missing(what) => app.set_toast(what),
        Confirmed::Send => {
            let mut request = app.pending_requests.remove(0);
            let answers = Value::Object(std::mem::take(&mut request.answers));
            respond(app, request, json!({ "answers": answers }), client, tx);
        }
    }
}

fn send_secret(app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    if app.pending_requests[0].secret_input.is_empty() {
        return;
    }
    let request = app.pending_requests.remove(0);
    let answer = json!({ "decision": "accept", "secret": request.secret_input.as_str() });
    respond(app, request, answer, client, tx);
}

/// A pause after which key presses answer a request instead of going to the draft.
pub(super) const TYPING_PAUSE: Duration = Duration::from_secs(1);
/// Lines that PgUp and PgDn move a long text by.
const PAGE: isize = 8;

fn is_typing(app: &AppState) -> bool {
    let typed = app.last_typed_at;
    typed.is_some_and(|at| at.elapsed() < TYPING_PAUSE)
}

fn guard(app: &AppState) -> Duration {
    Duration::from_millis(app.settings.request_card_click_guard_ms as u64)
}

/// Whether the user could not yet know that a key goes to this request, as the last one was answered
/// only a moment ago.
fn is_early_key(app: &AppState) -> bool {
    let answered = app.request_answered_at;
    answered.is_some_and(|at| at.elapsed() < guard(app))
}

/// Whether a click was meant for what was there before the card, or for another card.
fn is_early_click(app: &AppState, request: &PendingRequest) -> bool {
    match &app.request_shown {
        Some((key, since)) if *key == request.card_key() => since.elapsed() < guard(app),
        _ => true,
    }
}

/// Returns false for a key press that is not for the request.
pub(super) fn handle_pending_request_key(
    ev: KeyEvent,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &Tx,
) -> bool {
    let Some(request) = app.pending_requests.first() else {
        return false;
    };
    if request.secret.is_some() {
        handle_secret_key(ev, app, client, tx);
        return true;
    }
    // Someone in the middle of a sentence has not seen the request. Their `y` is not an answer.
    if is_typing(app) {
        return false;
    }
    let has_ctrl_or_alt = ev
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    if request.editing_feedback {
        return handle_answer_text_key(ev, has_ctrl_or_alt, app, client, tx);
    }
    if has_ctrl_or_alt {
        return false;
    }
    let shift = ev.modifiers.contains(KeyModifiers::SHIFT);
    let is_answer = matches!(
        ev.code,
        KeyCode::Enter | KeyCode::Char('y' | 'Y' | 'n' | 'N' | ' ')
    );
    // Neither a key held down nor the second press of an impatient answer is one to this request.
    if is_answer && (ev.kind == KeyEventKind::Repeat || is_early_key(app)) {
        return true;
    }
    let request = &mut app.pending_requests[0];
    let is_question = request.is_user_input;
    let on_other = request.other_row() == Some(request.selected);
    match ev.code {
        KeyCode::Up if !shift => request.selected = request.selected.saturating_sub(1),
        KeyCode::Down if !shift => {
            request.selected = (request.selected + 1).min(request.row_count().saturating_sub(1));
        }
        KeyCode::PageUp => request.scroll_by(-PAGE),
        KeyCode::PageDown => request.scroll_by(PAGE),
        KeyCode::Left if is_question && !shift => request.step_question(false),
        KeyCode::Right if is_question && !shift => request.step_question(true),
        KeyCode::Enter if is_question && !shift => confirm(app, client, tx),
        KeyCode::Enter if !shift => {
            let decision = request.options.get(request.selected);
            let decision = decision.map_or("accept".into(), |o| o.value.clone());
            decide(app, &decision, client, tx);
        }
        KeyCode::Char(' ') if request.multi_select && !request.reviewing && !on_other => {
            request.toggle(request.selected);
        }
        KeyCode::Char(c) if is_question && on_other && !request.reviewing => {
            request.editing_feedback = true;
            request.feedback.push(c);
        }
        KeyCode::Char('f' | 'F') if is_question => {
            let Some(other) = request.other_row().filter(|_| !request.reviewing) else {
                return false;
            };
            request.selected = other;
            request.editing_feedback = true;
        }
        KeyCode::Char('f' | 'F') => request.editing_feedback = true,
        KeyCode::Char('y' | 'Y') if !is_question => decide(app, "accept", client, tx),
        KeyCode::Char('n' | 'N') if !is_question => decide(app, "decline", client, tx),
        _ => return false,
    }
    true
}

/// A key while the user types an answer of their own, or feedback to an approval.
fn handle_answer_text_key(
    ev: KeyEvent,
    has_ctrl_or_alt: bool,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &Tx,
) -> bool {
    let request = &mut app.pending_requests[0];
    let has_control = ev.modifiers.contains(KeyModifiers::CONTROL);
    let has_shift = ev.modifiers.contains(KeyModifiers::SHIFT);
    match ev.code {
        KeyCode::Char('c') if has_control && !has_shift => request.editing_feedback = false,
        KeyCode::Char('u') if has_control => request.feedback.clear(),
        KeyCode::Char(_) if has_ctrl_or_alt => return false,
        KeyCode::Char(c) => request.feedback.push(c),
        KeyCode::Backspace => {
            request.feedback.pop();
        }
        KeyCode::Esc => request.editing_feedback = false,
        KeyCode::Enter if ev.modifiers.is_empty() => {
            request.editing_feedback = false;
            // The text is the answer. Next to options that can be ticked it is only one of them.
            if request.is_user_input && !request.multi_select && !request.feedback.trim().is_empty()
            {
                confirm(app, client, tx);
            }
        }
        // Away from the text to another option, where there is one.
        KeyCode::Up if request.is_user_input && !request.options.is_empty() => {
            request.editing_feedback = false;
            request.selected = request.selected.saturating_sub(1);
        }
        _ => {}
    }
    true
}

/// While a secret is asked for, no key goes anywhere else.
fn handle_secret_key(ev: KeyEvent, app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    // The rest of a sentence belongs neither in the draft nor in the field.
    if is_typing(app) {
        app.last_typed_at = Some(Instant::now());
        return;
    }
    if is_early_key(app) {
        return;
    }
    let has_control = ev.modifiers.contains(KeyModifiers::CONTROL);
    let has_alt = ev.modifiers.contains(KeyModifiers::ALT);
    let has_shift = ev.modifiers.contains(KeyModifiers::SHIFT);
    let is_repeat = ev.kind == KeyEventKind::Repeat;
    let request = &mut app.pending_requests[0];
    match ev.code {
        KeyCode::Char('u') if has_control => request.secret_input.clear(),
        KeyCode::Char('v' | 'V') if has_control || has_alt => spawn_smart_clipboard_paste(tx),
        KeyCode::Char('c') if has_control && !has_shift && !request.secret_input.is_empty() => {
            request.secret_input.clear();
        }
        KeyCode::Char('c') if has_control && !has_shift => decide(app, "decline", client, tx),
        KeyCode::Char(c) if !has_control && !has_alt => {
            request.secret_input.push_str(c.encode_utf8(&mut [0; 4]));
        }
        KeyCode::Backspace => request.secret_input.pop(),
        KeyCode::Enter if !is_repeat => send_secret(app, client, tx),
        KeyCode::Esc if !is_repeat => decide(app, "decline", client, tx),
        KeyCode::Tab => request.toggle_script(),
        KeyCode::Up => request.scroll_by(-1),
        KeyCode::Down => request.scroll_by(1),
        KeyCode::PageUp => request.scroll_by(-PAGE),
        KeyCode::PageDown => request.scroll_by(PAGE),
        _ => {}
    }
}

/// Puts pasted text into the field of the request on screen. False if it has none open.
pub(super) fn paste_into_request(app: &mut AppState, text: &str) -> bool {
    let Some(request) = app.pending_requests.first_mut() else {
        return false;
    };
    if request.secret.is_some() {
        // A copied line often comes with its end, which is no part of a password or token.
        request
            .secret_input
            .push_str(text.trim_end_matches(['\n', '\r']));
        return true;
    }
    if request.editing_feedback {
        let clean = sanitize_terminal_text(text).replace(['\n', '\r'], " ");
        request.feedback.push_str(&clean);
    }
    request.editing_feedback
}

/// A click on the card of the request.
pub(super) fn click_request(hit: RequestHit, app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    let shown = app.pending_requests.first();
    if shown.is_none_or(|request| is_early_click(app, request)) {
        return;
    }
    let request = &mut app.pending_requests[0];
    match hit {
        RequestHit::Option(row) if request.is_user_input => {
            request.selected = row;
            request.editing_feedback = request.other_row() == Some(row);
            if request.editing_feedback {
                return;
            }
            if request.multi_select {
                request.toggle(row);
            } else {
                confirm(app, client, tx);
            }
        }
        RequestHit::Option(row) => {
            if let Some(decision) = request.options.get(row).map(|o| o.value.clone()) {
                decide(app, &decision, client, tx);
            }
        }
        RequestHit::Question(at) if at < request.questions.len() => request.open_question(at),
        RequestHit::Question(_) => request.review(),
        RequestHit::Confirm if request.secret.is_some() => send_secret(app, client, tx),
        RequestHit::Confirm => {
            request.editing_feedback = false;
            confirm(app, client, tx);
        }
        RequestHit::Allow => decide(app, "accept", client, tx),
        RequestHit::Deny => decide(app, "decline", client, tx),
        RequestHit::Feedback => request.editing_feedback = true,
        RequestHit::Script => request.toggle_script(),
    }
}
