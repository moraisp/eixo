//! What the orchestrator reads about an executor. It is built from the recorded steps, so it costs
//! the executor nothing and does not depend on what the executor claims.

use super::{Worker, WorkerState};
use crate::state::app::{PendingRequest, ToolItemState, TurnState};
use crate::ui::text::plain_tool_label;
use std::time::Duration;

const MAX_LISTED: usize = 12;
const MAX_COMMAND_CHARS: usize = 60;
/// Longest answer of `workers read`, `log` and `diff`.
pub const MAX_ANSWER_CHARS: usize = 12_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub worker: String,
    pub text: String,
    /// Wakes the orchestrator although others still work.
    pub urgent: bool,
}

pub fn duration_label(duration: Duration) -> String {
    let secs = duration.as_secs();
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m{:02}s", secs / 60, secs % 60),
        _ => format!("{}h{:02}m", secs / 3600, secs % 3600 / 60),
    }
}

/// Cuts text to `max` characters. The start says what happened and the end what is left, so what
/// goes is in between.
pub fn capped(text: &str, max: usize) -> String {
    let total = text.chars().count();
    if total <= max {
        return text.to_string();
    }
    let head = max * 3 / 4;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(total - (max - head)).collect();
    format!(
        "{}\n[… {} characters left out, `workers read` has them …]\n{}",
        start.trim_end(),
        total - max,
        end.trim_start()
    )
}

pub fn one_line(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// A command without the shell that Codex runs it in.
pub fn bare_command(command: &str) -> String {
    let inner = command
        .split_once(" -lc ")
        .or_else(|| command.split_once(" -c "))
        .filter(|(shell, _)| shell.ends_with("sh") && !shell.contains(char::is_whitespace))
        .map(|(_, inner)| inner.trim());
    let Some(inner) = inner else {
        return command.to_string();
    };
    unquoted(inner).unwrap_or_else(|| inner.to_string())
}

/// What the shell reads, if all of it is in one pair of quotes. The end may be cut off.
fn unquoted(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let quote = chars.next().filter(|c| matches!(c, '\'' | '"'))?;
    let mut bare = String::with_capacity(text.len());
    while let Some(c) = chars.next() {
        match c {
            c if c == quote => return chars.next().is_none().then_some(bare),
            '\\' if quote == '"' => match chars.next() {
                Some(c @ ('"' | '\\' | '$' | '`')) => bare.push(c),
                Some(c) => bare.extend(['\\', c]),
                None => bare.push('\\'),
            },
            c => bare.push(c),
        }
    }
    Some(bare)
}

/// The last thing an executor said in a turn.
pub fn final_message(turn: &TurnState) -> String {
    let said = turn.visible_assistant_text(true);
    match turn.proposed_plan.as_deref() {
        // Claude ends a turn in plan mode with a plan instead of a message.
        Some(plan) if !said.contains(plan.trim()) => {
            format!("{}\n\n{}", said.trim(), plan.trim()).trim().into()
        }
        _ => said.trim().to_string(),
    }
}

pub fn relative_path(worker: &Worker, path: &str) -> String {
    let inside = std::path::Path::new(path).strip_prefix(&worker.app.cwd);
    inside.map_or_else(|_| path.to_string(), |p| p.to_string_lossy().into_owned())
}

fn is_edit(tool: &ToolItemState) -> bool {
    matches!(tool.action_kind.as_str(), "edit" | "delete") && tool.status != "failed"
}

/// Files that these turns changed, each once.
fn changed_files<'a>(worker: &Worker, turns: impl Iterator<Item = &'a TurnState>) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for tool in turns.flat_map(|t| &t.tools).filter(|t| is_edit(t)) {
        let Some(path) = tool.file_path.as_deref() else {
            continue;
        };
        let path = relative_path(worker, path);
        if !files.contains(&path) {
            files.push(path);
        }
    }
    files
}

/// Every file the executor changed.
pub fn all_changed_files(worker: &Worker) -> Vec<String> {
    changed_files(worker, worker.app.turns.iter())
}

/// Commands with their last result. Reading and searching is left out.
fn command_results<'a>(turns: impl Iterator<Item = &'a TurnState>) -> Vec<String> {
    let mut results: Vec<(String, String)> = Vec::new();
    for tool in turns.flat_map(|t| &t.tools) {
        let Some(command) = tool.command.as_deref() else {
            continue;
        };
        if tool.action_kind != "command" {
            continue;
        }
        let command = one_line(&bare_command(command), MAX_COMMAND_CHARS);
        let result = match (tool.exit_code, tool.status.as_str()) {
            (Some(code), _) => code.to_string(),
            (None, "running") => "in the background".into(),
            (None, "failed") => "failed".into(),
            (None, _) => "?".into(),
        };
        results.retain(|(known, _)| *known != command);
        results.push((command, result));
    }
    let skipped = results.len().saturating_sub(MAX_LISTED);
    let mut lines: Vec<String> = results
        .into_iter()
        .skip(skipped)
        .map(|(command, result)| format!("{command} → {result}"))
        .collect();
    if skipped > 0 {
        lines.insert(0, format!("{skipped} earlier"));
    }
    lines
}

