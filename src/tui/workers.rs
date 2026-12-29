//! Running the team: the orchestrator's tool calls, its executors, and waking it with their
//! reports. The state is in `src/team/`.

use super::internal::close_session;
use super::*;
use crate::bridge::protocol::SessionExtras;
use crate::state::app::RequestOrigin;
use crate::team::report::{self, Report};
use crate::team::tools::{
    client_tools, describe_call, executor_role, peer_tools, Delegate, Message, MessageMode,
    ModelSpec, WorkersAction, WorkersCall, ORCHESTRATOR_ROLE, REPORTS_TAG, TEAM_ACTION,
    TEAM_OFF_NOTICE,
};
use crate::team::worktree::{
    add_worktree, apply_worktree_with_policy, remove_worktree, unmerged_changes, worktrees_dir,
    Changes,
};
use crate::team::{default_executor, executor_model, Ask, HeldCall, Team, Worker, WorkerState};

pub(super) type Tx = mpsc::UnboundedSender<InternalMsg>;

/// Open executors, at work or not. Each keeps a conversation in memory.
const MAX_OPEN: usize = 24;
/// After its pane was opened, an executor's steps are saved at once for the pane to load.
const PANE_START: Duration = Duration::from_secs(5);
const RUNTIME_MODES: &[&str] = &[
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];

impl Ui {
    /// Handles an event of the main session or of an executor. False if the screen stays the same.
    pub(super) fn on_bridge_event(&mut self, ev: BridgeEvent) -> bool {
        // Text that streams in changes nothing for the team, and there is a lot of it.
        let is_stream = matches!(
            ev.event.as_str(),
            "assistant.delta" | "reasoning.delta" | "command_output.frame" | "usage.updated"
        );
        let session_id = ev.session_id.clone().unwrap_or_default();
        let turn_ended = ev.event == "turn.completed";
        let mut redraw = true;
        if ev.event == "client_tool.call" {
            let (call, app) = (&ev.payload, &mut self.app);
            if session_id == app.session_id {
                on_tool_call(call, app, &self.client, &self.tx);
            } else {
                on_peers_call(call, &session_id, app, &self.client, &self.tx);
            }
        } else if self.app.team.by_session(&session_id).is_some() {
            redraw = !is_stream || self.app.team.viewed.is_some();
            on_worker_event(ev, &session_id, &mut self.app, &self.client);
        } else {
            let was_running = self.app.is_running;
            if ev.event == "bridge.disconnected" {
                workers_disconnected(&mut self.app, &ev, &self.client);
            }
            let concerns_us = session_id.is_empty() || session_id == self.app.session_id;
            if concerns_us && self.plugins.listens(&ev.event) {
                self.app.tell_plugins(&ev.event, ev.payload.clone());
            }
            apply_bridge_event(ev, &mut self.app, &mut self.proto, &self.client, &self.tx);
            if !self.app.team.labels.is_empty() {
                label_own_calls(&mut self.app);
            }
            if was_running && !self.app.is_running {
                self.kitty.files_may_have_changed();
                self.refresh_bar_jobs();
            }
        }
        if turn_ended {
            self.refresh_git();
        }
        if !is_stream {
            self.run_team();
        }
        self.run_plugins() || redraw
    }

    /// Lets the team react to whatever has just happened.
    pub(super) fn run_team(&mut self) {
        run_team(&mut self.app, &mut self.proto, &self.client, &self.tx);
        if self.app.role == PaneRole::Main {
            report_requests(&mut self.app, &mut self.proto);
        }
    }
}

fn run_team(app: &mut AppState, proto: &mut TerminalProto, client: &BridgeClient, tx: &Tx) {
    if app.role != PaneRole::Main {
        return;
    }
    follow_own_turn(app);
    if app.team.workers.is_empty() && app.team.outbox.is_empty() && app.team.calls.is_empty() {
        // The last one may have been closed, while it waited for the user.
        app.pending_requests.retain(|r| r.asked_by.is_none());
        clear_stale_working(app, proto);
        return save_team(app);
    }
    let now = Instant::now();
    for worker in &mut app.team.workers {
        worker.observe(now);
    }
    sync_modes(app, client);
    collect_reports(app, client, now);
    start_waiting_workers(app, client);
    show_requests(app, client, tx);
    answer_calls(app, client, tx, now);
    answer_waits(app, client, tx, now);
    rest_idle_workers(app, client, now);
    wake_orchestrator(app, proto, client, tx);
    sync_rows(app, proto, tx);
    clear_stale_working(app, proto);
    save_team(app);
    set_timer(app, tx, now);
}

