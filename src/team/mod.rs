//! The team of a session: its executors, what they reported, and calls that wait for them.
//! `src/tui/workers.rs` drives it.

pub mod report;
pub mod saved;
pub mod tools;
pub mod worktree;

use crate::state::app::{
    is_orchestrator_slug, ActivityState, AppState, SessionState, TokenUsageDetails,
};
use crate::state::settings::{HarnessDefaultModel, TeamExecutor};
use crate::tui::InternalMsg;
use crate::ui::terminal_proto::TerminalProto;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// How long a finished turn waits for commands it left in the background. A server never ends, and
/// the end of anything else starts another turn.
pub const BACKGROUND_GRACE: Duration = Duration::from_secs(90);
/// The bridge says shortly after a failed turn whether it tries again.
const RETRY_NOTICE: Duration = Duration::from_millis(300);

/// The harness and model of an executor when its task names none: those of the Team tab, or the
/// default of the harness. An empty model leaves the choice to the harness.
pub fn default_executor(app: &AppState) -> (String, HarnessDefaultModel) {
    let set = app.settings.team_executor.clone().unwrap_or_default();
    let driver = if set.driver.is_empty() {
        app.driver.clone()
    } else {
        set.driver.clone()
    };
    let model = executor_model(app, &driver, Some(set));
    (driver, model)
}

/// The model of an executor on a harness, unless its task names one.
pub fn executor_model(
    app: &AppState,
    driver: &str,
    set: Option<TeamExecutor>,
) -> HarnessDefaultModel {
    if let Some((model, effort)) = set.and_then(|s| Some((s.model?, s.effort))) {
        return HarnessDefaultModel {
            model,
            effort,
            ..Default::default()
        };
    }
    let acp = app.acp_agent_id.as_deref().filter(|_| driver == app.driver);
    let saved = app.settings.default_model_for(driver, acp);
    // Antigravity's own Orchestrator is a team by itself.
    let saved = saved.filter(|m| !is_orchestrator_slug(&m.model));
    saved.cloned().unwrap_or_default()
}

/// Harness, model and effort of an executor for the bottom bar.
pub fn executor_label(app: &AppState) -> (String, String, Option<String>) {
    let (driver, model) = default_executor(app);
    let slug = if !crate::state::app::is_placeholder_model(&model.model) {
        Some(model.model.clone())
    } else {
        app.catalog_for(&driver)
            .and_then(|c| c.default_model())
            .filter(|m| !is_orchestrator_slug(&m.slug))
            .map(|m| m.slug.clone())
            .or_else(|| {
                (driver == app.driver)
                    .then(|| app.effective_model_slug())
                    .filter(|s| !s.is_empty() && !is_orchestrator_slug(s))
            })
    };
    let name = slug
        .as_deref()
        .map(|s| crate::ui::overlays::team_model_name(app, &driver, s))
        .unwrap_or_default();
    let effort = model.effort.or_else(|| {
        let s = slug.as_deref()?;
        app.catalog_for(&driver)?.default_effort_for(Some(s))
    });
    let osc_app = crate::state::app::osc_app_for_driver(&driver);
    (osc_app, name, effort)
}

