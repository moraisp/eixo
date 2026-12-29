//! Executors that work next to each other. With their one tool, `peers`, they see what the others
//! do, write to them and wait for them. The orchestrator pays nothing for it, and reads in the
//! reports who wrote to whom.

use super::workers::{answer_call, give_work, label_calls};
use super::*;
use crate::team::report;
use crate::team::tools::{describe_call, PeersCall};
use crate::team::{PeerWait, Team, Worker};

const SAID_WHEN_LOOKING: usize = 240;
const SAID_WHEN_WAITING: usize = 1200;

/// Handles a call of an executor's tool.
pub(super) fn on_peers_call(
    call: &Value,
    session_id: &str,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &Tx,
) {
    let text = |key: &str| call.get(key).and_then(Value::as_str).unwrap_or_default();
    let args = call.get("arguments").cloned().unwrap_or(Value::Null);
    let Some(worker) = app.team.by_session_mut(session_id) else {
        return;
    };
    let from = worker.id.clone();
    let label = sanitize_terminal_text(&describe_call(text("name"), &args));
    worker.labels.push((text("name").to_string(), label));
    label_calls(&mut worker.labels, &mut worker.app);
    let result = PeersCall::parse(&args).and_then(|call| match call {
        PeersCall::Look => Ok(Some(look(&mut app.team, &from))),
        PeersCall::Tell { to, text } => tell(app, &from, &to, text, client).map(Some),
        PeersCall::Wait { to } => wait(app, &from, &to, text("callId")),
    });
    let (text, is_error) = match result {
        Ok(Some(text)) => (text, false),
        Ok(None) => return,
        Err(problem) => (problem, true),
    };
    let call_id = call.get("callId").and_then(Value::as_str);
    let call_id = call_id.unwrap_or_default();
    answer_call(client, tx, session_id, call_id, &text, is_error, Vec::new());
}

const LOOK_POLL_NUDGE_AT: usize = 3;

fn look(team: &mut Team, from: &str) -> String {
    let any_active = team
        .workers
        .iter()
        .any(|w| w.id != from && w.state().is_active());
    let entries: Vec<String> = team
        .workers
        .iter()
        .filter(|w| w.id != from)
        .map(|w| report::for_peer(w, SAID_WHEN_LOOKING))
        .collect();
    if entries.is_empty() {
        return "No other executor is open.".into();
    }
    let looked = team.worker_mut(from).map_or(0, |w| {
        w.looked += 1;
        w.looked
    });
    let mut text = entries.join("\n\n");
    if any_active && looked >= LOOK_POLL_NUDGE_AT {
        text.push_str("\n\nTip: use `peers` wait instead of polling with `look`.");
    }
    text
}

/// The executor that `from` means, which has to be another one.
fn peer<'a>(team: &'a mut Team, from: &str, to: &str) -> Result<&'a mut Worker, String> {
    let others: Vec<String> = team
        .workers
        .iter()
        .filter(|w| w.id != from)
        .map(|w| w.id.clone())
        .collect();
    if !others.iter().any(|id| id == to) {
        return Err(match others.is_empty() {
            true => "No other executor is open.".into(),
            false => format!("`to` is one of: {}.", others.join(", ")),
        });
    }
    team.worker_mut(to).ok_or_else(|| "It is closed.".into())
}

fn tell(
    app: &mut AppState,
    from: &str,
    to: &str,
    text: String,
    client: &BridgeClient,
) -> Result<String, String> {
    let max = app.settings.team_peer_messages;
    let told = app.team.worker(from).map_or(0, |w| w.told);
    if told >= max {
        return Err(format!(
            "You have sent {told} messages, the most for one task. Finish, and say in your last message what is open."
        ));
    }
    let max_turns = app.settings.team_headless_max_turns;
    let without_user = app.team.without_user;
    let worker = peer(&mut app.team, from, to)?;
    let was_active = worker.state().is_active();
    let too_many_turns = without_user && worker.total_turns() >= max_turns;
    // Whoever stopped it does not want it to go on because of this.
    if !worker.app.is_running && (worker.last_turn_failed() || too_many_turns) {
        return Err(format!(
            "{to} was stopped or failed, so it takes no messages. Say in your last message what you need from it."
        ));
    }
    let note = report::peer_note(from, &text);
    let message = format!(
        "Message from {from}, another executor, not from your orchestrator:\n{text}\n\n\
         Answer with `peers` tell only if it needs something from you: no thanks, no confirmations."
    );
    if worker.app.is_running {
        let prompt = QueuedPrompt::new(message, Vec::new());
        steer_queued_prompt(prompt, &mut worker.app, client, &worker.tx);
    } else {
        give_work(app, to, message);
    }
    if let Some(worker) = app.team.worker_mut(to) {
        worker.for_user = false;
        worker.add_note(note);
    }
    if let Some(sender) = app.team.worker_mut(from) {
        sender.told += 1;
    }
    Ok(if was_active {
        format!("Sent. {to} reads it between two steps. An answer comes as a message.")
    } else {
        format!("Sent. {to} was done and starts on it now.")
    })
}

/// None if the answer comes later.
fn wait(app: &mut AppState, from: &str, to: &str, call_id: &str) -> Result<Option<String>, String> {
    let worker = peer(&mut app.team, from, to)?;
    if !worker.state().is_active() {
        return Ok(Some(report::for_peer(worker, SAID_WHEN_WAITING)));
    }
    let waits = &app.team.peer_waits;
    if waits.iter().any(|w| w.from == to && w.to == from) {
        return Err(format!(
            "{to} waits for you. Tell it what it needs, or go on with your task."
        ));
    }
    let secs = match app.settings.team_inline_wait_secs {
        0 => crate::state::settings::DEFAULT_TEAM_INLINE_WAIT_SECS,
        secs => secs,
    };
    app.team.peer_waits.push(PeerWait {
        call_id: call_id.to_string(),
        from: from.to_string(),
        to: to.to_string(),
        deadline: Instant::now() + Duration::from_secs(secs as u64),
        got_message: false,
    });
    Ok(None)
}