/// Drops a lingering `Working` status if executors stopped or closed without waking the
/// orchestrator.
fn clear_stale_working(app: &AppState, proto: &mut TerminalProto) {
    if !app.is_running
        && !app.team.will_wake()
        && app.pending_background_tasks == 0
        && app.activity != ActivityState::Compacting
        && app.pending_recovery.is_none()
        && proto.is_working()
    {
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

/// Notices that a turn of the orchestrator has ended, however it did.
fn follow_own_turn(app: &mut AppState) {
    let running = app.turns.last().filter(|_| app.is_running);
    let running = running.map(|t| t.id.clone());
    if app.team.led_turn == running {
        return;
    }
    if let Some(ended) = std::mem::replace(&mut app.team.led_turn, running) {
        if app.driver == "opencode" && !app.team.labels.is_empty() {
            let labels = std::mem::take(&mut app.team.labels);
            if let Some(turn) = app.turns.iter_mut().rev().find(|t| t.id == ended) {
                for (name, label) in labels {
                    record_team_step(turn, &name, label);
                }
            }
        }
        // Nobody waits for these any more. The reports come with a wake instead.
        app.team.calls.clear();
        app.team.labels.clear();
        app.team.turn_handed_off = false;
        let turn = app.turns.iter().rev().find(|t| t.id == ended);
        app.team.held = turn.is_some_and(|t| t.completed && t.status != "completed");
    }
}

// ---- What the session is told ----

/// Tells the bridge which tools the session has, if the team is on or was just switched off.
pub(super) fn sync_team_tools(app: &AppState, notice: Option<String>, client: &BridgeClient) {
    if app.session_state != SessionState::Live || (!app.team.on && notice.is_none()) {
        return;
    }
    let params = json!({
        "sessionId": app.session_id,
        "clientTools": app.session_extras.client_tools,
        "instructions": app.session_extras.instructions,
        "notice": notice,
    });
    let client = client.clone();
    tokio::spawn(async move {
        let _ = client.call("session.setClientTools", Some(params)).await;
    });
}

/// What the session of an orchestrator is opened with.
pub(super) fn orchestrator_extras() -> SessionExtras {
    SessionExtras {
        client_tools: client_tools(),
        instructions: Some(ORCHESTRATOR_ROLE.into()),
        ..Default::default()
    }
}

pub(super) fn set_team_on(app: &mut AppState, on: bool) {
    app.team.on = on;
    app.session_extras = if on {
        orchestrator_extras()
    } else {
        SessionExtras::default()
    };
}

/// Switches team mode for the open session.
pub(super) fn switch_team_mode(app: &mut AppState, on: bool, client: &BridgeClient, tx: &Tx) {
    if app.team.on == on {
        app.set_toast(format!(
            "Team mode is already {}",
            if on { "on" } else { "off" }
        ));
        return;
    }
    if !on && app.team.has_active() {
        app.set_toast("Executors still work — /team stop all first");
        return;
    }
    if !on {
        close_all_workers(app, client, tx);
        let saved = std::mem::take(&mut app.team.saved);
        let ended_rows = std::mem::take(&mut app.team.ended_rows);
        let closed = app.team.closed;
        let started = app.team.started;
        app.team = Team {
            saved,
            ended_rows,
            closed,
            started,
            ..Team::default()
        };
    }
    set_team_on(app, on);
    persist_last_config(app);
    sync_team_tools(app, (!on).then(|| TEAM_OFF_NOTICE.into()), client);
    warm_executor(app, client, tx);
    let has_turns = !app.turns.is_empty();
    app.set_toast(match (on, has_turns) {
        (true, true) => "Team mode on — the next turn reads the whole conversation again",
        (true, false) => "Team mode on",
        (false, _) => "Team mode off",
    });
    save_team(app);
}

/// Takes the reports that a new turn starts with.
pub(super) fn reports_for_turn(app: &mut AppState, prompt: &str) -> String {
    if app.role != PaneRole::Main {
        return String::new();
    }
    app.team.held = false;
    app.team.turn_handed_off = false;
    app.team.given.clear();
    // A command of the harness has to come first in the prompt.
    if prompt.starts_with('/') {
        return String::new();
    }
    let rewound = std::mem::take(&mut app.team.rewound) && !app.team.workers.is_empty();
    let open = rewound.then(|| {
        let list = list_workers(&app.team);
        format!("The user took turns back. These executors are still open:\n{list}")
    });
    if app.team.outbox.is_empty() {
        return open.unwrap_or_default();
    }
    app.team.given = app.team.take_reports(None);
    let mut text = report::join(&app.team.given);
    if let Some(open) = open {
        text = format!("{open}\n\n{text}");
    } else if let Some(running) = app.team.still_running(None) {
        text.push_str("\n\n");
        text.push_str(&running);
    }
    text
}

pub(super) fn with_reports(reports: &str, prompt: &str) -> String {
    if reports.is_empty() {
        return prompt.to_string();
    }
    let text = format!("<{REPORTS_TAG}>\n{reports}\n</{REPORTS_TAG}>\n\n{prompt}");
    text.trim_end().to_string()
}

// ---- Tool calls ----

fn on_tool_call(call: &Value, app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    let text = |key: &str| call.get(key).and_then(Value::as_str).unwrap_or_default();
    let call_id = text("callId").to_string();
    let args = call.get("arguments").cloned().unwrap_or(Value::Null);
    let label = sanitize_terminal_text(&describe_call(text("name"), &args));
    app.team.labels.push((text("name").to_string(), label));
    label_own_calls(app);
    let result = if !app.team.on {
        Err("Team mode is off.".to_string())
    } else {
        match text("name") {
            "delegate" => Delegate::parse(&args)
                .and_then(|call| delegate(app, call, client, tx))
                .map(|(workers, note)| Answer::Wait { workers, note }),
            "message" => Message::parse(&args).and_then(|call| message(app, call, false, client)),
            "workers" => WorkersCall::parse(&args)
                .and_then(|call| workers_call(app, call, &call_id, client, tx)),
            other => Err(format!("There is no tool `{other}`.")),
        }
    };
    match result {
        Ok(Answer::Now(text)) => {
            answer_call(
                client,
                tx,
                &app.session_id,
                &call_id,
                &text,
                false,
                Vec::new(),
            );
        }
        Err(text) => {
            answer_call(
                client,
                tx,
                &app.session_id,
                &call_id,
                &text,
                true,
                Vec::new(),
            );
        }
        Ok(Answer::Later) => {}
        Ok(Answer::Wait { workers, note }) => {
            let wait = Duration::from_secs(app.settings.team_inline_wait_secs as u64);
            app.team.calls.push(HeldCall {
                call_id,
                workers,
                note,
                deadline: Instant::now() + wait,
            });
        }
    }
}

fn label_own_calls(app: &mut AppState) {
    let mut labels = std::mem::take(&mut app.team.labels);
    label_calls(&mut labels, app);
    app.team.labels = labels;
}

/// Whether a step is a call of this tool: `mcp__t3-code__workers`, but not `Edited src/workers`.
fn is_call_of(step: &ToolItemState, tool: &str) -> bool {
    let mut words = step.label.rsplit(|c: char| !c.is_ascii_alphanumeric());
    step.action_kind != TEAM_ACTION
        && step.command.is_none()
        && step.file_path.is_none()
        && words.next() == Some(tool)
}

fn record_team_step(turn: &mut TurnState, name: &str, label: String) {
    let id = format!("team:{}:{name}:{}", turn.id, turn.tools.len());
    turn.tools.push(ToolItemState {
        id: id.clone(),
        item_type: "dynamic_tool".into(),
        status: "completed".into(),
        label,
        action_kind: TEAM_ACTION.into(),
        file_path: None,
        command: None,
        exit_code: None,
        viewed_image_path: None,
        viewed_image_size: None,
        has_detail: false,
        detail_preview: None,
        expanded_input: None,
        expanded_output: None,
        expanded_diff: None,
        live_output: String::new(),
        live_running: false,
        truncated: false,
    });
    turn.record_tool_in_timeline(&id, None);
}

/// Says in the timeline what the calls do. A call and its step can come in any order.
pub(super) fn label_calls(labels: &mut Vec<(String, String)>, app: &mut AppState) {
    let Some(turn) = app.turns.last_mut() else {
        return;
    };
    let is_opencode_code_mode = app.driver == "opencode"
        && turn
            .tools
            .iter()
            .any(|t| t.action_kind != TEAM_ACTION && t.label == "execute");
    labels.retain(|(name, label)| {
        let mut steps = turn.tools.iter_mut();
        let step = steps.find(|t| is_call_of(t, name));
        if let Some(step) = step {
            step.action_kind = TEAM_ACTION.into();
            step.label = label.clone();
            return false;
        }
        if is_opencode_code_mode {
            record_team_step(turn, name, label.clone());
            return false;
        }
        true
    });
}

enum Answer {
    Now(String),
    /// Another task answers.
    Later,
    /// Once these executors are done, or the time is up.
    Wait {
        workers: Vec<String>,
        note: String,
    },
}

/// Sends the result of a tool call. Its reports come back if nobody waits for it any more.
pub(super) fn answer_call(
    client: &BridgeClient,
    tx: &Tx,
    session_id: &str,
    call_id: &str,
    text: &str,
    is_error: bool,
    reports: Vec<Report>,
) {
    let params = json!({
        "sessionId": session_id,
        "callId": call_id,
        "text": text,
        "isError": is_error,
    });
    let (client, tx) = (client.clone(), tx.clone());
    tokio::spawn(async move {
        let answer = client.call("client_tool.result", Some(params)).await;
        let received = answer.is_ok_and(|v| v["ok"] == true);
        if !received && !reports.is_empty() {
            let _ = tx.send(InternalMsg::ReportsUndelivered(reports));
        }
    });
}

/// Answers calls whose executors are done, need something, or take longer than the call can wait.
fn answer_calls(app: &mut AppState, client: &BridgeClient, tx: &Tx, now: Instant) {
    let calls = std::mem::take(&mut app.team.calls);
    for call in calls {
        let team = &app.team;
        let is_active = |id: &String| team.worker(id).is_some_and(|w| w.state().is_active());
        let urgent = |r: &Report| r.urgent && call.workers.contains(&r.worker);
        let done = !call.workers.iter().any(is_active) || team.outbox.iter().any(urgent);
        if !done && now < call.deadline {
            app.team.calls.push(call);
            continue;
        }
        let reports = app.team.take_reports(Some(&call.workers));
        let mut parts = Vec::new();
        if !call.note.is_empty() {
            parts.push(call.note);
        }
        if !reports.is_empty() {
            parts.push(report::join(&reports));
        }
        if let Some(running) = app.team.still_running(Some(&call.workers)) {
            app.team.turn_handed_off = true;
            parts.push(format!("{running}. End your turn; reports wake you."));
        }
        answer_call(
            client,
            tx,
            &app.session_id,
            &call.call_id,
            &parts.join("\n\n"),
            false,
            reports,
        );
    }
}

/// Finds an executor, or says which ones there are.
fn worker_or_error<'a>(team: &'a mut Team, id: &str) -> Result<&'a mut Worker, String> {
    let known: Vec<String> = team.workers.iter().map(|w| w.id.clone()).collect();
    team.worker_mut(id).ok_or_else(|| {
        if known.is_empty() {
            format!("There is no executor `{id}`; none is open. `delegate` starts one.")
        } else {
            format!("There is no executor `{id}`. Open: {}.", known.join(", "))
        }
    })
}

struct Setup {
    driver: String,
    acp_agent_id: Option<String>,
    model: HarnessDefaultModel,
}

/// The harness, model and effort of a task: what it names, then the Team tab, then the default of
/// the harness.
fn resolve_setup(app: &AppState, spec: Option<&ModelSpec>) -> Result<Setup, String> {
    let (default_driver, default_model) = default_executor(app);
    let spec = spec.cloned().unwrap_or_default();
    let driver = spec.harness.map_or(default_driver.clone(), String::from);
    if let Some(known) = app
        .configured_harnesses
        .as_ref()
        .filter(|_| driver != app.driver)
    {
        if !known.iter().any(|d| d.kind == driver && d.is_usable()) {
            let names: Vec<String> = known
                .iter()
                .filter(|d| d.is_usable())
                .map(|d| osc_app_for_driver(&d.kind))
                .collect();
            return Err(format!(
                "{} is not set up here. Available: {}.",
                osc_app_for_driver(&driver),
                names.join(", ")
            ));
        }
    }
    let acp_agent_id = app.acp_agent_id.clone().filter(|_| driver == app.driver);
    let mut model = match spec.model {
        Some(model) => HarnessDefaultModel {
            model,
            ..Default::default()
        },
        None if driver == default_driver => default_model,
        None => executor_model(app, &driver, None),
    };
    model.effort = spec.effort.or(model.effort);
    Ok(Setup {
        driver,
        acp_agent_id,
        model,
    })
}

/// Whether nothing is lost when it is closed.
fn is_spare(worker: &Worker) -> bool {
    !worker.state().is_active() && worker.worktree.is_none()
}

