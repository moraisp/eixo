//! A prompt for a team without a terminal: `eixo -p … --team`. The session is the same as in the
//! terminal, so it can be resumed there.

use super::workers::{restore_workers, set_team_on};
use super::*;
use crate::team::tools::ModelSpec;
use crate::team::Spent;
use crate::ui::text::for_stdout;
use std::io::IsTerminal;

/// Whether the prompt goes to a team: with `--team`, or in a session that has one.
pub fn prompt_is_for_team(opts: &CliOptions) -> bool {
    let has_team = || {
        let cwd = std::env::current_dir().ok()?;
        let entry = resumed_for_prompt(opts, &cwd.to_string_lossy()).ok()??;
        Some(crate::team::saved::load(&entry.session_id)?.on)
    };
    opts.team || has_team().unwrap_or(false)
}

/// Runs the prompt until the orchestrator is done and no executor works any more.
pub async fn run_team_prompt(client: &BridgeClient, opts: &CliOptions) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let cwd = cwd.to_string_lossy().to_string();
    let entry = resumed_for_prompt(opts, &cwd)?;
    run_team_prompt_with_entry(client, opts, cwd, entry).await
}

pub(super) async fn run_team_prompt_with_entry(
    client: &BridgeClient,
    opts: &CliOptions,
    cwd: String,
    entry: Option<history::SessionIndexEntry>,
) -> Result<(), String> {
    let (settings, _) = Settings::load();
    let driver = opts
        .harness
        .clone()
        .or_else(|| entry.as_ref().map(|e| e.harness.clone()))
        .unwrap_or_else(default_driver);
    let osc_app = osc_app_for_driver(&driver);
    let mut app = AppState::new(cwd, driver.clone(), osc_app);
    app.use_settings(settings);
    if let Some(executor) = opts.executor.as_deref() {
        app.settings.team_executor = Some(executor_of(executor, &driver)?);
    }
    app.cli_socket = opts.socket.clone();
    app.acp_agent_id = opts.acp_agent_id.clone();
    if let Some(entry) = &entry {
        let lease = match history::try_acquire_session_owner(&entry.session_id) {
            Ok(lease) => lease,
            Err(history::OwnerAcquireError::Busy) => {
                return Err(format!(
                    "session {} is already open in another terminal (close it first, or run without --resume/--continue)",
                    entry.session_id
                ));
            }
            Err(history::OwnerAcquireError::Io(e)) => {
                return Err(format!("could not lock session {}: {e}", entry.session_id));
            }
        };
        let window = clamp_resume_window_turns(app.settings.resume_window_turns);
        let (turns, hidden) = history::load_turns_windowed(&entry.session_id, window)?;
        lease.note_durable_turns(hidden + turns.len());
        app.session_owner = Some(lease);
        resume_into(&mut app, entry, (turns, hidden), opts);
    }
    take_modes(&mut app, opts, entry.as_ref());
    let (tx, rx) = mpsc::unbounded_channel();
    let saved_team = crate::team::saved::load(&app.session_id);
    set_team_on(&mut app, true);
    app.team.without_user = true;
    restore_workers(&mut app, saved_team, &tx);
    let prompt = opts.prompt.clone().unwrap_or_default();
    if prompt.trim().is_empty() {
        return Err("prompt cannot be empty in -p --team mode".into());
    }
    app.queued_prompts
        .push(QueuedPrompt::new(prompt, Vec::new()));
    let mut ui = Ui {
        app,
        client: client.clone(),
        tx,
        proto: TerminalProto::silent(),
        kitty: KittyMediaManager::new(false),
        keybindings: Keybindings::empty(),
        areas: None,
        drag: None,
        last_click: None,
        restored_reload_reason: None,
        hot_reload_on: false,
        warming: false,
        editor_requested: false,
        plugins: PluginHost::default(),
        bar_jobs: Vec::new(),
        config_stamps: ConfigStamps::now(),
    };
    let explicit_mode = explicit_cli_mode(opts);
    ui.app.explicit_mode = explicit_mode;
    let daemon_info = client.call("daemon.info", None).await.ok();
    check_daemon_supports_expected_mode(daemon_info.as_ref(), explicit_mode)?;
    let events = client.events();
    let params = first_session_params(&mut ui.app, opts, entry.as_ref(), &driver, None);
    let permissions = permission_params(&ui.app);
    let _ = client.call("permissions.set", Some(permissions)).await;
    if let Some(info) = daemon_info {
        let _ = ui.tx.send(InternalMsg::DaemonInfo(info));
    }
    let request = ui.app.begin_session_request();
    let (info, _) = attach_or_create_session_for_headless(client, params, explicit_mode).await?;
    let _ = ui.tx.send(InternalMsg::SessionReady {
        request,
        info: Ok(info),
    });
    let result = ui.run_to_the_end(events, rx).await;
    let shutdown = ui.shut_down_report(result.is_err()).await;
    match (result, shutdown.save_warning) {
        (Ok(()), None) => Ok(()),
        (Ok(()), Some(warn)) => Err(warn),
        (Err(err), None) => Err(err),
        (Err(err), Some(warn)) => {
            eprintln!("{warn}");
            Err(err)
        }
    }
}

/// Why a run without a user ends when the harness asks something.
pub(crate) fn unanswerable(is_question: bool) -> String {
    match is_question {
        true => "the harness asked a question, which -p cannot answer (run without -p)",
        false => {
            "the harness asked for approval, which -p cannot give \
             (allow more with --edits, --auto or --bypass, or run without -p)"
        }
    }
    .into()
}