fn context_label(worker: &Worker) -> Option<String> {
    let used = worker.app.used_tokens? as f64;
    let window = worker.app.context_window.filter(|w| *w > 0)? as f64;
    Some(format!(
        "context {:.0}%",
        (used / window * 100.0).min(100.0)
    ))
}

fn header(worker: &Worker, word: &str, took: Option<Duration>) -> String {
    let mut parts = vec![format!("{} {word}", worker.id), worker.model_label()];
    parts.extend(took.map(duration_label));
    parts.extend(context_label(worker));
    format!("[{}]", parts.join(" · "))
}

fn unreported_turns(worker: &Worker) -> &[TurnState] {
    let first = worker
        .reported_turns
        .saturating_sub(worker.app.hidden_earlier_turns);
    &worker.app.turns[first.min(worker.app.turns.len())..]
}

pub fn listed(files: &[String]) -> String {
    let more = files.len().saturating_sub(MAX_LISTED);
    let mut list = files[..files.len().min(MAX_LISTED)].join(", ");
    if more > 0 {
        list.push_str(&format!(", {more} more"));
    }
    list
}

/// Files the executor changed since its last report.
pub fn new_edits(worker: &Worker) -> Vec<String> {
    changed_files(worker, unreported_turns(worker).iter())
}

/// Says which files other executors edited while this one did. With a worktree, merging finds that.
pub fn clash_note(workers: &[Worker], at: usize) -> Option<String> {
    let worker = &workers[at];
    let edits = new_edits(worker);
    if worker.worktree.is_some() || edits.is_empty() {
        return None;
    }
    let mut clashes = Vec::new();
    for (i, other) in workers.iter().enumerate() {
        if i == at || other.worktree.is_some() {
            continue;
        }
        let mut theirs = Vec::new();
        if other.working {
            theirs = new_edits(other);
        }
        if let Some((ended, files)) = &other.last_edits {
            if *ended >= worker.working_since {
                theirs.extend_from_slice(files);
            }
        }
        let mut both: Vec<&str> = edits.iter().map(String::as_str).collect();
        both.retain(|file| theirs.iter().any(|f| f == file));
        if !both.is_empty() {
            both.truncate(MAX_LISTED);
            clashes.push(format!("{} edited {} too", other.id, both.join(", ")));
        }
    }
    let clashes = (!clashes.is_empty()).then(|| clashes.join("; "))?;
    Some(format!(
        "{clashes}, at the same time: check that both changes are there"
    ))
}

/// What the executor did since its last report.
pub fn of_work(worker: &Worker, max_chars: usize) -> Report {
    let app = &worker.app;
    let turns = unreported_turns(worker);
    let end = worker.quiet_since.unwrap_or_else(std::time::Instant::now);
    let took = end.saturating_duration_since(worker.working_since);
    let status = turns.last().map_or("completed", |t| t.status.as_str());
    let error = app
        .open_error
        .clone()
        .or_else(|| turns.last().and_then(|t| t.error.clone()));
    let failed = app.open_error.is_some() || status == "failed";
    let word = match status {
        _ if failed => "failed",
        "completed" => "done",
        _ => "stopped",
    };
    let mut text = header(worker, word, Some(took));
    let messages: Vec<String> = turns
        .iter()
        .map(final_message)
        .filter(|m| !m.is_empty())
        .collect();
    let mut add = |line: String| {
        text.push('\n');
        text.push_str(&line);
    };
    if let Some(error) = error {
        add(format!("error: {}", one_line(&error, 400)));
    }
    if !messages.is_empty() {
        add(capped(&messages.join("\n\n"), max_chars));
    } else if !failed {
        add("(no message)".into());
    }
    if let Some(note) = &worker.note {
        add(format!("note: {note}"));
    }
    let files = changed_files(worker, turns.iter());
    if !files.is_empty() {
        let list = listed(&files);
        // Changes made by a command are not in the list, so it does not claim to be all of them.
        let label = if worker.read_only {
            "edited despite read access"
        } else {
            "edited"
        };
        add(format!("{label}: {list}"));
    }
    let commands = command_results(turns.iter());
    if !commands.is_empty() {
        add(format!("commands: {}", commands.join(", ")));
    }
    let background: Vec<String> = app
        .background_tasks
        .iter()
        .map(|t| one_line(&t.label, MAX_COMMAND_CHARS))
        .collect();
    if !background.is_empty() {
        add(format!("in the background: {}", background.join(", ")));
    }
    Report {
        worker: worker.id.clone(),
        text,
        urgent: failed || worker.wake_each,
    }
}