/// Starts an executor for every task, or none if one of the tasks is wrong.
fn delegate(
    app: &mut AppState,
    call: Delegate,
    client: &BridgeClient,
    tx: &Tx,
) -> Result<(Vec<String>, String), String> {
    let mut setups = Vec::new();
    for task in &call.tasks {
        if let Some(id) = task.id.as_deref() {
            app.team.new_id(Some(id))?;
        }
        setups.push(resolve_setup(app, task.model.as_ref())?);
    }
    let excess = (app.team.workers.len() + call.tasks.len()).saturating_sub(MAX_OPEN);
    let done: Vec<String> = app
        .team
        .workers
        .iter()
        .filter(|w| is_spare(w))
        .take(excess)
        .map(|w| w.id.clone())
        .collect();
    if done.len() < excess {
        return Err(format!(
            "{} executors are open. Stop or close some first.",
            app.team.workers.len()
        ));
    }
    for id in &done {
        close_worker(app, id, client, tx);
    }
    let wake_each = call.wake_each.unwrap_or(app.settings.team_wake == "each");
    let mut ids = Vec::new();
    for (task, setup) in call.tasks.into_iter().zip(setups) {
        let id = app.team.new_id(task.id.as_deref())?;
        let mut worker = new_worker(app, id.clone(), &task.text, setup, task.read_only, tx);
        worker.wake_each = wake_each;
        if task.worktree {
            worker.worktree = Some(worktrees_dir().join(worker.session_id()));
        }
        let mut prompt = String::new();
        if !call.context.is_empty() {
            prompt.push_str(&format!("{}\n\n", call.context));
        }
        if task.read_only {
            prompt.push_str("Change no files.\n\n");
        }
        prompt.push_str(&task.text);
        worker.add_work(prompt);
        worker.waits_for_slot = true;
        app.team.workers.push(worker);
        ids.push(id);
    }
    introduce(app, &ids);
    Ok((ids, String::new()))
}

/// Interaction and runtime mode of an executor. It may never do more than its orchestrator.
fn worker_modes(app: &AppState) -> (String, String) {
    (app.interaction_mode.clone(), app.runtime_mode.clone())
}

/// Whether a session got a mode that allows more than what was asked for.
pub(super) fn is_above(mode: &str, ceiling: &str) -> bool {
    let rank = |mode: &str| RUNTIME_MODES.iter().position(|m| *m == mode);
    rank(mode) > rank(ceiling)
}

fn title_of(task: &str) -> String {
    let line = task.lines().find(|l| !l.trim().is_empty());
    truncate_display(
        &sanitize_terminal_text(line.unwrap_or_default().trim()),
        120,
    )
}

fn new_worker(
    app: &AppState,
    id: String,
    task: &str,
    setup: Setup,
    read_only: bool,
    tx: &Tx,
) -> Worker {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let session_id = format!("w-{:x}-{:x}{seq:x}", now_ms(), std::process::id());
    let mut session = worker_app(app, session_id, setup.driver, read_only);
    session.acp_agent_id = setup.acp_agent_id;
    let task = title_of(task);
    session.title = format!("{id} · {task}");
    session.model = setup.model.model;
    session.effort = setup.model.effort;
    session.speed = setup.model.speed;
    let modes = worker_modes(app);
    (session.interaction_mode, session.runtime_mode) = modes.clone();
    Worker {
        tx: worker_channel(tx, session.session_id.clone()),
        id,
        task,
        app: Box::new(session),
        proto: TerminalProto::silent(),
        read_only,
        worktree: None,
        wake_each: false,
        waits_for_slot: false,
        working: false,
        working_since: Instant::now(),
        quiet_since: None,
        reported_turns: 0,
        reported_requests: Default::default(),
        stopped_by_call: false,
        for_user: false,
        asks: Vec::new(),
        note: None,
        modes,
        pane_opened: None,
        pane_kept: false,
        last_edits: None,
        told: 0,
        looked: 0,
        hinted: Default::default(),
        labels: Vec::new(),
    }
}

/// The session of an executor, not opened yet.
fn worker_app(app: &AppState, session_id: String, driver: String, read_only: bool) -> AppState {
    let osc_app = osc_app_for_driver(&driver);
    let ttl = &app.settings.team_claude_cache_ttl;
    let mut environment = std::collections::BTreeMap::new();
    if driver == "claudeAgent" && ttl != "inherit" {
        environment.insert("CLAUDE_CODE_PROMPT_CACHE_TTL".into(), ttl.clone());
    }
    let mut session = AppState::new(app.cwd.clone(), driver, osc_app);
    session.role = PaneRole::Worker;
    session.team.without_user = app.team.without_user;
    session.session_id = session_id;
    session.session_state = SessionState::Failed;
    session.theme = app.theme.clone();
    session.cli_socket = app.cli_socket.clone();
    session.use_settings(Settings {
        // Its commands and subagents get no panes of their own.
        subagent_hook: String::new(),
        background_task_hook: String::new(),
        ..app.settings.clone()
    });
    let peers = app.settings.team_peer_messages > 0;
    session.session_extras = SessionExtras {
        client_tools: if peers { peer_tools() } else { Vec::new() },
        instructions: Some(executor_role(peers)),
        parent_session_id: Some(app.session_id.clone()),
        environment,
        inherit_skills: Some(app.settings.team_worker_skills),
        inherit_mcp: Some(app.settings.team_worker_mcp),
        toolset: if read_only {
            Some("read".into())
        } else if app.settings.team_worker_tools == "core" {
            Some("core".into())
        } else {
            None
        },
        title_locked: true,
    };
    session
}

/// Results of an executor's requests come back through the channel of the main session, with a
/// note whose they are.
fn worker_channel(tx: &Tx, session_id: String) -> Tx {
    let (worker_tx, mut results) = mpsc::unbounded_channel();
    let tx = tx.clone();
    tokio::spawn(async move {
        while let Some(msg) = results.recv().await {
            let msg = InternalMsg::ForWorker {
                session_id: session_id.clone(),
                msg: Box::new(msg),
            };
            if tx.send(msg).is_err() {
                break;
            }
        }
    });
    worker_tx
}

fn message(
    app: &mut AppState,
    call: Message,
    by_user: bool,
    client: &BridgeClient,
) -> Result<Answer, String> {
    let max_turns = app.settings.team_headless_max_turns;
    let without_user = app.team.without_user;
    let worker = worker_or_error(&mut app.team, &call.to)?;
    let open_question = worker
        .app
        .pending_requests
        .iter()
        .position(|r| r.is_user_input);
    let running = worker.app.is_running;
    worker.stopped_by_call = false;
    worker.told = 0;
    worker.looked = 0;
    if without_user && worker.total_turns() >= max_turns {
        return Err(format!(
            "{} has had {max_turns} turns, the most without a user. Finish without it.",
            worker.id
        ));
    }
    let only_asks = call.mode == MessageMode::Ask && open_question.is_none();
    let is_at_work = worker.state().is_active();
    let from_user = (by_user && !only_asks).then(|| report::user_note(&call.text));
    match (call.mode, open_question) {
        (MessageMode::Ask, Some(_)) => {
            return Err(format!(
                "{} waits for an answer itself. Send it with mode answer first.",
                worker.id
            ));
        }
        (_, Some(at)) => {
            let answers = answers_for(&worker.app.pending_requests[at], &call)?;
            let request = worker.app.pending_requests.remove(at);
            worker.working = true;
            worker.quiet_since = None;
            let answer = json!({ "answers": answers });
            respond(&mut worker.app, request, answer, client, &worker.tx);
        }
        (MessageMode::Answer, None) => {
            return Err(format!("{} is not waiting for an answer.", worker.id));
        }
        (MessageMode::Steer, None) if running => {
            let prompt = QueuedPrompt::new(call.text, Vec::new());
            steer_queued_prompt(prompt, &mut worker.app, client, &worker.tx);
        }
        (MessageMode::Ask, None) if running => {
            let prompt = worker.new_question(&call.text, by_user);
            let prompt = QueuedPrompt::new(prompt, Vec::new());
            steer_queued_prompt(prompt, &mut worker.app, client, &worker.tx);
        }
        (MessageMode::Ask, None) => {
            give_work(
                app,
                &call.to,
                format!("A question only, change nothing: {}", call.text),
            );
        }
        _ => give_work(app, &call.to, call.text),
    }
    if let Some(worker) = app.team.worker_mut(&call.to) {
        worker.for_user = by_user && only_asks && (!is_at_work || worker.for_user);
        if let Some(note) = from_user {
            worker.add_note(note);
        }
    }
    Ok(Answer::Wait {
        workers: vec![call.to],
        note: String::new(),
    })
}

/// Queues work for an executor. It starts as soon as there is a place for it.
pub(super) fn give_work(app: &mut AppState, id: &str, text: String) {
    if let Some(worker) = app.team.worker_mut(id) {
        worker.add_work(text);
        worker.waits_for_slot =
            !worker.app.is_running && worker.app.session_state != SessionState::Opening;
    }
}