/// `harness[/model[:effort]]` of `--executor`.
fn executor_of(text: &str, driver: &str) -> Result<TeamExecutor, String> {
    let spec = ModelSpec::parse(text).ok_or("--executor requires harness[/model[:effort]]")?;
    Ok(TeamExecutor {
        driver: spec.harness.unwrap_or(driver).into(),
        model: spec.model,
        effort: spec.effort,
    })
}

/// The session that `-c` or `--resume <id>` means for `-p`.
pub fn resumed_for_prompt(
    opts: &CliOptions,
    cwd: &str,
) -> Result<Option<history::SessionIndexEntry>, String> {
    match &opts.resume_id {
        _ if opts.continue_last => Ok(history::latest_for_cwd(cwd)),
        None => Ok(None),
        Some(None) => Err("--resume requires a session ID in -p mode (or use --continue)".into()),
        Some(Some(id)) => match history::find_session_for_cwd(id, cwd) {
            Some(entry) => Ok(Some(entry)),
            None => Err(match history::find_session(id) {
                Some(other) => format!(
                    "session {} belongs to another folder ({})",
                    other.session_id, other.cwd
                ),
                None => format!("session not found: {id}"),
            }),
        },
    }
}

/// What the orchestrator writes, as it comes.
#[derive(Default)]
struct Printer {
    message: String,
    written: bool,
}

impl Printer {
    fn on_event(&mut self, ev: &BridgeEvent) {
        if matches!(ev.event.as_str(), "turn.started" | "turn.completed") {
            self.message.clear();
            return;
        }
        let text = |key: &str| ev.payload.get(key).and_then(Value::as_str);
        let new = match ev.event.as_str() {
            "assistant.delta" => text("delta").or_else(|| text("text")),
            // Some harnesses send a message in one piece.
            "assistant.completed" => text("delta").or_else(|| {
                let is_new = text("itemId").is_none_or(|id| id != self.message);
                text("text").filter(|_| is_new)
            }),
            _ => None,
        };
        let Some(new) = new.filter(|t| !t.is_empty()) else {
            return;
        };
        let id = text("itemId").unwrap_or("__anon__");
        let mut out = io::stdout();
        if id != self.message {
            if self.written {
                let _ = out.write_all(b"\n\n");
            }
            self.message = id.into();
        }
        let _ = out.write_all(for_stdout(new, out.is_terminal()).as_bytes());
        let _ = out.flush();
        self.written = true;
    }
}

impl Ui {
    async fn run_to_the_end(
        &mut self,
        mut events: mpsc::UnboundedReceiver<BridgeEvent>,
        mut internal: mpsc::UnboundedReceiver<InternalMsg>,
    ) -> Result<(), String> {
        let mut printer = Printer::default();
        let mut sigterm = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
        let result = loop {
            tokio::select! {
                ev = events.recv() => {
                    let Some(ev) = ev else {
                        break Err("the bridge event stream ended".into());
                    };
                    if ev.event == "bridge.disconnected" {
                        break Err("lost the connection to the bridge daemon".into());
                    }
                    if ev.session_id.as_deref() == Some(self.app.session_id.as_str()) {
                        printer.on_event(&ev);
                    }
                    self.on_bridge_event(ev);
                }
                Some(msg) = internal.recv() => self.on_internal(msg),
                _ = tokio::signal::ctrl_c() => break Err("interrupted".into()),
                _ = sigterm.recv() => break Err("terminated".into()),
            }
            if let Some(result) = self.outcome() {
                break result;
            }
        };
        if printer.written {
            println!();
        }
        self.print_usage();
        result
    }

    fn print_usage(&self) {
        let mut own = Spent::default();
        own.add(&self.app.token_details);
        let team = self.app.team.spent();
        for (who, spent) in [
            ("orchestrator".to_string(), own),
            (format!("{} executors", team.executors), team),
        ] {
            eprintln!(
                "{who}: in {} ({:.0}% cached), out {}, ~${:.4}",
                spent.input,
                spent.cached_percent(),
                spent.output,
                spent.cost_usd
            );
        }
    }

    /// How the run ended, once nothing goes on any more.
    pub(super) fn outcome(&self) -> Option<Result<(), String>> {
        let app = &self.app;
        if app.role == PaneRole::Viewer {
            return Some(Err(format!(
                "session {} is already open in another terminal",
                app.session_id
            )));
        }
        if app.session_state == SessionState::Failed {
            let error = app.open_error.clone();
            return Some(Err(error.unwrap_or_else(|| "session error".into())));
        }
        if let Some(request) = app.pending_requests.iter().find(|r| r.asked_by.is_none()) {
            return Some(Err(unanswerable(request.is_user_input)));
        }
        let turn = app.turns.last().filter(|t| t.completed)?;
        let goes_on = app.session_state != SessionState::Live
            || app.is_running
            || !app.queued_prompts.is_empty()
            || app.pending_recovery.is_some()
            || app.activity == ActivityState::Compacting;
        if goes_on {
            return None;
        }
        if turn.status != "completed" {
            let error = turn.error.clone();
            return Some(Err(error.unwrap_or_else(|| turn.status.clone())));
        }
        let only_unanswered_questions = app.team.workers.iter().all(|w| {
            !w.state().is_active()
                || (w.state() == crate::team::WorkerState::Blocked
                    && !w.app.pending_requests.is_empty()
                    && w.app
                        .pending_requests
                        .iter()
                        .all(|r| r.is_user_input && w.reported_requests.contains(&r.id)))
        });
        ((!app.team.is_busy() || (app.team.calls.is_empty() && only_unanswered_questions))
            && app.team.outbox.is_empty())
        .then_some(Ok(()))
    }
}