/// The note of a report on work that the user changed.
pub fn user_note(text: &str) -> String {
    format!("the user steered it directly: {}", one_line(text, 300))
}

/// The note about something that an executor was not allowed to do. Harnesses tell it all kinds of
/// reasons.
pub fn refusal_note(request: &PendingRequest, by_user: bool) -> String {
    let what = one_line(&request.prompt, 120);
    let what = if what.is_empty() {
        one_line(&request.title, 120)
    } else {
        what
    };
    let mut note = match by_user {
        true => format!("the user denied it: {what}"),
        false => format!("denied, as nobody can approve it here: {what}"),
    };
    if !request.feedback.trim().is_empty() {
        note.push_str(&format!(" (\"{}\")", one_line(&request.feedback, 200)));
    }
    note
}

/// A question that the executor asked with the tool of its harness.
pub fn of_question(worker: &Worker, request: &PendingRequest) -> Report {
    let mut text = header(worker, "asks", None);
    for question in &request.questions {
        text.push_str(&format!("\n{}: {}", question.id, question.question.trim()));
        for option in &question.options {
            text.push_str(&format!("\n- {}", option.label));
            if option.value != option.label {
                text.push_str(&format!(" ({})", option.value));
            }
            if !option.description.is_empty() {
                text.push_str(&format!(": {}", one_line(&option.description, 200)));
            }
        }
        if question.multi_select {
            text.push_str("\nSeveral may be chosen.");
        }
    }
    if request.questions.is_empty() {
        text.push_str(&format!("\n{}", request.prompt.trim()));
    }
    text.push_str("\nIt waits for `message` with mode answer.");
    Report {
        worker: worker.id.clone(),
        text,
        urgent: true,
    }
}

/// The answer to a question in the middle of its work.
pub fn of_answer(worker: &Worker, answer: &str, max_chars: usize) -> Report {
    Report {
        worker: worker.id.clone(),
        text: format!(
            "{}\n{}",
            header(worker, "answers", None),
            capped(answer.trim(), max_chars)
        ),
        urgent: true,
    }
}

fn what_it_does(tool: &ToolItemState) -> String {
    let command = tool.command.as_deref().map(bare_command);
    command.unwrap_or_else(|| plain_tool_label(&tool.label).to_string())
}

/// What an executor is doing now, in a few words.
pub fn activity(worker: &Worker) -> String {
    let app = &worker.app;
    match worker.state() {
        WorkerState::Queued => "waits for a free place".into(),
        WorkerState::Blocked => match app.pending_requests.first() {
            Some(request) if request.is_user_input => "waits for your answer".into(),
            _ => "waits for the user's approval".into(),
        },
        WorkerState::Running => {
            let mut steps = app
                .turns
                .last()
                .into_iter()
                .flat_map(|t| t.tools.iter().rev());
            let step = steps.find(|t| t.status == "running");
            match step {
                Some(tool) => one_line(&what_it_does(tool), 48),
                None if app.is_running => app.effective_activity().label().to_lowercase(),
                None if worker.has_background_work() => "background command".into(),
                None => "starting".into(),
            }
        }
        WorkerState::Idle | WorkerState::Failed => String::new(),
    }
}

/// `exec-2 (42s, cargo test)`
pub fn active_label(worker: &Worker) -> String {
    let since = duration_label(worker.working_since.elapsed());
    format!("{} ({since}, {})", worker.id, activity(worker))
}

fn state_word(state: WorkerState) -> &'static str {
    match state {
        WorkerState::Queued => "queued",
        WorkerState::Running => "running",
        WorkerState::Blocked => "blocked",
        WorkerState::Idle => "idle",
        WorkerState::Failed => "failed",
    }
}

/// The first sentence of a task: enough to know what it is about, and nothing to follow.
pub fn gist(task: &str) -> String {
    let line = one_line(task, 120);
    let end = line.find(". ").unwrap_or(line.len());
    one_line(line[..end].trim_end_matches('.'), 90)
}

/// The note in the report of an executor that another one wrote to.
pub fn peer_note(from: &str, text: &str) -> String {
    format!("{from} wrote to it: “{}”", one_line(text, 160))
}