/// Fits the orchestrator's answer to the questions of a request.
fn answers_for(
    request: &PendingRequest,
    call: &Message,
) -> Result<serde_json::Map<String, Value>, String> {
    let ids = || -> Vec<&str> { request.questions.iter().map(|q| q.id.as_str()).collect() };
    let mut answers = serde_json::Map::new();
    for question in &request.questions {
        let given = match call.answers.get(&question.id) {
            Some(given) => given.clone(),
            None if request.questions.len() == 1 && !call.text.is_empty() => {
                Value::String(call.text.clone())
            }
            None if request.questions.len() == 1 && call.answers.len() == 1 => {
                call.answers.values().next().cloned().unwrap_or_default()
            }
            None => {
                return Err(format!(
                    "It asked {} questions. Pass `answers` with the ids {}.",
                    request.questions.len(),
                    ids().join(", ")
                ));
            }
        };
        let texts: Vec<String> = match given {
            Value::Array(items) => items.iter().map(text_of_value).collect(),
            other => vec![text_of_value(&other)],
        };
        let mut chosen = Vec::new();
        for text in texts {
            chosen.push(Value::String(choice_for(question, &text)?));
        }
        let answer = if question.multi_select {
            Value::Array(chosen)
        } else {
            chosen.into_iter().next().unwrap_or_default()
        };
        answers.insert(question.id.clone(), answer);
    }
    Ok(answers)
}

fn text_of_value(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), |s| s.trim().to_string())
}

fn choice_for(question: &UserInputQuestion, text: &str) -> Result<String, String> {
    let option = question
        .options
        .iter()
        .find(|o| o.value.eq_ignore_ascii_case(text) || o.label.eq_ignore_ascii_case(text))
        .map(|o| o.value.clone());
    if option.is_none() && !question.allow_custom && !question.options.is_empty() {
        let labels: Vec<&str> = question.options.iter().map(|o| o.label.as_str()).collect();
        return Err(format!(
            "`{}` takes one of: {}.",
            question.id,
            labels.join(", ")
        ));
    }
    Ok(option.unwrap_or_else(|| text.to_string()))
}

fn workers_call(
    app: &mut AppState,
    call: WorkersCall,
    call_id: &str,
    client: &BridgeClient,
    tx: &Tx,
) -> Result<Answer, String> {
    if call.action == WorkersAction::List {
        return Ok(Answer::Now(list_workers(&app.team)));
    }
    let id = match call.id {
        Some(id) => id,
        None if app.team.workers.len() == 1 => app.team.workers[0].id.clone(),
        None => return Err("`id` says which executor.".into()),
    };
    if call.action == WorkersAction::Stop && id == "all" {
        let ids: Vec<String> = app.team.workers.iter().map(|w| w.id.clone()).collect();
        for id in &ids {
            stop_worker(app, id, true, client);
        }
        return Ok(Answer::Wait {
            workers: ids,
            note: "Stopped all executors.".into(),
        });
    }
    if call.action == WorkersAction::Close && id == "all" {
        let workers = app.team.workers.iter();
        let (close, keep): (Vec<&Worker>, Vec<&Worker>) =
            workers.partition(|w| call.force || is_spare(w));
        let names =
            |list: &[&Worker]| -> Vec<String> { list.iter().map(|w| w.id.clone()).collect() };
        let (close, keep) = (names(&close), names(&keep));
        for id in &close {
            close_worker(app, id, client, tx);
        }
        let mut answer = match close.as_slice() {
            [] => "Closed none.".to_string(),
            ids => format!("Closed {}.", ids.join(", ")),
        };
        if !keep.is_empty() {
            answer.push_str(&format!(
                " Still open, as they run or have a worktree: {}.",
                keep.join(", ")
            ));
        }
        return Ok(Answer::Now(answer));
    }
    let plan_mode = app.interaction_mode == "plan";
    let cwd = app.cwd.clone();
    let session_id = app.session_id.clone();
    let worker = worker_or_error(&mut app.team, &id)?;
    let nudge = if worker.state().is_active() {
        "\n\nIt still runs. End your turn instead of checking again; its report wakes you."
    } else {
        ""
    };
    match call.action {
        WorkersAction::List => unreachable!("answered above"),
        WorkersAction::Read => Ok(Answer::Now(report::read(worker, call.offset) + nudge)),
        WorkersAction::Log => Ok(Answer::Now(report::log(worker, call.offset) + nudge)),
        WorkersAction::Diff => {
            let files = report::all_changed_files(worker);
            let work = Changes::of(worker, files)?;
            let offset = call.offset;
            answer_from_task(client, session_id, call_id, async move {
                work.diff().await.map(|diff| report::page(&diff, offset))
            });
            Ok(Answer::Later)
        }
        WorkersAction::Apply => {
            if plan_mode {
                return Err("Plan mode changes no files.".into());
            }
            let Some(worktree) = worker.worktree.clone() else {
                return Err(format!(
                    "{id} worked in this folder, so its changes are here already."
                ));
            };
            if worker.state().is_active() {
                return Err(format!("{id} still works on it."));
            }
            let perm = app.permission_mode();
            if perm == PermissionMode::Ask {
                return Err(
                    "Ask mode does not apply worktree changes automatically; switch to Edits or Bypass first."
                        .into(),
                );
            }
            let reject_protected = perm == PermissionMode::Edits;
            answer_from_task(client, session_id, call_id, async move {
                apply_worktree_with_policy(&worktree, &cwd, reject_protected).await
            });
            Ok(Answer::Later)
        }
        WorkersAction::Stop => {
            let note = if worker.state().is_active() {
                format!("Stopped {id}. `message` gives it something else to do.")
            } else {
                format!("{id} is not doing anything.")
            };
            stop_worker(app, &id, true, client);
            Ok(Answer::Wait {
                workers: vec![id],
                note,
            })
        }
        WorkersAction::Close => {
            if worker.state().is_active() && !call.force {
                return Err(format!(
                    "{id} still works. Stop it first, or pass `force` to drop what it does."
                ));
            }
            if let Some(worktree) = worker.worktree.clone().filter(|_| !call.force) {
                let (tx, call_id) = (tx.clone(), Some(call_id.to_string()));
                tokio::spawn(async move {
                    let _ = tx.send(InternalMsg::WorktreeChecked {
                        worker: id,
                        call_id,
                        unmerged: unmerged_changes(&worktree).await,
                    });
                });
                return Ok(Answer::Later);
            }
            close_worker(app, &id, client, tx);
            Ok(Answer::Now(format!("Closed {id}.")))
        }
    }
}

fn list_workers(team: &Team) -> String {
    if team.workers.is_empty() {
        return "No executor is open.".into();
    }
    let mut lines: Vec<String> = team.workers.iter().map(report::list_line).collect();
    if team.has_active() {
        lines.push("End your turn instead of checking again; reports wake you.".into());
    }
    lines.join("\n")
}

/// Answers a call with the result of something that takes a moment.
fn answer_from_task(
    client: &BridgeClient,
    session_id: String,
    call_id: &str,
    work: impl std::future::Future<Output = Result<String, String>> + Send + 'static,
) {
    let (client, call_id) = (client.clone(), call_id.to_string());
    tokio::spawn(async move {
        let result = work.await;
        let is_error = result.is_err();
        let params = json!({
            "sessionId": session_id,
            "callId": call_id,
            "text": result.unwrap_or_else(|e| e),
            "isError": is_error,
        });
        let _ = client.call("client_tool.result", Some(params)).await;
    });
}

// ---- Executors ----

impl Worker {
    /// Adds a prompt. Prompts that never reached the harness are sent together with it.
    fn add_work(&mut self, text: String) {
        let mut texts = Vec::new();
        if !self.app.is_running {
            texts.extend(self.app.queued_prompts.drain(..).map(|q| q.text));
            self.app.open_error = None;
            self.note = None;
            self.stopped_by_call = false;
            self.hinted.clear();
        }
        texts.push(text);
        let prompt = QueuedPrompt::new(texts.join("\n\n"), Vec::new());
        self.app.queued_prompts.push(prompt);
    }

    /// Words a question so that its answer can be told from the rest of the work.
    fn new_question(&mut self, text: &str, by_user: bool) -> String {
        let number = self.app.steer_seq + 1;
        let tag = format!("[answer q{number}]");
        self.asks.push(Ask {
            tag: tag.clone(),
            by_user,
        });
        let from = if by_user { "user" } else { "orchestrator" };
        format!(
            "A question from the {from}. Answer it now in a message that starts with \
             {tag}, then go on with your task as before.\n\n{text}"
        )
    }

    /// The answer to one of the orchestrator's questions, if the message is one.
    fn take_answer(&mut self, message: &str) -> Option<String> {
        let at = self.asks.iter().position(|a| message.contains(&a.tag))?;
        let ask = self.asks.remove(at);
        let (_, answer) = message.split_once(&ask.tag)?;
        (!ask.by_user).then(|| answer.trim().to_string())
    }