/// Answers executors whose wait is over.
pub(super) fn answer_waits(app: &mut AppState, client: &BridgeClient, tx: &Tx, now: Instant) {
    for wait in std::mem::take(&mut app.team.peer_waits) {
        let is_active = |id: &str| app.team.worker(id).is_some_and(|w| w.state().is_active());
        let Some(from) = app.team.worker(&wait.from) else {
            continue;
        };
        let at_work = is_active(&wait.to);
        if at_work && is_active(&wait.from) && !wait.got_message && now < wait.deadline {
            app.team.peer_waits.push(wait);
            continue;
        }
        let entry = app.team.worker(&wait.to);
        let mut text = entry.map_or_else(
            || format!("{} is closed.", wait.to),
            |w| report::for_peer(w, SAID_WHEN_WAITING),
        );
        if wait.got_message {
            text = "You got a message. It follows.".into();
        } else if at_work {
            text.push_str(
                "\n\nIt is still at work. Go on with something else, or `wait` again if you cannot.",
            );
        }
        let session_id = from.session_id();
        answer_call(
            client,
            tx,
            session_id,
            &wait.call_id,
            &text,
            false,
            Vec::new(),
        );
    }
}

/// Tells new executors who else is at work in the same folder.
pub(super) fn introduce(app: &mut AppState, new: &[String]) {
    if app.settings.team_peer_messages == 0 {
        return;
    }
    let shares = |w: &Worker| w.worktree.is_none() && (w.waits_for_slot || w.state().is_active());
    let at_work: Vec<(String, String)> = app
        .team
        .workers
        .iter()
        .filter(|w| shares(w) && !w.read_only)
        .map(|w| (w.id.clone(), report::gist(&w.task)))
        .collect();
    let workers = app.team.workers.iter_mut();
    for worker in workers.filter(|w| new.contains(&w.id) && shares(w)) {
        let others: Vec<String> = at_work
            .iter()
            .filter(|(id, _)| *id != worker.id)
            .map(|(id, task)| format!("{id} works on “{task}”."))
            .collect();
        let prompt = worker.app.queued_prompts.last_mut();
        if let Some(prompt) = prompt.filter(|_| !others.is_empty()) {
            // At the end, or with more than its gist, models take it for a part of their own task.
            let others = others.join("\n");
            let intro = format!(
                "<others_at_work>\nYou are {}. {others}\nThat is not your task: leave it to them.\n</others_at_work>\n\n",
                worker.id
            );
            prompt.text.insert_str(0, &intro);
        }
    }
}

/// What an executor should know about the others after this step: a command that failed, perhaps
/// because of them, or an edit of a file they work on. Small models do not look by themselves.
pub(super) fn hint_for(ev: &BridgeEvent, session_id: &str, app: &mut AppState) -> Option<String> {
    if ev.event != "tool.updated" || app.settings.team_peer_messages == 0 {
        return None;
    }
    let step = ev.payload.get("summary")?;
    let text = |key: &str| step.get(key).and_then(Value::as_str);
    let failed = step["looksFailed"] == true;
    let edited = (text("actionKind") == Some("edit") && text("status") == Some("completed"))
        .then(|| text("filePath"))
        .flatten();
    if !failed && edited.is_none() {
        return None;
    }
    let me = app.team.by_session(session_id)?;
    if me.worktree.is_some() {
        return None;
    }
    let edited = edited.map(|path| report::relative_path(me, path));
    let mut hints = Vec::new();
    let mut keys = Vec::new();
    let shares = |w: &&Worker| w.id != me.id && w.worktree.is_none() && !w.read_only;
    for other in app.team.workers.iter().filter(shares) {
        let at_work = other.state().is_active();
        let mut files = report::new_edits(other);
        if let Some((_, late)) = (other.last_edits.as_ref()).filter(|(t, _)| *t >= me.working_since)
        {
            files.extend(
                late.iter()
                    .filter(|f| !files.contains(f))
                    .cloned()
                    .collect::<Vec<_>>(),
            );
        }
        let (id, task) = (&other.id, report::gist(&other.task));
        let shared = edited.as_ref().filter(|file| files.contains(file));
        let key = format!("{}:{id}", if failed { "failed" } else { "edited" });
        if me.hinted.contains(&key) {
            continue;
        }
        let did = match files.is_empty() {
            true => String::new(),
            false => format!(", and has edited {}", report::listed(&files)),
        };
        if failed && at_work {
            hints.push(format!(
                "that command failed while {id} is still at work here{did}. If the failure is part of your own task, go on with it and do not wait. Only if it comes from the unfinished work of {id} (“{task}”), do not fix it or work around it: `peers` wait for {id}, then run the command again."
            ));
        } else if failed && !files.is_empty() {
            hints.push(format!(
                "that command failed, and {id} edited {} while you worked. It works on “{task}”. If its change broke this, `peers` tell it instead of fixing it yourself.",
                report::listed(&files)
            ));
        } else if let Some(file) = shared {
            hints.push(format!(
                "{id} has edited {file} too since you started. It works on “{task}”. Keep its changes, and `peers` tell it if yours get in its way."
            ));
        } else {
            continue;
        }
        keys.push(key);
    }
    if hints.is_empty() {
        return None;
    }
    app.team.by_session_mut(session_id)?.hinted.extend(keys);
    Some(format!("Note from eixo: {}", hints.join("\n")))
}