/// What another executor gets to see: the task, what goes on, and what was changed and tried.
pub fn for_peer(worker: &Worker, max_said: usize) -> String {
    let state = worker.state();
    let mut head = format!("[{} {}", worker.id, state_word(state));
    if state.is_active() {
        head.push_str(" · ");
        head.push_str(&duration_label(worker.working_since.elapsed()));
    }
    let mut lines = vec![format!("{head}] {}", gist(&worker.task))];
    if worker.worktree.is_some() {
        lines.push("works in its own copy of the files".into());
    }
    match state {
        WorkerState::Running => lines.push(format!("now: {}", activity(worker))),
        WorkerState::Blocked => lines.push("now: waits for an approval or an answer".into()),
        _ => {}
    }
    let mut turns = unreported_turns(worker);
    if turns.is_empty() {
        turns = &worker.app.turns[worker.app.turns.len().saturating_sub(1)..];
    }
    let files = changed_files(worker, turns.iter());
    if !files.is_empty() {
        lines.push(format!("edited: {}", listed(&files)));
    }
    let commands = command_results(turns.iter());
    if !commands.is_empty() {
        lines.push(format!("commands: {}", commands.join(", ")));
    }
    let messages = turns.iter().rev().map(final_message);
    if let Some(said) = messages.into_iter().find(|m| !m.is_empty()) {
        lines.push(format!("said: {}", one_line(&said, max_said)));
    }
    lines.join("\n")
}

/// A line of `workers list`.
pub fn list_line(worker: &Worker) -> String {
    let state = worker.state();
    let word = state_word(state);
    let since = state.is_active().then(|| worker.working_since.elapsed());
    let mut line = header(worker, word, since);
    let activity = activity(worker);
    let detail = if activity.is_empty() {
        one_line(&worker.task, 80)
    } else {
        activity
    };
    line.push_str(&format!(" {detail}"));
    if worker.worktree.is_some() {
        line.push_str(" (own worktree)");
    }
    line
}

/// The last message in full, from `offset`.
pub fn read(worker: &Worker, offset: usize) -> String {
    let message = worker
        .app
        .turns
        .iter()
        .rev()
        .map(final_message)
        .find(|m| !m.is_empty());
    match message {
        Some(message) => page(&message, offset),
        None => format!("{} has not said anything yet.", worker.id),
    }
}

/// The steps of the last turn, one per line.
pub fn log(worker: &Worker, offset: usize) -> String {
    let Some(turn) = worker.app.turns.last() else {
        return format!("{} has not started yet.", worker.id);
    };
    let lines: Vec<String> = turn
        .tools
        .iter()
        .map(|tool| {
            let what = what_it_does(tool);
            let result = match (tool.exit_code, tool.status.as_str()) {
                (Some(code), _) => format!(" → {code}"),
                (None, "completed") => String::new(),
                (None, status) => format!(" → {status}"),
            };
            format!("{}: {}{result}", tool.action_kind, one_line(&what, 160))
        })
        .collect();
    let mut text = lines.join("\n");
    let said = turn.assistant_items.last().map(|(_, said)| said.trim());
    if let Some(said) = said.filter(|s| !s.is_empty()) {
        text.push_str(&format!("\nsaid last: {}", one_line(said, 400)));
    }
    if text.is_empty() {
        return format!("{} has no steps yet.", worker.id);
    }
    page(&text, offset)
}

/// The part of a long text from `offset`, with where to go on.
pub fn page(text: &str, offset: usize) -> String {
    let total = text.chars().count();
    if offset >= total && offset > 0 {
        return format!("The text ends at {total}.");
    }
    let part: String = text.chars().skip(offset).take(MAX_ANSWER_CHARS).collect();
    let end = offset + part.chars().count();
    if end < total {
        format!("{part}\n[{end} of {total} characters; go on with offset {end}]")
    } else {
        part
    }
}

pub fn join(reports: &[Report]) -> String {
    let texts: Vec<&str> = reports.iter().map(|r| r.text.as_str()).collect();
    texts.join("\n\n")
}

/// The first line of every report in a prompt, without its brackets.
pub fn heads(reports: &str) -> Vec<&str> {
    let text = |line| str::strip_suffix(str::strip_prefix(line, '[')?, ']');
    let heads = reports.lines().filter_map(text);
    heads.filter(|head| head.contains(" · ")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_shown_without_their_shell() {
        for (command, bare) in [
            ("/usr/bin/bash -lc 'python x.py'", "python x.py"),
            ("/bin/zsh -lc \"echo 'a'\"", "echo 'a'"),
            ("bash -lc ls", "ls"),
            ("cargo test -c 'x'", "cargo test -c 'x'"),
            ("bash -lc 'a'\"'\"'b'", "'a'\"'\"'b'"),
            (
                r#"/bin/bash -lc "echo \"$A\" \$B \n""#,
                r#"echo "$A" $B \n"#,
            ),
            ("/bin/bash -lc \"sed -n '1,9p' a.py", "sed -n '1,9p' a.py"),
        ] {
            assert_eq!(bare_command(command), bare);
        }
    }
}