    pub(super) fn set_to_work(&mut self, client: &BridgeClient) {
        self.waits_for_slot = false;
        match self.app.session_state {
            SessionState::Live => {
                send_queued(&mut self.app, &mut self.proto, client, &self.tx);
            }
            SessionState::Failed => self.open(client),
            SessionState::Opening => {}
        }
        self.observe(Instant::now());
    }

    /// Opens the session of a new executor, or of one that sleeps.
    fn open(&mut self, client: &BridgeClient) {
        if self.app.session_owner.is_none()
            && !self.app.session_id.is_empty()
            && self.app.open_error.is_some()
        {
            self.working = false;
            self.app.session_state = SessionState::Failed;
            return;
        }
        let mut params = session_params(&self.app);
        let request = self.app.begin_session_request();
        let is_new = self.app.native_thread_id.is_none() && self.app.turns.is_empty();
        let worktree = self.worktree.clone().filter(|_| is_new);
        let (client, tx) = (client.clone(), self.tx.clone());
        tokio::spawn(async move {
            let info = match worktree {
                Some(path) => match add_worktree(&path, &params.cwd).await {
                    Ok(cwd) => {
                        params.cwd = cwd;
                        create_session(&client, params).await
                    }
                    Err(e) => Err(e),
                },
                None if is_new => create_session(&client, params).await,
                None => attach_or_create_session(&client, params).await,
            };
            let _ = tx.send(InternalMsg::SessionReady { request, info });
        });
    }
}

fn on_worker_event(ev: BridgeEvent, session_id: &str, app: &mut AppState, client: &BridgeClient) {
    let max_chars = app.settings.team_report_max_chars;
    let hint = hint_for(&ev, session_id, app);
    let Some(worker) = app.team.by_session_mut(session_id) else {
        return;
    };
    let is_step = matches!(
        ev.event.as_str(),
        "tool.updated" | "assistant.completed" | "turn.started"
    );
    let said = (ev.event == "assistant.completed" && !worker.asks.is_empty())
        .then(|| ev.payload.get("text").and_then(Value::as_str))
        .flatten()
        .map(String::from);
    apply_bridge_event(ev, &mut worker.app, &mut worker.proto, client, &worker.tx);
    if !worker.labels.is_empty() {
        label_calls(&mut worker.labels, &mut worker.app);
    }
    if let Some(hint) = hint.filter(|_| worker.app.is_running) {
        let hint = QueuedPrompt::new(hint, Vec::new());
        steer_queued_prompt(hint, &mut worker.app, client, &worker.tx);
    }
    if is_step
        && worker
            .pane_opened
            .is_some_and(|at| at.elapsed() < PANE_START)
    {
        persist_session(&mut worker.app);
    }
    if let Some(answer) = said.and_then(|said| worker.take_answer(&said)) {
        let report = report::of_answer(worker, &answer, max_chars);
        app.team.outbox.push(report);
    }
}

/// Executors at work join their sessions again. The others do when they are needed.
fn workers_disconnected(app: &mut AppState, ev: &BridgeEvent, client: &BridgeClient) {
    if app.should_quit {
        return;
    }
    for worker in &mut app.team.workers {
        if worker.app.session_state == SessionState::Opening {
            worker.open(client);
        } else if worker.app.is_running {
            apply_bridge_event(
                ev.clone(),
                &mut worker.app,
                &mut worker.proto,
                client,
                &worker.tx,
            );
        } else {
            put_to_sleep(worker);
        }
    }
}

/// Its harness is gone, but its conversation is not. The next message opens it again.
fn put_to_sleep(worker: &mut Worker) {
    let session = &mut worker.app;
    session.session_state = SessionState::Failed;
    session.conn_status = "Reaped".into();
    session.pending_background_tasks = 0;
    session.background_tasks.clear();
    session.pending_requests.clear();
}

/// Tells the next report about a message that did not get into the running turn.
pub(super) fn note_failed_steer(worker: &mut Worker, msg: &InternalMsg) {
    if let InternalMsg::SteerFailed { error, .. } = msg {
        worker.note = Some(format!(
            "it could not take a message in the middle of its turn ({}), so it got it as the next one",
            error.lines().next().unwrap_or_default()
        ));
    }
}

/// Highest runtime mode in `supported` that does not exceed `ceiling`.
fn clamp_mode_to_supported(ceiling: &str, supported: &[String]) -> Option<String> {
    if supported.is_empty() {
        return Some(ceiling.to_string());
    }
    RUNTIME_MODES
        .iter()
        .rev()
        .filter(|m| !is_above(m, ceiling))
        .find(|m| supported.iter().any(|s| s == *m))
        .map(|m| (*m).to_string())
}

/// Keeps executors within what the orchestrator may do, also when that changes.
pub(super) fn sync_modes(app: &mut AppState, client: &BridgeClient) {
    let base_wanted = worker_modes(app);
    for at in 0..app.team.workers.len() {
        let worker = &mut app.team.workers[at];
        let clamped_runtime = clamp_mode_to_supported(&base_wanted.1, &worker.app.runtime_modes)
            .unwrap_or_else(|| "approval-required".to_string());
        let wanted = (base_wanted.0.clone(), clamped_runtime);
        let already_wanted = worker.modes == wanted;
        if already_wanted
            && (worker.app.session_state != SessionState::Live
                || worker.app.mode_sent.is_some()
                || worker.app.mode_choice.is_some()
                || worker.app.mode_sync_failed
                || (worker.app.interaction_mode == wanted.0
                    && !is_above(&worker.app.runtime_mode, &wanted.1)))
        {
            continue;
        }
        if !already_wanted {
            worker.app.mode_sync_failed = false;
        }
        let before = std::mem::replace(&mut worker.modes, wanted.clone());
        let session = &mut worker.app;
        if session.session_state != SessionState::Live {
            (session.interaction_mode, session.runtime_mode) = wanted;
            continue;
        }
        // Both at once, so that leaving plan mode never frees it for a moment.
        let changed = |cur: &str, prev: &str, target: &str| {
            (prev != target || cur != target).then(|| target.to_string())
        };
        send_worker_mode_set(
            session,
            PermissionMode::from_wire(&wanted.0, &wanted.1),
            changed(&session.interaction_mode, &before.0, &wanted.0),
            changed(&session.runtime_mode, &before.1, &wanted.1),
            client,
            &worker.tx,
        );
    }
}

fn start_waiting_workers(app: &mut AppState, client: &BridgeClient) {
    let at_work = |s| matches!(s, WorkerState::Running | WorkerState::Blocked);
    let mut places = app
        .settings
        .team_max_workers
        .saturating_sub(app.team.count(at_work));
    for worker in app.team.workers.iter_mut().filter(|w| w.waits_for_slot) {
        if places == 0 {
            break;
        }
        places -= 1;
        worker.set_to_work(client);
    }
}

fn collect_reports(app: &mut AppState, client: &BridgeClient, now: Instant) {
    let max_chars = app.settings.team_report_max_chars;
    let team = &mut app.team;
    for at in 0..team.workers.len() {
        let worker = &mut team.workers[at];
        let questions: Vec<PendingRequest> = worker
            .app
            .pending_requests
            .iter()
            .filter(|r| r.is_user_input && !worker.reported_requests.contains(&r.id))
            .cloned()
            .collect();
        for question in questions {
            team.outbox.push(report::of_question(worker, &question));
            worker.reported_requests.insert(question.id);
        }
        // The orchestrator can give the work to another harness. Waiting for hours cannot.
        let recovery = worker.app.pending_recovery.as_ref();
        if let Some(limit) = recovery.filter(|r| r.kind == "usage_limit") {
            let until = limit.reset_at.clone().unwrap_or_else(|| "unknown".into());
            worker.note = Some(format!("usage limit reached, resets at {until}"));
            cancel_pending_recovery(&mut worker.app, client);
            worker.observe(now);
        }
        if worker.settles_at().is_some_and(|due| due <= now) {
            let clash = report::clash_note(&team.workers, at);
            let worker = &mut team.workers[at];
            if let Some(clash) = clash {
                worker.add_note(clash);
            }
            let report = report::of_work(worker, max_chars);
            worker.last_edits = Some((now, report::new_edits(worker)));
            worker.working = false;
            worker.reported_turns = worker.total_turns();
            worker.asks.clear();
            worker.note = None;
            let for_user = std::mem::take(&mut worker.for_user);
            if !std::mem::take(&mut worker.stopped_by_call) && !for_user {
                team.outbox.push(report);
            }
        }
    }
}

/// Whether requests of executors are refused without asking the user.
fn refuses_all(app: &AppState) -> bool {
    app.team.without_user
}

/// Has the next report of an executor say what it was not allowed to do.
pub(super) fn note_refusal(app: &mut AppState, request: &PendingRequest, decision: &str) {
    let by_user = !refuses_all(app);
    let Some(origin) = &request.asked_by else {
        return;
    };
    if !matches!(decision, "decline" | "cancel") {
        return;
    }
    if let Some(worker) = app.team.by_session_mut(&origin.session_id) {
        worker.add_note(report::refusal_note(request, by_user));
    }
}