#[derive(Debug, Default)]
pub struct Team {
    pub on: bool,
    pub workers: Vec<Worker>,
    /// Reports the orchestrator has not seen.
    pub outbox: Vec<report::Report>,
    /// Reports in the prompt of the running turn, in case that never starts.
    pub given: Vec<report::Report>,
    /// No wakes until the next prompt: the user stopped the orchestrator, or its turn failed.
    pub held: bool,
    /// Tool calls that wait for executors.
    pub calls: Vec<HeldCall>,
    /// Tool calls of executors that wait for each other.
    pub peer_waits: Vec<PeerWait>,
    /// The executor on screen instead of the orchestrator.
    pub viewed: Option<String>,
    /// What executors used that are closed now, or were before they went to sleep.
    pub closed: Spent,
    pub started: usize,
    /// When `TeamTick` is due.
    pub timer: Option<Instant>,
    /// Calls whose step is not in the timeline yet: the tool, and what to show for it.
    pub labels: Vec<(String, String)>,
    /// The orchestrator's turn that runs.
    pub led_turn: Option<String>,
    /// The running turn delegated or messaged executors that were still active when the call returned.
    pub turn_handed_off: bool,
    /// Nobody can approve anything or step in: a run with `-p`.
    pub without_user: bool,
    /// Turns were taken back, perhaps those that started an executor.
    pub rewound: bool,
    /// The session is about to be replaced by one with a team of its own.
    pub leaving: bool,
    /// When the user was told that executors still work.
    pub quit_asked: Option<Instant>,
    /// Rows of the bar that were removed, whose status the terminal still shows.
    pub ended_rows: Vec<String>,
    /// What the file of the team was last written for.
    pub saved: String,
}

/// Tokens and their price at the rates of the API.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spent {
    /// Executors that are gone.
    pub executors: usize,
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub cost_usd: f64,
}

impl Spent {
    pub fn add(&mut self, usage: &TokenUsageDetails) {
        self.input += usage.session_input_tokens;
        self.cached += usage.session_cached_input_tokens;
        self.output += usage.session_output_tokens;
        self.cost_usd += usage.session_cost_usd;
    }

    pub fn cached_percent(&self) -> f64 {
        self.cached.min(self.input) as f64 / self.input.max(1) as f64 * 100.0
    }
}

/// A tool call that is answered once its executors are done, or at the deadline.
#[derive(Debug)]
pub struct HeldCall {
    pub call_id: String,
    pub workers: Vec<String>,
    pub deadline: Instant,
    /// What to say besides the reports.
    pub note: String,
}

/// An executor that waits for another one, until that is done or somebody writes to it.
#[derive(Debug)]
pub struct PeerWait {
    pub call_id: String,
    pub from: String,
    pub to: String,
    pub deadline: Instant,
    pub got_message: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerState {
    /// Too many others work at the moment.
    Queued,
    Running,
    /// Waits for an approval or an answer.
    Blocked,
    Idle,
    Failed,
}

impl WorkerState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Blocked)
    }

    /// The word for it in the bar, which knows those of subagents.
    pub fn bar_status(self) -> &'static str {
        match self {
            Self::Queued => "pending",
            Self::Running => "running",
            Self::Blocked => "blocked",
            Self::Idle => "idle",
            Self::Failed => "failed",
        }
    }
}

/// A question to an executor in the middle of its work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// The answer starts with this.
    pub tag: String,
    /// The user asked it and sees the answer in the executor's view.
    pub by_user: bool,
}

/// An executor: a session like the main one, but drawn only when you look at it.
#[derive(Debug)]
pub struct Worker {
    pub id: String,
    pub task: String,
    pub app: Box<AppState>,
    /// Its results come back as `InternalMsg::ForWorker`.
    pub tx: UnboundedSender<InternalMsg>,
    /// Silent: the terminal belongs to the orchestrator.
    pub proto: TerminalProto,
    pub read_only: bool,
    pub worktree: Option<PathBuf>,
    pub wake_each: bool,
    pub waits_for_slot: bool,
    /// Has done something that is not reported yet.
    pub working: bool,
    pub working_since: Instant,
    /// When its last turn ended.
    pub quiet_since: Option<Instant>,
    /// Turns of the conversation that are reported.
    pub reported_turns: usize,
    /// Questions that are reported.
    pub reported_requests: BTreeSet<String>,
    /// The orchestrator stopped it, and needs no report of that.
    pub stopped_by_call: bool,
    /// Only answers a question of the user, which is not the orchestrator's business.
    pub for_user: bool,
    pub asks: Vec<Ask>,
    /// Something the next report should mention.
    pub note: Option<String>,
    /// Interaction and runtime mode it was last asked to have.
    pub modes: (String, String),
    /// When its pane was opened. What it does right after that may be missing there.
    pub pane_opened: Option<Instant>,
    /// The user opened the pane, so it does not make room for another.
    pub pane_kept: bool,
    /// The files its last reported work edited, and when that ended.
    pub last_edits: Option<(Instant, Vec<String>)>,
    /// How often it wrote to other executors since it got its task.
    pub told: usize,
    /// How often it called `peers` look since it got its task.
    pub looked: usize,
    /// What it was already told about others, so that it hears it once.
    pub hinted: BTreeSet<String>,
    /// As `Team::labels`, for its own calls.
    pub labels: Vec<(String, String)>,
}

