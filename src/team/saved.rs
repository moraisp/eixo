//! The file that lists the executors of a session, so that they survive a restart.

use super::{Spent, Team, Worker};
use crate::state::app::{AppState, TokenUsageDetails};
use crate::state::{files, history};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SavedTeam {
    pub on: bool,
    #[serde(default)]
    pub started: usize,
    #[serde(default)]
    pub closed: Spent,
    #[serde(default)]
    pub workers: Vec<SavedWorker>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SavedWorker {
    pub id: String,
    pub session_id: String,
    pub task: String,
    pub driver: String,
    pub cwd: String,
    pub model: String,
    pub effort: Option<String>,
    pub speed: Option<String>,
    pub acp_agent_id: Option<String>,
    pub native_thread_id: Option<String>,
    pub read_only: bool,
    pub worktree: Option<PathBuf>,
    pub reported_turns: usize,
    pub used_tokens: Option<u64>,
    pub context_window: Option<u64>,
    #[serde(default)]
    pub usage: TokenUsageDetails,
}

impl SavedWorker {
    fn of(worker: &Worker) -> Self {
        let app = &worker.app;
        Self {
            id: worker.id.clone(),
            session_id: app.session_id.clone(),
            task: worker.task.clone(),
            driver: app.driver.clone(),
            cwd: app.cwd.clone(),
            model: app.model.clone(),
            effort: app.effort.clone(),
            speed: app.speed.clone(),
            acp_agent_id: app.acp_agent_id.clone(),
            native_thread_id: app.native_thread_id.clone(),
            read_only: worker.read_only,
            worktree: worker.worktree.clone(),
            reported_turns: worker.reported_turns,
            used_tokens: app.used_tokens,
            context_window: app.context_window,
            usage: app.token_details.clone(),
        }
    }

    pub fn apply_to(&self, app: &mut AppState) {
        app.title = format!("{} · {}", self.id, self.task);
        app.cwd = self.cwd.clone();
        app.model = self.model.clone();
        app.effort = self.effort.clone();
        app.speed = self.speed.clone();
        app.acp_agent_id = self.acp_agent_id.clone();
        app.native_thread_id = self.native_thread_id.clone();
        app.used_tokens = self.used_tokens;
        app.context_window = self.context_window;
        app.token_details = self.usage.clone();
    }
}

fn team_file(session_id: &str) -> PathBuf {
    history::sessions_dir().join(format!("{session_id}.team.json"))
}

pub fn load(session_id: &str) -> Option<SavedTeam> {
    let content = files::read_if_exists(&team_file(session_id)).ok()??;
    serde_json::from_slice(&content).ok()
}

/// Writes the team if something changed that a restart needs. A session that never had a team
/// gets no file.
pub fn save(session_id: &str, team: &mut Team) -> Result<(), String> {
    if !team.on && team.saved.is_empty() {
        return Ok(());
    }
    // While an executor works, its tokens change all the time. They are saved when it reports.
    let state: Vec<String> = team
        .workers
        .iter()
        .map(|w| {
            let thread = w.app.native_thread_id.as_deref().unwrap_or_default();
            format!("{}{thread}{}", w.id, w.reported_turns)
        })
        .collect();
    let state = format!("{session_id}{}{}", team.on, state.join(","));
    if state == team.saved {
        return Ok(());
    }
    let content = SavedTeam {
        on: team.on,
        started: team.started,
        closed: team.closed,
        workers: team.workers.iter().map(SavedWorker::of).collect(),
    };
    let content = serde_json::to_vec_pretty(&content).map_err(|e| e.to_string())?;
    let path = team_file(session_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    files::write_atomic(&path, &content)?;
    team.saved = state;
    Ok(())
}