/// Shows approvals that executors wait for in the main session. Only the user answers those.
fn show_requests(app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    let mut open: Vec<PendingRequest> = Vec::new();
    let mut refused: Vec<PendingRequest> = Vec::new();
    for worker in &app.team.workers {
        for request in &worker.app.pending_requests {
            if request.is_user_input {
                continue;
            }
            let mut request = request.clone();
            request.asked_by = Some(RequestOrigin {
                session_id: worker.app.session_id.clone(),
                worker_id: worker.id.clone(),
            });
            if refuses_all(app) {
                refused.push(request);
            } else {
                open.push(request);
            }
        }
    }
    for request in refused {
        respond_with_decision(app, request, "decline", client, tx);
    }
    app.pending_requests
        .retain(|r| r.asked_by.is_none() || open.iter().any(|o| o.key() == r.key()));
    for request in open {
        if !app
            .pending_requests
            .iter()
            .any(|r| r.key() == request.key())
        {
            app.pending_requests.push(request);
        }
    }
}

/// Starts a turn with the reports, once nothing else happens in the session.
fn wake_orchestrator(
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &Tx,
) {
    let team = &app.team;
    let due = !team.outbox.is_empty()
        && team.on
        && !team.held
        && (team.outbox.iter().any(|r| r.urgent) || !team.has_active());
    let free = app.session_state == SessionState::Live
        && !app.is_running
        && !app.should_quit
        && app.queued_prompts.is_empty()
        && app.pending_requests.iter().all(|r| r.asked_by.is_some())
        && app.activity != ActivityState::Compacting
        && app.pending_recovery.is_none();
    if due && free {
        start_turn(String::new(), Vec::new(), app, proto, client, tx);
        follow_own_turn(app);
    }
}

fn rest_idle_workers(app: &mut AppState, client: &BridgeClient, now: Instant) {
    let Some(limit) = idle_limit(&app.settings) else {
        return;
    };
    for worker in &mut app.team.workers {
        if worker.rests_at(limit).is_some_and(|at| at <= now) {
            put_to_sleep(worker);
            // The next session of the harness counts from zero.
            let usage = std::mem::take(&mut worker.app.token_details);
            app.team.closed.add(&usage);
            close_session(worker.app.session_id.clone(), client);
        }
    }
}

fn idle_limit(settings: &Settings) -> Option<Duration> {
    let minutes = settings.team_idle_close_mins as u64;
    (minutes > 0).then(|| Duration::from_secs(minutes * 60))
}

impl Worker {
    fn rests_at(&self, limit: Duration) -> Option<Instant> {
        let open = self.app.session_state == SessionState::Live;
        let since = self.quiet_since.filter(|_| open && !self.working)?;
        (!self.state().is_active()).then(|| since + limit)
    }
}

/// Has `run_team` called when time alone changes something.
fn set_timer(app: &mut AppState, tx: &Tx, now: Instant) {
    let limit = idle_limit(&app.settings);
    let team = &mut app.team;
    let settling = team.workers.iter().filter_map(Worker::settles_at);
    let resting = team.workers.iter().filter_map(|w| w.rests_at(limit?));
    let calls = team.calls.iter().map(|c| c.deadline);
    let waits = team.peer_waits.iter().map(|w| w.deadline);
    let times = settling.chain(resting).chain(calls).chain(waits);
    let Some(next) = times.min() else {
        return;
    };
    let next = next.max(now + Duration::from_millis(5));
    if team.timer.is_some_and(|at| at <= next && at > now) {
        return;
    }
    team.timer = Some(next);
    let tx = tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep_until(next.into()).await;
        let _ = tx.send(InternalMsg::TeamTick);
    });
}

// ---- Stopping and closing ----

/// Stops what an executor does. It stays open for something else.
fn stop_worker(app: &mut AppState, id: &str, by_call: bool, client: &BridgeClient) {
    let Some(worker) = app.team.worker_mut(id) else {
        return;
    };
    if !worker.state().is_active() {
        return;
    }
    worker.app.queued_prompts.clear();
    worker.stopped_by_call = by_call;
    if !by_call {
        worker.note = Some("the user stopped it".into());
    }
    if std::mem::take(&mut worker.waits_for_slot) {
        // It had nothing to do yet, but whoever waits for it has to hear of it.
        worker.working = true;
        return;
    }
    if worker.app.pending_recovery.is_some() {
        cancel_pending_recovery(&mut worker.app, client);
    }
    let session_id = worker.app.session_id.clone();
    // Cancel pending user-input/approval cards so a blocked worker settles cleanly after stop.
    let pending: Vec<PendingRequest> = std::mem::take(&mut worker.app.pending_requests);
    for req in pending {
        let answer = if req.is_user_input {
            json!({ "cancelled": true })
        } else {
            json!({ "decision": "cancel" })
        };
        respond(&mut worker.app, req, answer, client, &worker.tx);
    }
    app.pending_requests.retain(|r| {
        r.asked_by
            .as_ref()
            .is_none_or(|o| o.session_id != session_id)
    });
    let tasks: Vec<String> = app
        .team
        .worker(id)
        .map(|w| {
            w.app
                .background_tasks
                .iter()
                .map(|t| t.task_id.clone())
                .collect()
        })
        .unwrap_or_default();
    let client = client.clone();
    tokio::spawn(async move {
        let params = json!({ "sessionId": session_id, "force": false });
        let _ = client.call("turn.interrupt", Some(params)).await;
        for task in tasks {
            let params = json!({ "sessionId": session_id, "taskId": task });
            let _ = client.call("background.stop", Some(params)).await;
        }
    });
}

/// The `✕` of an executor in the bar: stops it, or closes it if it does nothing.
pub(super) fn stop_or_close_worker(
    app: &mut AppState,
    session_id: &str,
    client: &BridgeClient,
    tx: &Tx,
) {
    let Some(worker) = app.team.by_session(session_id) else {
        return;
    };
    let id = worker.id.clone();
    if worker.state().is_active() {
        stop_worker(app, &id, false, client);
        app.set_toast(format!("Stopping {id}…"));
    } else {
        close_by_user(app, &id, client, tx);
    }
}

fn close_by_user(app: &mut AppState, id: &str, client: &BridgeClient, tx: &Tx) {
    if app.team.worker(id).is_some_and(|w| w.state().is_active()) {
        app.set_toast(format!("{id} still works — stop it first"));
        return;
    }
    let worktree = app.team.worker(id).and_then(|w| w.worktree.clone());
    let Some(worktree) = worktree else {
        close_worker(app, id, client, tx);
        app.set_toast(format!("Closed {id}"));
        return;
    };
    let (tx, worker) = (tx.clone(), id.to_string());
    tokio::spawn(async move {
        let _ = tx.send(InternalMsg::WorktreeChecked {
            worker,
            call_id: None,
            unmerged: unmerged_changes(&worktree).await,
        });
    });
}

/// Closes an executor with a worktree, unless that would lose changes.
pub(super) fn close_checked_worker(
    app: &mut AppState,
    id: &str,
    call_id: Option<String>,
    unmerged: Vec<String>,
    client: &BridgeClient,
    tx: &Tx,
) {
    let active = app.team.worker(id).is_some_and(|w| w.state().is_active());
    let refused = active || !unmerged.is_empty();
    let text = if active {
        format!("{id} still works. Stop it first, or pass `force` to drop what it does.")
    } else if !unmerged.is_empty() {
        format!(
            "{id} has changes that are not merged: {}. Use `workers apply`, or close it with `force`.",
            unmerged.join(", ")
        )
    } else {
        close_worker(app, id, client, tx);
        format!("Closed {id}.")
    };
    match call_id {
        Some(call_id) => {
            answer_call(
                client,
                tx,
                &app.session_id,
                &call_id,
                &text,
                refused,
                Vec::new(),
            );
        }
        None => app.set_toast(text),
    }
}

/// Ends an executor for good, with its pane and its worktree.
fn close_worker(app: &mut AppState, id: &str, client: &BridgeClient, tx: &Tx) {
    let Some(at) = app.team.workers.iter().position(|w| w.id == id) else {
        return;
    };
    let worker = app.team.workers.remove(at);
    let session_id = worker.app.session_id.clone();
    app.team.closed.executors += 1;
    app.team.closed.add(&worker.app.token_details);
    app.team.outbox.retain(|r| r.worker != id);
    if app.team.viewed.as_deref() == Some(id) {
        app.team.viewed = None;
    }
    end_row(app, &session_id, tx);
    if let Some(worktree) = worker.worktree {
        tokio::spawn(async move { remove_worktree(&worktree).await });
    }
    if worker.app.session_state != SessionState::Failed {
        close_session(session_id.clone(), client);
    }
    history::forget_session(session_id);
}