impl Worker {
    /// Adds something to what its next report mentions.
    pub fn add_note(&mut self, note: String) {
        match &mut self.note {
            Some(notes) => notes.push_str(&format!("; {note}")),
            None => self.note = Some(note),
        }
    }

    pub fn session_id(&self) -> &str {
        &self.app.session_id
    }

    /// Whether it is doing something, apart from commands in the background.
    fn is_busy(&self) -> bool {
        let app = &self.app;
        match app.session_state {
            SessionState::Opening => true,
            SessionState::Failed => false,
            SessionState::Live => {
                let will_send = !app.queued_prompts.is_empty() && !self.last_turn_failed();
                app.is_running
                    || will_send
                    || app.activity == ActivityState::Compacting
                    || app.pending_recovery.is_some()
            }
        }
    }

    pub fn has_background_work(&self) -> bool {
        self.app.pending_background_tasks > 0 || !self.app.background_tasks.is_empty()
    }

    pub fn last_turn_failed(&self) -> bool {
        let last = self.app.turns.last();
        last.is_some_and(|t| t.completed && t.status != "completed")
    }

    /// Notes whether it works. To be called after everything that may have changed that.
    pub fn observe(&mut self, now: Instant) {
        if self.waits_for_slot || !self.is_busy() {
            self.quiet_since.get_or_insert(now);
            return;
        }
        if !std::mem::replace(&mut self.working, true) {
            self.working_since = now;
        }
        self.quiet_since = None;
    }

    /// When its work counts as done. None while it works, or has done nothing.
    pub fn settles_at(&self) -> Option<Instant> {
        let quiet_since = self.quiet_since.filter(|_| self.working)?;
        if self.waits_for_slot || !self.app.pending_requests.is_empty() {
            return None;
        }
        Some(if self.last_turn_failed() && !self.stopped_by_call {
            quiet_since + RETRY_NOTICE
        } else if self.has_background_work() {
            quiet_since + BACKGROUND_GRACE
        } else {
            quiet_since
        })
    }

    pub fn state(&self) -> WorkerState {
        if self.waits_for_slot {
            WorkerState::Queued
        } else if !self.app.pending_requests.is_empty() {
            WorkerState::Blocked
        } else if self.working || self.is_busy() {
            WorkerState::Running
        } else if self.app.open_error.is_some()
            || self.app.turns.last().is_some_and(|t| t.status == "failed")
        {
            WorkerState::Failed
        } else {
            WorkerState::Idle
        }
    }

    /// Whether this executor can still finish and wake the orchestrator on its own (or once the
    /// user answers an approval card), as opposed to waiting for the orchestrator to answer a
    /// question that was already reported to it.
    pub fn can_progress(&self) -> bool {
        if self.for_user || self.stopped_by_call {
            return false;
        }
        match self.state() {
            WorkerState::Queued | WorkerState::Running => true,
            WorkerState::Blocked => self
                .app
                .pending_requests
                .iter()
                .any(|r| !r.is_user_input || !self.reported_requests.contains(&r.id)),
            WorkerState::Idle | WorkerState::Failed => false,
        }
    }

    pub fn total_turns(&self) -> usize {
        self.app.hidden_earlier_turns + self.app.turns.len()
    }

    /// `codex/gpt-6-luna:low`
    pub fn model_label(&self) -> String {
        let app = &self.app;
        let model = app.effective_model_slug();
        let effort = app.effort.as_deref().map(|e| format!(":{e}"));
        if model.is_empty() {
            format!("{}{}", app.osc_app, effort.unwrap_or_default())
        } else {
            format!("{}/{model}{}", app.osc_app, effort.unwrap_or_default())
        }
    }
}