/// Takes an executor out of the bar and closes its pane.
fn end_row(app: &mut AppState, session_id: &str, tx: &Tx) {
    let Some(at) = app.subagents.iter().position(|s| s.id == session_id) else {
        return;
    };
    let mut row = app.subagents.remove(at);
    row.status = "completed".into();
    app.team.ended_rows.push(row.id.clone());
    app.open_subagent_panes.remove(&row.id);
    if app.active_subagent_hooks.remove(&row.id) {
        spawn_subagent_hook(app, &row, "ended", tx, false);
    }
}

/// Closes the whole team. A worktree with changes that nobody has merged stays on the disk.
fn close_all_workers(app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    let ids: Vec<String> = app.team.workers.iter().map(|w| w.id.clone()).collect();
    for id in ids {
        let worktree = app.team.worker_mut(&id).and_then(|w| w.worktree.take());
        if let Some(worktree) = worktree {
            let (tx, id) = (tx.clone(), id.clone());
            tokio::spawn(async move {
                if unmerged_changes(&worktree).await.is_empty() {
                    return remove_worktree(&worktree).await;
                }
                let path = worktree.display();
                let _ = tx.send(InternalMsg::Toast(format!(
                    "The changes of {id} were not merged. They are still in {path}"
                )));
            });
        }
        close_worker(app, &id, client, tx);
    }
}

// ---- The bar and the panes ----

/// Shows every executor in the bar above the composer, and in its own pane if there is a hook.
fn sync_rows(app: &mut AppState, proto: &TerminalProto, tx: &Tx) {
    for id in std::mem::take(&mut app.team.ended_rows) {
        proto.report_subagent(&id, OscState::Clear, &app.osc_app, None, None);
    }
    let workers = std::mem::take(&mut app.team.workers);
    let mut starts = Vec::new();
    for worker in &workers {
        let row = row_of(worker, app, proto);
        let known = app.subagents.iter_mut().find(|s| s.id == row.id);
        if row.is_active() && !known.as_ref().is_some_and(|k| k.is_active()) {
            starts.push(row.id.clone());
        }
        let status_changed = known.as_ref().is_none_or(|k| k.status != row.status);
        match known {
            Some(known) => *known = row.clone(),
            None => app.subagents.push(row.clone()),
        }
        if status_changed {
            proto.report_subagent(
                &row.id,
                subagent_osc_state(&row.status, app.is_running),
                &worker.app.osc_app,
                Some(&row.title),
                row.activity.as_deref(),
            );
        }
    }
    app.team.workers = workers;
    for session_id in starts {
        open_pane(app, &session_id, tx);
    }
}

/// Shows an executor that starts to work in a pane of its own, if the settings want that. Once
/// there are as many panes as they allow, one that is idle makes room.
fn open_pane(app: &mut AppState, session_id: &str, tx: &Tx) {
    let settings = &app.settings;
    if !settings.subagent_hook_auto
        || settings.subagent_hook.trim().is_empty()
        || app.active_subagent_hooks.contains(session_id)
    {
        return;
    }
    let hooks = &app.active_subagent_hooks;
    let has_pane = |w: &&Worker| hooks.contains(w.session_id());
    if app.team.workers.iter().filter(has_pane).count() >= settings.team_auto_open_panes {
        let spare = |w: &&Worker| !w.state().is_active() && !w.pane_kept;
        let mut idle = app.team.workers.iter().filter(has_pane).filter(spare);
        let Some(idle) = idle.next().map(|w| w.session_id().to_string()) else {
            return;
        };
        run_pane_hook(app, &idle, "ended", tx);
        app.active_subagent_hooks.remove(&idle);
    }
    run_pane_hook(app, session_id, "started", tx);
    app.active_subagent_hooks.insert(session_id.to_string());
    if let Some(worker) = app.team.by_session_mut(session_id) {
        worker.pane_opened = Some(Instant::now());
    }
}

fn run_pane_hook(app: &mut AppState, session_id: &str, action: &str, tx: &Tx) {
    if let Some(row) = app.subagents.iter().find(|s| s.id == session_id).cloned() {
        spawn_subagent_hook(app, &row, action, tx, false);
    }
}

fn row_of(worker: &Worker, app: &AppState, proto: &TerminalProto) -> SubagentState {
    let session = &worker.app;
    let state = worker.state();
    let activity = Some(report::activity(worker)).filter(|a| !a.is_empty());
    let elapsed = worker.working_since.elapsed().as_millis();
    let (_, model) = worker.model_label().split_once('/').map_or_else(
        || (String::new(), String::new()),
        |(harness, model)| (harness.to_string(), model.to_string()),
    );
    SubagentState {
        id: session.session_id.clone(),
        child_thread_id: None,
        native_task_id: None,
        title: session.title.clone(),
        prompt: worker.task.clone(),
        model: Some(model),
        status: state.bar_status().into(),
        summary: None,
        activity: activity.map(|a| sanitize_terminal_text(&a)),
        step_count: session.turns.iter().map(|t| t.tools.len()).sum(),
        started_at: None,
        started_at_ms: now_ms().saturating_sub(elapsed) as u64,
        log_path: None,
        external: false,
        command: Some(view_command(proto.exe_path(), app, &session.session_id)),
        entries: Vec::new(),
        transcript: String::new(),
        osc_app: Some(session.osc_app.clone()),
        worker: true,
    }
}

/// The command line that shows a session in another terminal.
fn view_command(exe: &str, app: &AppState, session_id: &str) -> String {
    let quote = crate::posix_shell_quote;
    let mut words = Vec::new();
    for name in ["EIXO_DATA_DIR", "EIXO_CONFIG_DIR", "EIXO_CACHE_DIR"] {
        if let Some(value) = std::env::var(name).ok().filter(|v| !v.is_empty()) {
            words.push(quote(&format!("{name}={value}")));
        }
    }
    if !words.is_empty() {
        words.insert(0, "env".into());
    }
    words.push(quote(exe));
    words.extend(["--view".into(), quote(session_id)]);
    let default_socket = crate::bridge::client::default_socket_path();
    let socket = app.cli_socket.clone();
    let socket = socket.unwrap_or_else(|| default_socket.to_string_lossy().into_owned());
    words.extend(["--socket".into(), quote(&socket)]);
    words.join(" ")
}

/// Shows an executor in place of the main session.
fn show_worker(app: &mut AppState, session_id: &str) {
    if let Some(worker) = app.team.by_session_mut(session_id) {
        worker.app.follow_tail = true;
        worker.app.scroll_offset = 0;
        app.team.viewed = Some(worker.id.clone());
    }
}

/// Shows an executor: in a pane of its own with `use_hook`, else in place of the main session.
pub(super) fn view_worker(app: &mut AppState, row: &SubagentState, use_hook: bool, tx: &Tx) {
    let Some(worker) = app.team.by_session_mut(&row.id) else {
        return;
    };
    if !use_hook {
        return show_worker(app, &row.id);
    }
    // The pane loads what is on disk.
    let _ = persist_session_sync(&mut worker.app);
    worker.pane_opened = Some(Instant::now());
    worker.pane_kept = true;
    spawn_subagent_hook_open(app, row, tx);
}

// ---- Leaving and coming back ----

/// Whether the team can be left. Tells the user what to do if not.
pub(super) fn can_leave_team(app: &mut AppState) -> bool {
    let active = app.team.count(WorkerState::is_active);
    if active > 0 {
        app.set_toast(format!(
            "{active} executor{} still working — /team stop all first",
            if active == 1 { " is" } else { "s are" }
        ));
    }
    active == 0
}

/// The session is about to be replaced. Its team is saved while it still has its id.
pub(super) fn leave_team(app: &mut AppState) {
    save_team(app);
    app.team.leaving = true;
}

/// Puts the executors of the session that was left to sleep, and takes on those of the new one.
pub(super) fn adopt_team(app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    if !std::mem::take(&mut app.team.leaving) {
        return;
    }
    let was_on = app.team.on;
    for session_id in take_all_workers(app, tx) {
        close_session(session_id, client);
    }
    app.team = Team::default();
    let saved = crate::team::saved::load(&app.session_id);
    let on = saved
        .as_ref()
        .map_or(was_on && app.turns.is_empty(), |s| s.on);
    set_team_on(app, on);
    restore_workers(app, saved, tx);
}

/// Closes the panes of all executors and returns their sessions, which are to be closed. The file
/// of the team still lists them.
#[cfg(test)]
pub(super) fn park_all_workers(app: &mut AppState, tx: &Tx) -> Vec<String> {
    park_all_workers_with_warnings(app, tx).0
}

pub(super) fn park_all_workers_with_warnings(
    app: &mut AppState,
    tx: &Tx,
) -> (Vec<String>, Vec<String>) {
    save_team(app);
    take_all_workers_with_warnings(app, tx)
}

fn take_all_workers(app: &mut AppState, tx: &Tx) -> Vec<String> {
    take_all_workers_with_warnings(app, tx).0
}