impl Team {
    /// Ends the wait of an executor that somebody wrote to.
    pub fn message_arrived(&mut self, session_id: &str) {
        let Some(id) = self.by_session(session_id).map(|w| w.id.clone()) else {
            return;
        };
        for wait in self.peer_waits.iter_mut().filter(|w| w.from == id) {
            wait.got_message = true;
        }
    }

    /// Lets no call wait any longer.
    pub fn answer_calls_now(&mut self) {
        let now = Instant::now();
        for call in &mut self.calls {
            call.deadline = now;
        }
    }

    pub fn worker(&self, id: &str) -> Option<&Worker> {
        self.workers.iter().find(|w| w.id == id)
    }

    pub fn worker_mut(&mut self, id: &str) -> Option<&mut Worker> {
        self.workers.iter_mut().find(|w| w.id == id)
    }

    pub fn by_session(&self, session_id: &str) -> Option<&Worker> {
        self.workers.iter().find(|w| w.session_id() == session_id)
    }

    pub fn by_session_mut(&mut self, session_id: &str) -> Option<&mut Worker> {
        let mut workers = self.workers.iter_mut();
        workers.find(|w| w.app.session_id == session_id)
    }

    pub fn count(&self, wanted: impl Fn(WorkerState) -> bool) -> usize {
        self.workers.iter().filter(|w| wanted(w.state())).count()
    }

    pub fn has_active(&self) -> bool {
        self.workers.iter().any(|w| w.state().is_active())
    }

    /// Whether the orchestrator is still expected to be woken automatically by executor reports.
    pub fn will_wake(&self) -> bool {
        self.on
            && !self.held
            && (!self.outbox.is_empty() || self.workers.iter().any(Worker::can_progress))
    }

    /// What all executors of the session used so far.
    pub fn spent(&self) -> Spent {
        let mut spent = self.closed;
        spent.executors += self.workers.len();
        for worker in &self.workers {
            spent.add(&worker.app.token_details);
        }
        spent
    }

    /// Whether a new build or a new daemon would get in the way.
    pub fn is_busy(&self) -> bool {
        self.has_active() || !self.calls.is_empty() || !self.outbox.is_empty()
    }

    pub fn new_id(&mut self, wanted: Option<&str>) -> Result<String, String> {
        if let Some(id) = wanted {
            return match self.worker(id) {
                Some(_) => Err(format!(
                    "`{id}` is an open executor. Use `message` to give it more to do, or `workers` to close it."
                )),
                None => Ok(id.to_string()),
            };
        }
        loop {
            self.started += 1;
            let id = format!("exec-{}", self.started);
            if self.worker(&id).is_none() {
                return Ok(id);
            }
        }
    }

    /// Reports of these executors, or all of them.
    pub fn take_reports(&mut self, workers: Option<&[String]>) -> Vec<report::Report> {
        let Some(ids) = workers else {
            return std::mem::take(&mut self.outbox);
        };
        let all = std::mem::take(&mut self.outbox);
        let (taken, kept) = all.into_iter().partition(|r| ids.contains(&r.worker));
        self.outbox = kept;
        taken
    }

    /// Reports that did not reach the orchestrator go first the next time.
    pub fn put_back(&mut self, mut reports: Vec<report::Report>) {
        reports.append(&mut self.outbox);
        self.outbox = reports;
    }

    /// `still running: exec-2 (42s, cargo test)`, or nothing.
    pub fn still_running(&self, among: Option<&[String]>) -> Option<String> {
        let running: Vec<String> = self
            .workers
            .iter()
            .filter(|w| among.is_none_or(|ids| ids.contains(&w.id)) && w.state().is_active())
            .map(report::active_label)
            .collect();
        (!running.is_empty()).then(|| format!("still running: {}", running.join(", ")))
    }
}