fn take_all_workers_with_warnings(app: &mut AppState, tx: &Tx) -> (Vec<String>, Vec<String>) {
    let mut open = Vec::new();
    let mut warnings = Vec::new();
    for mut worker in std::mem::take(&mut app.team.workers) {
        if let Err(err) = persist_session_sync(&mut worker.app) {
            let raw = if !worker.app.turns.is_empty() {
                let meta = session_index_meta(&worker.app);
                match history::write_recovery_copy(
                    &meta,
                    &worker.app.turns,
                    worker.app.hidden_earlier_turns,
                ) {
                    Ok(path) => format!(
                        "Warning: failed to save executor session {}: {err}\nRecovery copy saved to: {}",
                        worker.app.session_id,
                        path.display()
                    ),
                    Err(rec_err) => format!(
                        "Warning: failed to save executor session {}: {err} (recovery copy also failed: {rec_err})",
                        worker.app.session_id
                    ),
                }
            } else {
                format!(
                    "Warning: failed to save executor session {}: {err}",
                    worker.app.session_id
                )
            };
            warnings.push(sanitize_terminal_text(&raw));
        }
        end_row(app, &worker.app.session_id, tx);
        if worker.app.session_state != SessionState::Failed {
            open.push(worker.app.session_id);
        }
    }
    (open, warnings)
}

/// Opens the executors that a session had when it was last open. They sleep until needed.
pub(super) fn restore_workers(
    app: &mut AppState,
    saved: Option<crate::team::saved::SavedTeam>,
    tx: &Tx,
) {
    let Some(saved) = saved else {
        return;
    };
    app.team.started = saved.started;
    app.team.closed = saved.closed;
    let window = clamp_resume_window_turns(app.settings.resume_window_turns);
    for entry in saved.workers {
        let (id, driver) = (entry.session_id.clone(), entry.driver.clone());
        let mut session = worker_app(app, id, driver, entry.read_only);
        let history_error = match history::try_acquire_session_owner(&entry.session_id) {
            Ok(lease) => match history::load_turns_windowed(&entry.session_id, window) {
                Ok((turns, hidden)) => {
                    lease.note_durable_turns(hidden + turns.len());
                    session.turns = turns;
                    session.hidden_earlier_turns = hidden;
                    session.session_owner = Some(lease);
                    None
                }
                Err(e) => Some(format!("Could not load worker history: {e}")),
            },
            Err(history::OwnerAcquireError::Busy) => Some(format!(
                "Worker session {} is already open in another terminal",
                entry.session_id
            )),
            Err(history::OwnerAcquireError::Io(e)) => {
                Some(format!("Could not lock worker session: {e}"))
            }
        };
        entry.apply_to(&mut session);
        if let Some(ref err) = history_error {
            session.session_state = SessionState::Failed;
            session.open_error = Some(err.clone());
        }
        let modes = worker_modes(app);
        (session.interaction_mode, session.runtime_mode) = modes.clone();
        let mut worker = Worker {
            tx: worker_channel(tx, entry.session_id.clone()),
            id: entry.id,
            task: entry.task,
            app: Box::new(session),
            proto: TerminalProto::silent(),
            read_only: entry.read_only,
            worktree: entry
                .worktree
                .filter(|p| crate::team::worktree::is_safe_worktree_path(p)),
            wake_each: false,
            waits_for_slot: false,
            working: false,
            working_since: Instant::now(),
            quiet_since: Some(Instant::now()),
            reported_turns: entry.reported_turns,
            reported_requests: Default::default(),
            stopped_by_call: false,
            for_user: false,
            asks: Vec::new(),
            note: history_error,
            modes,
            pane_opened: None,
            pane_kept: false,
            last_edits: None,
            told: 0,
            looked: 0,
            hinted: Default::default(),
            labels: Vec::new(),
        };
        if worker.total_turns() > worker.reported_turns {
            // It was at work when eixo ended.
            if let Some(turn) = worker.app.turns.last_mut().filter(|t| !t.completed) {
                turn.completed = true;
                turn.status = "interrupted".into();
            }
            worker.note = Some("eixo was restarted in the meantime".into());
            worker.working = true;
        }
        app.team.workers.push(worker);
    }
    // They come with the next prompt. Nobody expects a turn to start by itself here.
    app.team.held = true;
}

/// Quits, or asks once more if executors still work.
pub(super) fn request_quit(app: &mut AppState) {
    const ASK_AGAIN: Duration = Duration::from_secs(4);
    let active = app.team.count(WorkerState::is_active);
    let confirmed = app
        .team
        .quit_asked
        .is_some_and(|at| at.elapsed() < ASK_AGAIN);
    if active > 0 && !confirmed {
        app.team.quit_asked = Some(Instant::now());
        app.set_toast(format!(
            "{active} executor{} still working — again to quit",
            if active == 1 { " is" } else { "s are" }
        ));
        return;
    }
    app.should_quit = true;
    app.intentional_exit = true;
}

/// `/team`, which opens the Team tab, and what can come after it.
pub(super) fn run_team_command(arg: &str, app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    let (action, rest) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
    let action = action.trim().to_ascii_lowercase();
    let (id, text) = rest
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((rest.trim(), ""));
    let text = text.trim();
    match action.as_str() {
        "" => return open_team_tab(app, client, tx),
        "on" => return switch_team_mode(app, true, client, tx),
        "off" => return switch_team_mode(app, false, client, tx),
        "steer" | "ask" if !text.is_empty() => {}
        "stop" | "close" | "view" => {}
        _ => {
            app.set_toast("Usage: /team [on|off|view|steer|ask|stop|close] [executor|all] [text]");
            return;
        }
    }
    if id.eq_ignore_ascii_case("all") && matches!(action.as_str(), "stop" | "close") {
        let ids: Vec<String> = app.team.workers.iter().map(|w| w.id.clone()).collect();
        for id in &ids {
            match action.as_str() {
                "stop" => stop_worker(app, id, false, client),
                _ => close_by_user(app, id, client, tx),
            }
        }
        if ids.is_empty() {
            app.set_toast("No executor is open");
        } else if action == "stop" {
            app.set_toast("Stopping all executors…");
        }
        return;
    }
    let only = match app.team.workers.as_slice() {
        [worker] if id.is_empty() => worker.id.clone(),
        _ => id.to_string(),
    };
    let session_id = match worker_or_error(&mut app.team, &only) {
        Ok(worker) => worker.app.session_id.clone(),
        Err(problem) => return app.set_toast(problem),
    };
    match action.as_str() {
        "stop" => {
            stop_worker(app, &only, false, client);
            app.set_toast(format!("Stopping {only}…"));
        }
        "close" => close_by_user(app, &only, client, tx),
        "view" => {
            if app.subagents.iter().any(|s| s.id == session_id) {
                open_subagent_action(&session_id, app, tx, true);
            } else {
                show_worker(app, &session_id);
            }
        }
        _ => {
            let mode = if action == "ask" {
                MessageMode::Ask
            } else {
                MessageMode::Steer
            };
            let call = Message {
                to: only.clone(),
                mode,
                text: text.to_string(),
                answers: Default::default(),
            };
            match message(app, call, true, client) {
                // The answer is to be seen there.
                Ok(_) if action == "ask" => {
                    if !app.open_subagent_panes.contains(&session_id) {
                        if app.subagents.iter().any(|s| s.id == session_id) {
                            open_subagent_action(&session_id, app, tx, true);
                        } else {
                            show_worker(app, &session_id);
                        }
                    }
                }
                Ok(_) => app.set_toast(format!("Sent to {only} — /team view {only}")),
                Err(problem) => app.set_toast(problem),
            }
        }
    }
}

pub(super) fn save_team(app: &mut AppState) {
    if app.role != PaneRole::Main || app.session_id.is_empty() {
        return;
    }
    if let Err(e) = crate::team::saved::save(&app.session_id, &mut app.team) {
        app.set_toast(format!("Could not save the team: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_calls_records_team_steps_under_opencode_execute() {
        let mut app = AppState::new("/tmp".into(), "opencode".into(), "opencode".into());
        let mut turn = TurnState::new("t1".into(), "work".into());
        turn.tools.push(ToolItemState {
            id: "exec-1".into(),
            item_type: "dynamic_tool".into(),
            status: "running".into(),
            label: "execute".into(),
            action_kind: "tool".into(),
            file_path: None,
            command: None,
            exit_code: None,
            viewed_image_path: None,
            viewed_image_size: None,
            has_detail: true,
            detail_preview: None,
            expanded_input: None,
            expanded_output: None,
            expanded_diff: None,
            live_output: String::new(),
            live_running: false,
            truncated: false,
        });
        app.turns.push(turn);
        let mut labels = vec![
            ("delegate".into(), "Delegated w1".into()),
            ("message".into(), "Asked w1 · build id?".into()),
        ];
        label_calls(&mut labels, &mut app);
        assert!(labels.is_empty());
        let team_labels: Vec<&str> = app.turns[0]
            .tools
            .iter()
            .filter(|t| t.action_kind == TEAM_ACTION)
            .map(|t| t.label.as_str())
            .collect();
        assert_eq!(team_labels, vec!["Delegated w1", "Asked w1 · build id?"]);
    }
}
