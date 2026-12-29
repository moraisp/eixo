//! A team with a scripted daemon: what the orchestrator's tool calls do, and what it hears.

use super::flow_tests::{running, session, Pane, Request};
use super::*;
use crate::team::saved::load;
use crate::team::WorkerState;

const NONE: KeyModifiers = KeyModifiers::NONE;

/// Another session, or the main one, in the daemon.
fn session_of(params: &Value) -> Value {
    let mut info = session(params["sessionId"].as_str().unwrap());
    info["interactionMode"] = params["interactionMode"].clone();
    info["runtimeMode"] = params["runtimeMode"].clone();
    if params["driver"] == "codex" {
        info["driver"] = "codex".into();
        info["oscApp"] = "codex".into();
        info["model"] = "gpt-6-luna".into();
    }
    info
}

impl Pane {
    /// A terminal whose session leads a team, with a turn under way.
    async fn leading(name: &str) -> Self {
        let mut pane = Self::ready(name).await;
        pane.daemon.called();
        pane.daemon.kept = Some(Vec::new());
        pane.enter("/team on");
        let set = pane.expect("session.setClientTools").await;
        assert_eq!(set.params["clientTools"].as_array().unwrap().len(), 3);
        assert!(set.params["instructions"].is_string());
        pane.daemon
            .reply(set.id, json!({ "ok": true, "applied": true }));
        pane.enter("go");
        let turn = pane.expect("turn.start").await;
        pane.daemon.reply(turn.id, json!({ "ok": true }));
        pane.settle().await;
        pane
    }

    /// The next call of `method` once the terminal has handled what came in.
    async fn expect(&mut self, method: &str) -> Request {
        for _ in 0..30 {
            self.settle().await;
            if self.daemon.has(method) {
                break;
            }
        }
        self.daemon.expect(method).await
    }

    fn main_id(&self) -> String {
        self.ui.app.session_id.clone()
    }

    fn call(&self, id: &str, name: &str, arguments: Value) {
        let call = json!({ "callId": id, "name": name, "arguments": arguments });
        self.daemon.event(&self.main_id(), "client_tool.call", call);
    }

    /// The text of the next answer to a tool call. Panics if it is an error or not for `id`.
    async fn answer(&mut self, id: &str) -> String {
        let answer = self.expect("client_tool.result").await;
        assert_eq!(answer.params["callId"], id);
        assert_eq!(answer.params["isError"], false, "{}", answer.params["text"]);
        self.daemon.reply(answer.id, json!({ "ok": true }));
        answer.params["text"].as_str().unwrap().to_string()
    }

    async fn refusal(&mut self, id: &str) -> String {
        let answer = self.expect("client_tool.result").await;
        assert_eq!(answer.params["callId"], id);
        assert_eq!(answer.params["isError"], true);
        self.daemon.reply(answer.id, json!({ "ok": true }));
        answer.params["text"].as_str().unwrap().to_string()
    }

    /// Lets the next executor open its session and start. Returns its session and its prompt.
    async fn start_worker(&mut self) -> (String, String) {
        let create = self.expect("session.create").await;
        self.daemon.reply(create.id, session_of(&create.params));
        self.settle().await;
        let turn = self.expect("turn.start").await;
        self.daemon.reply(turn.id, json!({ "ok": true }));
        self.settle().await;
        assert_eq!(turn.params["sessionId"], create.params["sessionId"]);
        let text = |v: &Value| v.as_str().unwrap().to_string();
        (text(&turn.params["sessionId"]), text(&turn.params["text"]))
    }

    /// The harness of a session says something and ends its turn.
    fn finish(&self, session_id: &str, said: &str) {
        let message = json!({ "itemId": "a", "text": said });
        self.daemon
            .event(session_id, "assistant.completed", message);
        self.end_turn(session_id, "completed");
    }

    fn end_turn(&self, session_id: &str, status: &str) {
        let native = format!("native-{session_id}");
        let done = json!({ "status": status, "nativeThreadId": native, "pendingBackgroundTasks": 0, "backgroundTasks": [] });
        self.daemon.event(session_id, "turn.completed", done);
    }

    fn state_of(&self, id: &str) -> WorkerState {
        self.ui.app.team.worker(id).unwrap().state()
    }
}

#[tokio::test]
async fn delegated_tasks_come_back_as_the_result_of_the_call() {
    let mut pane = Pane::leading("team-delegate").await;
    pane.ui.app.settings.team_executor = Some(TeamExecutor {
        driver: "codex".into(),
        model: Some("gpt-6-luna".into()),
        effort: Some("low".into()),
    });
    pane.call(
        "c1",
        "delegate",
        json!({ "context": "Rust repo.", "tasks": [
            { "id": "parser", "task": "Fix the parser" },
            { "task": "Find the callers", "access": "read" },
        ] }),
    );
    pane.settle().await;

    let create = pane.expect("session.create").await;
    let params = &create.params;
    assert_eq!(params["driver"], "codex");
    assert_eq!(params["model"], "gpt-6-luna");
    assert_eq!(params["effort"], "low");
    assert_eq!(params["parentSessionId"], pane.main_id());
    assert_eq!(params["headless"], true);
    assert_eq!(params["titleLocked"], true);
    assert_eq!(params["runtimeMode"], "full-access");
    assert_eq!(params["interactionMode"], "default");
    assert_eq!(params["inheritSkills"], false);
    let tools = params["clientTools"].as_array().unwrap();
    assert_eq!(tools.len(), 1, "executors do not lead");
    assert_eq!(tools[0]["name"], "peers");
    let parser = params["sessionId"].as_str().unwrap().to_string();
    let second = pane.expect("session.create").await;
    // One that only reads gets no tools that edit, if its harness can leave them out.
    assert_eq!(params["toolset"], "core");
    assert_eq!(second.params["toolset"], "read");
    let reader = second.params["sessionId"].as_str().unwrap().to_string();
    pane.daemon.reply(create.id, session_of(params));
    pane.daemon.reply(second.id, session_of(&second.params));
    pane.settle().await;
    for _ in 0..2 {
        let turn = pane.expect("turn.start").await;
        let text = turn.params["text"].as_str().unwrap();
        assert!(text.contains("Rust repo.\n\n"), "{text}");
        pane.daemon.reply(turn.id, json!({ "ok": true }));
    }
    pane.settle().await;
    assert_eq!(pane.state_of("parser"), WorkerState::Running);

    pane.finish(&parser, "Fixed it.");
    pane.settle().await;
    assert_eq!(pane.state_of("parser"), WorkerState::Idle);
    assert!(pane.daemon.called().is_empty(), "it waits for the other");
    pane.finish(&reader, "Three callers.");
    let answer = pane.answer("c1").await;
    assert!(
        answer.contains("[parser done · codex/gpt-6-luna"),
        "{answer}"
    );
    assert!(answer.contains("Fixed it."), "{answer}");
    assert!(answer.contains("[exec-1 done"), "{answer}");
    assert!(answer.contains("Three callers."), "{answer}");
    assert!(!answer.contains("still running"), "{answer}");

    // They were told already, so the end of the turn wakes nobody.
    let main = pane.main_id();
    pane.finish(&main, "All done.");
    pane.settle().await;
    assert_eq!(pane.prompts(), ["go"]);
}

#[tokio::test]
async fn a_file_that_two_executors_edited_at_once_is_reported() {
    let mut pane = Pane::leading("team-clash").await;
    let tasks = json!({ "tasks": [{ "task": "A" }, { "task": "B" }] });
    pane.call("c1", "delegate", tasks);
    pane.settle().await;
    let (first, _) = pane.start_worker().await;
    let (second, _) = pane.start_worker().await;
    let edit = |pane: &Pane, session: &str, path: &str| {
        let edited = json!({ "summary": { "id": path, "itemType": "file_change", "label": "Edit",
            "actionKind": "edit", "status": "completed", "filePath": path } });
        pane.daemon.event(session, "tool.updated", edited);
    };
    edit(&pane, &first, "src/a.rs");
    edit(&pane, &first, "src/both.rs");
    pane.finish(&first, "A is done.");
    pane.settle().await;
    edit(&pane, &second, "src/both.rs");
    pane.finish(&second, "B is done.");
    let answer = pane.answer("c1").await;
    let note = "note: exec-1 edited src/both.rs too, at the same time";
    assert_eq!(answer.matches(note).count(), 1, "{answer}");

    // One after the other is no clash.
    let args = json!({ "to": "exec-1", "mode": "send", "text": "Again" });
    pane.call("c2", "message", args);
    let turn = pane.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    pane.settle().await;
    edit(&pane, &first, "src/both.rs");
    pane.finish(&first, "Again done.");
    let answer = pane.answer("c2").await;
    assert!(answer.contains("Again done."), "{answer}");
    assert!(!answer.contains("note:"), "{answer}");
}

impl Pane {
    /// Two executors at work, and the call that started them still open.
    async fn with_two(name: &str) -> (Self, String, String) {
        let mut pane = Self::leading(name).await;
        let tasks = json!({ "tasks": [{ "task": "Fix the parser" }, { "task": "Run the tests" }] });
        pane.call("c1", "delegate", tasks);
        pane.settle().await;
        let (first, _) = pane.start_worker().await;
        let (second, _) = pane.start_worker().await;
        (pane, first, second)
    }

    /// An executor uses its tool.
    fn peers(&self, session_id: &str, id: &str, arguments: Value) {
        let call = json!({ "callId": id, "name": "peers", "arguments": arguments });
        self.daemon.event(session_id, "client_tool.call", call);
    }

    fn step(&self, session_id: &str, summary: Value) {
        let step = json!({ "summary": summary });
        self.daemon.event(session_id, "tool.updated", step);
    }
}

#[tokio::test]
async fn executors_see_what_the_others_do() {
    let (mut pane, first, second) = Pane::with_two("team-peers-look").await;
    pane.step(
        &first,
        json!({ "id": "e", "itemType": "file_change", "label": "Edit", "actionKind": "edit",
            "status": "completed", "filePath": "src/parser.rs" }),
    );
    pane.step(
        &first,
        json!({ "id": "t", "itemType": "command_execution", "label": "Ran cargo test",
            "actionKind": "command", "status": "completed", "command": "cargo test", "exitCode": 101 }),
    );
    let said = json!({ "itemId": "s", "text": "The parser is half done." });
    pane.daemon.event(&first, "assistant.completed", said);
    pane.peers(&second, "p1", json!({ "action": "look" }));
    let seen = pane.answer("p1").await;
    assert!(seen.starts_with("[exec-1 running · "), "{seen}");
    assert!(seen.contains("] Fix the parser\n"), "{seen}");
    assert!(seen.contains("edited: src/parser.rs\n"), "{seen}");
    assert!(seen.contains("commands: cargo test → 101\n"), "{seen}");
    assert!(seen.contains("said: The parser is half done."), "{seen}");
    assert!(!seen.contains("exec-2"), "it knows its own work: {seen}");
    // It cost the other one nothing.
    assert!(!pane.daemon.called().contains(&"turn.steer".into()));
}

#[tokio::test]
async fn an_executor_hears_that_a_failure_may_be_the_work_of_another() {
    let mut pane = Pane::leading("team-peers-hint").await;
    let rename = "Rename price to cost. Run no tests.";
    let tasks = json!({ "tasks": [{ "task": rename }, { "task": "Add util" }] });
    pane.call("c1", "delegate", tasks);
    pane.settle().await;
    let (first, _) = pane.start_worker().await;
    let (second, prompt) = pane.start_worker().await;
    assert_eq!(
        prompt,
        "<others_at_work>\nYou are exec-2. exec-1 works on “Rename price to cost”.\nThat is not your task: \
         leave it to them.\n</others_at_work>\n\nAdd util"
    );
    let edited = |path: &str| {
        json!({ "id": path, "itemType": "file_change", "label": "Edit", "actionKind": "edit",
            "status": "completed", "filePath": path })
    };
    let failed = json!({ "id": "t", "itemType": "command_execution", "label": "Ran tests",
        "actionKind": "command", "status": "completed", "command": "tests | tail", "looksFailed": true });
    pane.step(&first, edited("core.py"));
    pane.step(&second, failed.clone());
    let hint = pane.expect("turn.steer").await;
    assert_eq!(hint.params["sessionId"], second.as_str());
    let text = hint.params["text"].as_str().unwrap();
    assert!(
        text.contains("exec-1 is still at work here, and has edited core.py"),
        "{text}"
    );
    assert!(text.contains("`peers` wait for exec-1"), "{text}");
    pane.daemon.reply(hint.id, json!({ "ok": true }));

    // Once is enough. An edit of the same file is something else.
    pane.step(&second, failed);
    pane.settle().await;
    assert!(!pane.daemon.called().contains(&"turn.steer".into()));
    pane.step(&second, edited("util.py"));
    pane.step(&second, edited("core.py"));
    let hint = pane.expect("turn.steer").await;
    let text = hint.params["text"].as_str().unwrap();
    assert!(text.contains("exec-1 has edited core.py too"), "{text}");

    // The timeline names the call, not a file that is called like the tool.
    pane.peers(&second, "p1", json!({ "action": "wait", "to": "exec-1" }));
    pane.step(&second, edited("/work/peers"));
    pane.step(
        &second,
        json!({ "id": "p", "itemType": "dynamic_tool", "label": "mcp__t3-code__peers",
        "actionKind": "tool", "status": "running" }),
    );
    pane.settle().await;
    let steps = &pane.ui.app.team.workers[1].app.turns[0].tools;
    let labels: Vec<&str> = steps.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(labels[labels.len() - 2..], ["Edit", "Waited for exec-1"]);
}

#[tokio::test]
async fn an_executor_waits_for_another_and_hears_from_it() {
    let (mut pane, first, second) = Pane::with_two("team-peers-wait").await;
    let tell = json!({ "action": "tell", "to": "exec-1", "text": "test_a fails in your parser" });
    pane.peers(&second, "p1", tell);
    let steer = pane.expect("turn.steer").await;
    assert_eq!(steer.params["sessionId"], first.as_str());
    let text = steer.params["text"].as_str().unwrap();
    assert!(
        text.starts_with("Message from exec-2, another executor"),
        "{text}"
    );
    assert!(text.contains("test_a fails in your parser"), "{text}");
    pane.daemon.reply(steer.id, json!({ "ok": true }));
    assert!(pane.answer("p1").await.starts_with("Sent. exec-1 reads it"));

    pane.peers(&second, "p2", json!({ "action": "wait", "to": "exec-1" }));
    pane.settle().await;
    assert!(!pane.daemon.called().contains(&"client_tool.result".into()));
    // Two that wait for each other would get nowhere.
    pane.peers(&first, "p3", json!({ "action": "wait", "to": "exec-2" }));
    assert!(pane.refusal("p3").await.contains("exec-2 waits for you"));

    // A message ends the wait.
    let reply = json!({ "action": "tell", "to": "exec-2", "text": "Give me a minute" });
    pane.peers(&first, "p4", reply);
    let steer = pane.expect("turn.steer").await;
    assert_eq!(steer.params["sessionId"], second.as_str());
    assert!(pane.answer("p4").await.starts_with("Sent."));
    pane.daemon.reply(steer.id, json!({ "ok": true }));
    assert!(pane.answer("p2").await.contains("You got a message"));

    // So does the end of the other's work.
    pane.peers(&second, "p5", json!({ "action": "wait", "to": "exec-1" }));
    pane.settle().await;
    pane.finish(&first, "The parser is done.");
    let done = pane.answer("p5").await;
    assert!(done.starts_with("[exec-1 idle]"), "{done}");
    assert!(done.contains("said: The parser is done."), "{done}");

    pane.finish(&second, "All tests pass.");
    let reports = pane.answer("c1").await;
    assert!(
        reports.contains("note: exec-2 wrote to it: “test_a fails in your parser”"),
        "{reports}"
    );
}

#[tokio::test]
async fn an_executor_wakes_one_that_is_done_but_not_one_that_was_stopped() {
    let (mut pane, first, second) = Pane::with_two("team-peers-wake").await;
    pane.finish(&first, "The parser is done.");
    pane.settle().await;
    let tell = json!({ "action": "tell", "to": "exec-1", "text": "You broke test_a" });
    pane.peers(&second, "p1", tell.clone());
    let turn = pane.expect("turn.start").await;
    assert_eq!(turn.params["sessionId"], first.as_str());
    assert!(turn.params["text"]
        .as_str()
        .unwrap()
        .contains("You broke test_a"));
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    assert!(pane.answer("p1").await.contains("starts on it now"));

    pane.settle().await;
    pane.end_turn(&first, "interrupted");
    pane.settle().await;
    pane.peers(&second, "p2", tell.clone());
    assert!(pane.refusal("p2").await.contains("takes no messages"));
    let nobody = json!({ "action": "tell", "to": "exec-9", "text": "Hi" });
    pane.peers(&second, "p3", nobody);
    assert!(pane.refusal("p3").await.contains("`to` is one of: exec-1."));

    pane.ui.app.settings.team_peer_messages = 1;
    pane.peers(&second, "p4", tell);
    assert!(pane.refusal("p4").await.contains("the most for one task"));
}

#[tokio::test]
async fn repeated_look_while_sibling_runs_nudges_towards_wait() {
    let (mut pane, first, second) = Pane::with_two("team-peers-look-nudge").await;
    for (id, expect_tip) in [("l1", false), ("l2", false), ("l3", true)] {
        pane.peers(&second, id, json!({ "action": "look" }));
        let text = pane.answer(id).await;
        assert_eq!(
            text.contains("use `peers` wait instead of polling"),
            expect_tip,
            "{id}: {text}"
        );
    }
    pane.finish(&first, "Done.");
    pane.settle().await;
    pane.peers(&second, "l4", json!({ "action": "look" }));
    assert!(!pane.answer("l4").await.contains("instead of polling"));
}

#[tokio::test]
async fn a_slow_executor_wakes_the_orchestrator() {
    let mut pane = Pane::leading("team-wake").await;
    pane.ui.app.settings.team_inline_wait_secs = 0;
    pane.call(
        "c1",
        "delegate",
        json!({ "tasks": [{ "task": "Slow" }, { "task": "Slower" }] }),
    );
    pane.settle().await;
    let answer = pane.answer("c1").await;
    assert!(answer.starts_with("still running: exec-1 ("), "{answer}");
    assert!(answer.contains("exec-2"), "{answer}");
    let (first, _) = pane.start_worker().await;
    let (second, _) = pane.start_worker().await;

    let main = pane.main_id();
    pane.finish(&main, "Waiting.");
    pane.finish(&first, "First result.");
    pane.settle().await;
    assert_eq!(pane.prompts(), ["go"], "one wake for all of them");
    pane.finish(&second, "Second result.");
    let wake = pane.expect("turn.start").await;
    let text = wake.params["text"].as_str().unwrap();
    assert!(text.starts_with("<team_reports>\n[exec-1 done"), "{text}");
    assert!(text.contains("First result."), "{text}");
    assert!(text.ends_with("Second result.\n</team_reports>"), "{text}");
    assert_eq!(wake.params["sessionId"], main);
    pane.daemon.reply(wake.id, json!({ "ok": true }));
    pane.settle().await;
    assert_eq!(pane.prompts(), ["go", ""]);

    // The timeline shows whose reports they are, and all of it on a click.
    let screen = pane.screen(100, 30);
    assert!(screen.contains("▸ exec-1 done · claude/"), "{screen}");
    assert!(!screen.contains("First result."), "{screen}");
    pane.ui.app.turns[1].team_reports_expanded = true;
    let screen = pane.screen(100, 40);
    assert!(screen.contains("First result."), "{screen}");
}

/// One executor at work, and the call that started it answered.
pub(super) async fn with_worker(name: &str) -> (Pane, String) {
    let mut pane = Pane::leading(name).await;
    pane.ui.app.settings.team_inline_wait_secs = 0;
    pane.call("c0", "delegate", json!({ "tasks": [{ "task": "Work" }] }));
    pane.settle().await;
    pane.answer("c0").await;
    let (worker, _) = pane.start_worker().await;
    pane.ui.app.settings.team_inline_wait_secs = 30;
    (pane, worker)
}

#[tokio::test]
async fn what_the_user_adds_does_not_wait_for_a_held_call() {
    let (mut pane, _) = with_worker("team-interject").await;
    pane.call("c1", "message", json!({ "to": "exec-1", "text": "More" }));
    pane.settle().await;
    let prompt = QueuedPrompt::new("Tell exec-1 to hurry".into(), Vec::new());
    let ui = &mut pane.ui;
    steer_queued_prompt(prompt, &mut ui.app, &ui.client, &ui.tx);
    let steer = pane.expect("turn.steer").await;
    assert_eq!(pane.ui.app.team.calls.len(), 1, "until the harness has it");
    pane.daemon.reply(steer.id, json!({ "ok": true }));
    let answer = pane.answer("c1").await;
    assert!(answer.contains("still running: exec-1"), "{answer}");
}

#[tokio::test]
async fn a_running_executor_is_steered_and_asked() {
    let (mut pane, worker) = with_worker("team-steer").await;
    pane.call(
        "c1",
        "message",
        json!({ "to": "exec-1", "mode": "steer", "text": "Use tabs" }),
    );
    let steer = pane.expect("turn.steer").await;
    assert_eq!(steer.params["sessionId"], worker);
    assert_eq!(steer.params["text"], "Use tabs");
    pane.daemon.reply(steer.id, json!({ "ok": true }));

    pane.call(
        "c2",
        "message",
        json!({ "to": "exec-1", "mode": "ask", "text": "How far?" }),
    );
    let ask = pane.expect("turn.steer").await;
    let text = ask.params["text"].as_str().unwrap();
    assert!(text.ends_with("How far?"), "{text}");
    let tag = text.split("starts with ").nth(1).unwrap();
    let tag = &tag[..=tag.find(']').unwrap()];
    pane.daemon.reply(ask.id, json!({ "ok": true }));
    pane.settle().await;

    // The answer comes while it goes on working.
    let said = json!({ "itemId": "b", "text": format!("{tag} Half of it.") });
    pane.daemon.event(&worker, "assistant.completed", said);
    let first = pane.answer("c1").await;
    assert!(first.contains("Half of it."), "{first}");
    assert!(first.contains("still running: exec-1"), "{first}");
    pane.settle().await;
    assert_eq!(pane.state_of("exec-1"), WorkerState::Running);
    pane.finish(&worker, "Done with tabs.");
    let second = pane.answer("c2").await;
    assert!(second.contains("Done with tabs."), "{second}");
}

#[tokio::test]
async fn an_idle_executor_gets_more_work_in_the_same_conversation() {
    let (mut pane, worker) = with_worker("team-again").await;
    pane.finish(&worker, "One.");
    pane.settle().await;
    pane.call(
        "c1",
        "message",
        json!({ "to": "exec-1", "text": "Now the tests" }),
    );
    let turn = pane.expect("turn.start").await;
    assert_eq!(turn.params["sessionId"], worker);
    assert_eq!(turn.params["text"], "Now the tests");
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    pane.settle().await;
    pane.finish(&worker, "Two.");
    let answer = pane.answer("c1").await;
    // The first result was not delivered yet, so it comes along.
    assert!(
        answer.contains("One.") && answer.contains("Two."),
        "{answer}"
    );
}

#[tokio::test]
async fn an_idle_executor_sleeps_and_wakes_for_its_next_task() {
    let (mut pane, worker) = with_worker("team-sleep").await;
    pane.finish(&worker, "Did it.");
    pane.settle().await;
    pane.ui.app.settings.team_idle_close_mins = 1;
    let idle = &mut pane.ui.app.team.workers[0];
    let since = idle.quiet_since.expect("it is idle");
    idle.quiet_since = since.checked_sub(Duration::from_secs(61));
    let _ = pane.ui.tx.send(InternalMsg::TeamTick);
    let closed = pane.expect("session.close").await;
    assert_eq!(closed.params["sessionId"], worker.as_str());
    pane.daemon.reply(closed.id, json!({ "closed": true }));
    pane.settle().await;
    assert_eq!(pane.ui.app.team.workers.len(), 1, "it can still be used");

    // Its conversation goes on where it was.
    let args = json!({ "to": "exec-1", "mode": "send", "text": "More" });
    pane.call("c9", "message", args);
    let attach = pane.expect("session.attach").await;
    pane.daemon.reply(attach.id, json!({ "attached": false }));
    let created = pane.expect("session.create").await;
    assert_eq!(created.params["sessionId"], worker.as_str());
    let native = format!("native-{worker}");
    assert_eq!(created.params["nativeThreadId"], native.as_str());
    pane.daemon.reply(created.id, session_of(&created.params));
    let turn = pane.expect("turn.start").await;
    assert_eq!(turn.params["sessionId"], worker.as_str());
    assert!(turn.params["text"].as_str().unwrap().contains("More"));
}

#[tokio::test]
async fn what_the_user_asks_an_executor_stays_between_them() {
    let (mut pane, worker) = with_worker("team-user").await;
    let main = pane.main_id();
    pane.finish(&main, "Waiting.");
    pane.settle().await;

    // In the middle of its work.
    pane.enter("/team ask exec-1 How far?");
    let ask = pane.expect("turn.steer").await;
    let text = ask.params["text"].as_str().unwrap();
    assert!(text.starts_with("A question from the user."), "{text}");
    let tag = text.split("starts with ").nth(1).unwrap();
    let tag = tag[..=tag.find(']').unwrap()].to_string();
    pane.daemon.reply(ask.id, json!({ "ok": true }));
    let said = json!({ "itemId": "b", "text": format!("{tag} Half of it.") });
    pane.daemon.event(&worker, "assistant.completed", said);
    pane.settle().await;
    let screen = pane.screen(100, 40);
    assert!(
        screen.contains("Half of it."),
        "the answer is in view: {screen}"
    );
    assert!(pane.ui.app.team.outbox.is_empty());
    pane.key(KeyCode::Esc, NONE);

    // The orchestrator should know of a change to the task.
    pane.enter("/team steer exec-1 Skip the docs");
    let steer = pane.expect("turn.steer").await;
    assert_eq!(steer.params["text"], "Skip the docs");
    pane.daemon.reply(steer.id, json!({ "ok": true }));
    pane.settle().await;
    pane.finish(&worker, "Done.");
    let wake = pane.expect("turn.start").await;
    assert_eq!(wake.params["sessionId"], main);
    let text = wake.params["text"].as_str().unwrap();
    assert!(
        text.contains("note: the user steered it directly: Skip the docs"),
        "{text}"
    );
    pane.daemon.reply(wake.id, json!({ "ok": true }));
    pane.settle().await;
    pane.finish(&main, "Good.");
    pane.settle().await;

    // After its work.
    pane.enter("/team ask exec-1 Which files?");
    let ask = pane.expect("turn.start").await;
    assert_eq!(ask.params["sessionId"], worker);
    pane.daemon.reply(ask.id, json!({ "ok": true }));
    pane.settle().await;
    pane.finish(&worker, "Only a.rs.");
    pane.settle().await;
    assert_eq!(pane.state_of("exec-1"), WorkerState::Idle);
    assert!(pane.ui.app.team.outbox.is_empty());
    assert!(!pane.ui.app.is_running, "the orchestrator sleeps on");
}

#[tokio::test]
async fn a_question_of_an_executor_is_answered_by_the_orchestrator() {
    let (mut pane, worker) = with_worker("team-question").await;
    pane.call(
        "c1",
        "message",
        json!({ "to": "exec-1", "text": "And the docs" }),
    );
    pane.settle().await;
    let request = json!({ "request": {
        "id": "q1", "status": "pending", "kind": "user_input", "title": "Which one?",
        "questions": [{ "id": "color", "question": "Which color?",
            "options": [{ "label": "Red" }, { "label": "Blue" }] }],
    } });
    pane.daemon
        .event(&worker, "runtime_request.updated", request);
    let answer = pane.answer("c1").await;
    assert!(answer.contains("Which color?"), "{answer}");
    assert!(
        answer.contains("Red") && answer.contains("Blue"),
        "{answer}"
    );
    assert!(pane.ui.app.pending_requests.is_empty(), "not for the user");

    pane.call(
        "c2",
        "message",
        json!({ "to": "exec-1", "mode": "answer", "text": "blue" }),
    );
    let respond = pane.expect("request.respond").await;
    assert_eq!(respond.params["sessionId"], worker);
    assert_eq!(respond.params["requestId"], "q1");
    assert_eq!(respond.params["answers"]["color"], "Blue");
}

#[tokio::test]
async fn the_user_approves_what_an_executor_asks_for() {
    let (mut pane, worker) = with_worker("team-approve").await;
    let main = pane.main_id();
    pane.finish(&main, "Waiting.");
    pane.settle().await;
    let request = |status: &str| {
        json!({ "request": {
            "id": "p1", "status": status, "kind": "permission", "title": "Run command",
            "prompt": "rm -r build",
        } })
    };
    pane.daemon
        .event(&worker, "runtime_request.updated", request("pending"));
    pane.settle().await;
    assert_eq!(pane.state_of("exec-1"), WorkerState::Blocked);
    let screen = pane.screen(160, 50);
    assert!(screen.contains("exec-1 · Run command"), "{screen}");
    assert!(screen.contains("1 needs you"), "{screen}");
    pane.key(KeyCode::Char('y'), NONE);
    let respond = pane.expect("request.respond").await;
    assert_eq!(respond.params["sessionId"], worker);
    assert_eq!(respond.params["requestId"], "p1");
    pane.daemon.reply(respond.id, json!({ "ok": true }));
    pane.daemon
        .event(&worker, "runtime_request.updated", request("resolved"));
    pane.settle().await;
    assert!(pane.ui.app.pending_requests.is_empty());
    assert_eq!(pane.state_of("exec-1"), WorkerState::Running);

    let mut again = request("pending");
    again["request"]["id"] = json!("p2");
    pane.daemon.event(&worker, "runtime_request.updated", again);
    pane.settle().await;
    pane.key(KeyCode::Char('n'), NONE);
    let respond = pane.expect("request.respond").await;
    assert_eq!(respond.params["decision"], "decline");
    pane.finish(&worker, "The sandbox did not let me.");
    let wake = pane.expect("turn.start").await;
    let text = wake.params["text"].as_str().unwrap();
    assert!(
        text.contains("note: the user denied it: rm -r build"),
        "{text}"
    );
}

#[tokio::test]
async fn a_password_for_an_executor_goes_to_it_and_never_to_the_orchestrator() {
    let (mut pane, worker) = with_worker("team-secret").await;
    let main = pane.main_id();
    pane.finish(&main, "Waiting.");
    pane.settle().await;
    let request = |id: &str| {
        json!({ "request": {
            "id": id, "status": "pending", "kind": "secret", "requestKind": "secret",
            "prompt": "sudo password", "reason": "Restart the web server",
            "secret": { "from": "tool", "argv": ["systemctl", "restart", "web"], "masked": true,
                "goesTo": "sudo, for this one command", "warnings": ["Runs as root."] },
        } })
    };
    let ask = |pane: &mut Pane, id: &str| {
        pane.daemon
            .event(&worker, "runtime_request.updated", request(id));
    };
    ask(&mut pane, "s1");
    pane.settle().await;
    let screen = pane.screen(160, 50);
    assert!(screen.contains("exec-1 · "), "{screen}");
    assert!(screen.contains("systemctl restart web"), "{screen}");
    pane.type_text("marker-77");
    pane.key(KeyCode::Enter, NONE);
    // The orchestrator was not woken for it, so this is the next thing the daemon hears.
    let respond = pane.expect("request.respond").await;
    assert_eq!(respond.params["sessionId"], worker);
    assert_eq!(respond.params["secret"], "marker-77");
    pane.daemon.reply(respond.id, json!({ "ok": true }));
    let mut done = request("s1");
    done["request"]["status"] = json!("resolved");
    pane.daemon.event(&worker, "runtime_request.updated", done);
    pane.settle().await;

    ask(&mut pane, "s2");
    pane.settle().await;
    pane.ui.app.request_answered_at = None;
    pane.key(KeyCode::Esc, NONE);
    let respond = pane.expect("request.respond").await;
    assert_eq!(respond.params["decision"], "decline");
    pane.finish(&worker, "Could not restart it.");
    let wake = pane.expect("turn.start").await;
    let text = wake.params["text"].as_str().unwrap();
    assert!(
        text.contains("note: the user denied it: sudo password"),
        "{text}"
    );
    assert!(!text.contains("marker-77"), "{text}");
}

#[tokio::test]
async fn executors_plan_while_their_orchestrator_does_and_still_ask() {
    let mut pane = Pane::leading("team-read").await;
    pane.ui.app.interaction_mode = "plan".into();
    pane.call(
        "c1",
        "delegate",
        json!({ "tasks": [{ "task": "Look", "access": "read" }] }),
    );
    pane.settle().await;
    let (worker, _) = pane.start_worker().await;
    let session = &pane.ui.app.team.by_session(&worker).unwrap().app;
    assert_eq!(session.permission_mode(), PermissionMode::Plan);
    // The bridge refuses edits by itself. What it lets through is for the user to decide.
    let request = json!({ "request": {
        "id": "p1", "status": "pending", "kind": "permission", "prompt": "make",
    } });
    pane.daemon
        .event(&worker, "runtime_request.updated", request);
    pane.settle().await;
    assert_eq!(pane.ui.app.pending_requests.len(), 1);
}

#[tokio::test]
async fn executors_wait_for_their_turn_and_all_finish() {
    let mut pane = Pane::leading("team-limit").await;
    pane.ui.app.settings.team_max_workers = 1;
    pane.call(
        "c1",
        "delegate",
        json!({ "tasks": [{ "task": "A" }, { "task": "B" }] }),
    );
    pane.settle().await;
    let (first, prompt) = pane.start_worker().await;
    assert!(prompt.ends_with("</others_at_work>\n\nA"), "{prompt}");
    assert_eq!(pane.state_of("exec-2"), WorkerState::Queued);
    pane.finish(&first, "A done.");
    let (second, prompt) = pane.start_worker().await;
    assert!(prompt.contains("exec-1 works on “A”."), "{prompt}");
    pane.finish(&second, "B done.");
    let answer = pane.answer("c1").await;
    assert!(
        answer.contains("A done.") && answer.contains("B done."),
        "{answer}"
    );
}

#[tokio::test]
async fn wrong_calls_say_what_is_wrong_and_start_nothing() {
    let (mut pane, _) = with_worker("team-wrong").await;
    for (name, args, part) in [
        ("delegate", json!({}), "tasks"),
        (
            "delegate",
            json!({ "tasks": [{ "id": "exec-1", "task": "x" }] }),
            "open executor",
        ),
        (
            "message",
            json!({ "to": "nobody", "text": "hi" }),
            "Open: exec-1.",
        ),
        (
            "workers",
            json!({ "action": "apply", "id": "exec-1" }),
            "changes are here already",
        ),
        (
            "workers",
            json!({ "action": "close", "id": "exec-1" }),
            "still works",
        ),
        (
            "workers",
            json!({ "action": "diff", "id": "exec-1" }),
            "has not edited",
        ),
        ("other", json!({}), "no tool"),
    ] {
        pane.call("c", name, args.clone());
        let refusal = pane.refusal("c").await;
        assert!(refusal.contains(part), "{name} {args}: {refusal}");
    }
    assert_eq!(pane.ui.app.team.workers.len(), 1);
}

#[tokio::test]
async fn workers_can_be_listed_read_stopped_and_closed() {
    let (mut pane, worker) = with_worker("team-workers").await;
    pane.call("c1", "workers", json!({ "action": "list" }));
    let list = pane.answer("c1").await;
    assert!(list.contains("exec-1 running"), "{list}");
    assert!(list.contains("End your turn"), "{list}");
    let tool = json!({ "summary": { "id": "t1", "itemType": "command_execution",
        "status": "completed", "label": "cargo test", "actionKind": "command",
        "command": "cargo test", "exitCode": 0 } });
    pane.daemon.event(&worker, "tool.updated", tool);
    pane.settle().await;
    pane.call("c2", "workers", json!({ "action": "log" }));
    let log = pane.answer("c2").await;
    assert!(log.contains("command: cargo test → 0"), "{log}");

    pane.call("c3", "workers", json!({ "action": "stop", "id": "exec-1" }));
    let interrupt = pane.expect("turn.interrupt").await;
    assert_eq!(interrupt.params["sessionId"], worker);
    pane.daemon.reply(interrupt.id, json!({ "ok": true }));
    pane.end_turn(&worker, "interrupted");
    let stopped = pane.answer("c3").await;
    assert_eq!(
        stopped,
        "Stopped exec-1. `message` gives it something else to do."
    );

    pane.call(
        "c4",
        "workers",
        json!({ "action": "close", "id": "exec-1" }),
    );
    let closed = pane.expect("session.close").await;
    assert_eq!(closed.params["sessionId"], worker);
    pane.answer("c4").await;
    assert!(pane.ui.app.team.workers.is_empty());
    assert!(pane.ui.app.subagents.is_empty());
}

#[tokio::test]
async fn close_all_keeps_what_runs_or_has_a_worktree() {
    let (mut pane, worker) = with_worker("team-close-all").await;
    let close = json!({ "action": "close", "id": "all" });
    pane.call("c1", "workers", close.clone());
    let kept = pane.answer("c1").await;
    assert!(kept.ends_with("worktree: exec-1."), "{kept}");
    pane.finish(&worker, "Done.");
    pane.settle().await;
    pane.ui.app.team.workers[0].worktree = Some("/nowhere".into());
    pane.call("c2", "workers", close.clone());
    assert!(pane.answer("c2").await.starts_with("Closed none."));
    pane.ui.app.team.workers[0].worktree = None;
    pane.call("c3", "workers", close);
    assert_eq!(pane.answer("c3").await, "Closed exec-1.");
    assert!(pane.ui.app.team.workers.is_empty());
}

#[tokio::test]
async fn reports_that_nobody_received_come_with_the_next_turn() {
    let (mut pane, worker) = with_worker("team-lost").await;
    pane.call("c1", "message", json!({ "to": "exec-1", "text": "More" }));
    pane.settle().await;
    pane.finish(&worker, "One.");
    // The next prompt was queued, so it goes on with that before it reports.
    let turn = pane.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    pane.settle().await;
    pane.finish(&worker, "Lost and found.");
    let answer = pane.expect("client_tool.result").await;
    pane.daemon.reply(answer.id, json!({ "ok": false }));
    let main = pane.main_id();
    pane.finish(&main, "Ended.");
    let wake = pane.expect("turn.start").await;
    let text = wake.params["text"].as_str().unwrap();
    assert!(text.contains("Lost and found."), "{text}");
}

#[tokio::test]
async fn a_rewind_does_not_hide_executors_from_the_orchestrator() {
    let (mut pane, worker) = with_worker("team-rewind").await;
    pane.finish(&worker, "Did it.");
    pane.settle().await;
    let main = pane.main_id();
    pane.end_turn(&main, "completed");
    pane.settle().await;
    // The report woke it. That turn ends too, and the user goes back to the start.
    let woken = pane.expect("turn.start").await;
    pane.daemon.reply(woken.id, json!({ "ok": true }));
    pane.end_turn(&main, "completed");
    pane.settle().await;
    let turns = pane.ui.app.turns.len();
    apply_rewind_success(&mut pane.ui.app, turns, false, None, false, false);
    pane.enter("Start over");
    let turn = pane.expect("turn.start").await;
    let sent = turn.params["text"].as_str().unwrap();
    assert!(sent.contains("still open:\n[exec-1 idle"), "{sent}");
    assert!(sent.contains("Did it."), "its turn is gone: {sent}");
    assert!(sent.ends_with("Start over"), "{sent}");
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    pane.end_turn(&main, "completed");
    pane.settle().await;
    pane.enter("Go on");
    let turn = pane.expect("turn.start").await;
    assert_eq!(turn.params["text"], "Go on", "once is enough");
}

#[tokio::test]
async fn nothing_wakes_an_orchestrator_the_user_has_stopped() {
    let (mut pane, worker) = with_worker("team-held").await;
    let main = pane.main_id();
    pane.end_turn(&main, "interrupted");
    pane.finish(&worker, "Result.");
    pane.settle().await;
    assert_eq!(pane.prompts(), ["go"]);
    // The next prompt brings it along.
    pane.enter("and now?");
    let turn = pane.expect("turn.start").await;
    let text = turn.params["text"].as_str().unwrap();
    assert!(text.contains("Result."), "{text}");
    assert!(text.ends_with("</team_reports>\n\nand now?"), "{text}");
    assert_eq!(pane.prompts(), ["go", "and now?"]);
    // If that turn never starts, they are not lost.
    pane.daemon.fail(turn.id, "no");
    pane.settle().await;
    assert_eq!(pane.ui.app.team.outbox.len(), 1);
}

#[tokio::test]
async fn an_executor_out_of_usage_is_reported_instead_of_waiting() {
    let (mut pane, worker) = with_worker("team-usage").await;
    pane.call("c1", "message", json!({ "to": "exec-1", "text": "More" }));
    pane.settle().await;
    pane.end_turn(&worker, "failed");
    let recovery = json!({ "kind": "usage_limit", "resetAt": "2026-12-24T20:00:00Z" });
    pane.daemon
        .event(&worker, "turn.recovery_scheduled", recovery);
    pane.expect("turn.cancelRecovery").await;
    let answer = pane.answer("c1").await;
    assert!(answer.contains("exec-1 failed"), "{answer}");
    assert!(
        answer.contains("resets at 2026-12-24T20:00:00Z"),
        "{answer}"
    );
}

#[tokio::test]
async fn the_bar_shows_both_harnesses_and_who_works() {
    let mut pane = Pane::leading("team-bar").await;
    pane.ui.app.settings.team_executor = Some(TeamExecutor {
        driver: "codex".into(),
        model: Some("gpt-6-luna".into()),
        effort: Some("low".into()),
    });
    let args =
        json!({ "tasks": [{ "task": "A" }, { "task": "B", "model": "claude/claude-haiku-5-5" }] });
    pane.call("c1", "delegate", args);
    pane.settle().await;
    pane.start_worker().await;
    pane.start_worker().await;
    let screen = pane.screen(160, 50);
    assert!(
        screen.contains(" TEAM ✳ [claude-haiku-5-5 ◐ low] → ◈ [gpt-6-luna ◐ low] 2 running ✳ 1"),
        "{screen}"
    );
    assert!(screen.contains("exec · exec-1 · A"), "{screen}");
    // Icons that are pictures take the same room.
    pane.ui.kitty = KittyMediaManager::new(true);
    let screen = pane.screen(160, 50);
    assert!(screen.contains("[claude-haiku-5-5 ◐ low] →"), "{screen}");
    assert!(screen.contains("[gpt-6-luna ◐ low] 2 running"), "{screen}");
    pane.ui.kitty = KittyMediaManager::new(false);
    for width in [77, 40] {
        let screen = pane.screen(width, 24);
        assert!(screen.contains("TEAM ✳ ["), "{screen}");
        assert!(screen.contains("→ ◈ 2 ✳ 1"), "{screen}");
    }
    // Clicks on the two roles do not overlap.
    let areas = pane.ui.areas.as_ref().unwrap();
    let on = |hit: &UiHit| areas.ui_hits.iter().filter(|h| h.hit == *hit).count();
    assert_eq!(on(&UiHit::OpenTeam), 2);
    pane.enter("/team");
    assert_eq!(
        selected_team_row(&pane.ui.app),
        Some(TeamPickerRow::Harness(TeamRole::Executor))
    );
}

#[tokio::test]
async fn an_executor_can_be_viewed_in_place_of_the_main_session() {
    let (mut pane, worker) = with_worker("team-view").await;
    let said = json!({ "itemId": "a", "text": "Reading the parser." });
    pane.daemon.event(&worker, "assistant.completed", said);
    pane.settle().await;
    pane.enter("/team view exec-1");
    for (width, height) in [(160, 50), (40, 24)] {
        let screen = pane.screen(width, height);
        assert!(screen.contains("exec-1 · Work"), "{screen}");
        assert!(screen.contains("Reading the parser."), "{screen}");
        assert!(!screen.contains("TEAM"), "{screen}");
    }
    // Typing goes nowhere, and Esc goes back without stopping anything.
    pane.type_text("abc");
    pane.key(KeyCode::Esc, NONE);
    assert!(pane.screen(160, 50).contains("TEAM"));
    assert!(pane.ui.app.composer_text.is_empty());
    assert!(!pane.ui.app.should_quit);
    pane.settle().await;
    assert!(!pane.daemon.called().contains(&"turn.interrupt".into()));
}

#[tokio::test]
async fn leaving_and_quitting_ask_first_while_executors_work() {
    let (mut pane, worker) = with_worker("team-leave").await;
    let main = pane.main_id();
    pane.finish(&main, "Waiting.");
    pane.settle().await;
    pane.enter("/new");
    assert!(pane.toast().contains("still working"), "{}", pane.toast());
    pane.enter("/team off");
    assert!(pane.toast().contains("still work"), "{}", pane.toast());
    pane.enter("/exit");
    assert!(!pane.ui.app.should_quit);
    pane.enter("/exit");
    assert!(pane.ui.app.should_quit);
    pane.ui.app.should_quit = false;

    pane.finish(&worker, "Done.");
    let wake = pane.expect("turn.start").await;
    pane.daemon.reply(wake.id, json!({ "ok": true }));
    pane.settle().await;
    pane.finish(&main, "Good.");
    pane.settle().await;
    pane.enter("/team off");
    let off = pane.expect("session.setClientTools").await;
    assert!(off.params["notice"].is_string());
    assert!(off.params["clientTools"]
        .as_array()
        .is_none_or(Vec::is_empty));
    assert!(!pane.ui.app.team.on);
    assert!(pane.ui.app.team.workers.is_empty());
}

#[tokio::test]
async fn turning_the_team_off_keeps_changes_that_nobody_merged() {
    let (mut pane, worker) = with_worker("team-off").await;
    let dir = std::env::temp_dir().join(format!("eixo-team-off-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("work.txt"), "work").unwrap();
    pane.ui.app.team.workers[0].worktree = Some(dir.clone());
    let main = pane.main_id();
    pane.finish(&main, "Waiting.");
    pane.finish(&worker, "Done.");
    let wake = pane.expect("turn.start").await;
    pane.daemon.reply(wake.id, json!({ "ok": true }));
    pane.finish(&main, "Good.");
    pane.settle().await;
    pane.enter("/team off");
    pane.expect("session.setClientTools").await;
    pane.settle().await;
    assert!(pane.ui.app.team.workers.is_empty());
    assert!(dir.join("work.txt").exists());
    let shown = dir.to_string_lossy().into_owned();
    assert!(pane.toast().contains(&shown), "{}", pane.toast());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_new_session_has_a_team_of_its_own() {
    let (mut pane, worker) = with_worker("team-new").await;
    let main = pane.main_id();
    pane.call("c1", "message", json!({ "to": "exec-1", "text": "More" }));
    pane.finish(&worker, "Done.");
    pane.settle().await;
    while pane.state_of("exec-1").is_active() {
        let turn = pane.expect("turn.start").await;
        pane.daemon.reply(turn.id, json!({ "ok": true }));
        pane.settle().await;
        pane.finish(&worker, "Done.");
        pane.settle().await;
    }
    pane.answer("c1").await;
    pane.finish(&main, "Good.");
    pane.settle().await;

    pane.enter("/new");
    let create = pane.expect("session.create").await;
    let info = json!({ "session": running("s-new") });
    pane.daemon.reply(create.id, info["session"].clone());
    pane.settle().await;
    assert_eq!(pane.main_id(), "s-new");
    assert!(pane.ui.app.team.on, "the mode stays");
    assert!(pane.ui.app.team.workers.is_empty());
    assert!(pane.ui.app.subagents.is_empty());
    assert_eq!(load(&main).unwrap().workers.len(), 1, "for /resume");
    assert!(load("s-new").is_none_or(|t| t.workers.is_empty()));
}

#[tokio::test]
async fn an_idle_executor_makes_room_for_the_pane_of_another() {
    let mut pane = Pane::leading("team-panes").await;
    let log = std::env::temp_dir().join(format!("eixo-team-panes-{}", now_ms()));
    let settings = &mut pane.ui.app.settings;
    settings.subagent_hook = format!(
        "echo \"{{action}} ${{EIXO_SUBAGENT_TITLE%% *}} $EIXO_SUBAGENT_VIEWER\" >> {}",
        log.display()
    );
    settings.subagent_hook_auto = true;
    settings.team_auto_open_panes = 1;
    settings.team_inline_wait_secs = 0;
    let hooks = |pane: &Pane| {
        assert!(pane.ui.app.hook_runner.flush(Duration::from_secs(5)));
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        log.lines().map(String::from).collect::<Vec<_>>()
    };
    let start = |id: &str| json!({ "tasks": [{ "id": id, "task": "Work" }] });
    pane.call("c1", "delegate", start("a"));
    pane.answer("c1").await;
    let (a, _) = pane.start_worker().await;
    pane.call("c2", "delegate", start("b"));
    pane.answer("c2").await;
    let (b, _) = pane.start_worker().await;
    assert_eq!(hooks(&pane), ["started a 1"], "both work");

    pane.finish(&a, "Done.");
    pane.settle().await;
    pane.call("c3", "delegate", start("c"));
    pane.answer("c3").await;
    let (c, _) = pane.start_worker().await;
    assert_eq!(hooks(&pane), ["started a 1", "ended a 1", "started c 1"]);
    assert!(
        pane.ui.app.subagents.iter().any(|s| s.id == a),
        "in the bar"
    );

    // The user wants to see this one.
    pane.finish(&c, "Done.");
    pane.settle().await;
    open_subagent_action(&c, &mut pane.ui.app, &pane.ui.tx, true);
    pane.finish(&b, "Done.");
    pane.settle().await;
    pane.call("c4", "message", json!({ "to": "b", "text": "More" }));
    pane.answer("c4").await;
    let shown = hooks(&pane);
    assert_eq!(shown.last().unwrap(), "open c 1", "{shown:?}");
    std::fs::remove_file(&log).unwrap();

    // Without a terminal for the pane, a failed first open (worker `b` has no pane yet)
    // cleans up worker pane state and falls back to showing the executor inline.
    pane.ui.app.settings.subagent_hook = "exit 1".into();
    assert!(!pane.ui.app.active_subagent_hooks.contains(&b));
    open_subagent_action(&b, &mut pane.ui.app, &pane.ui.tx, true);
    while pane.ui.app.team.viewed.is_none() {
        pane.settle().await;
    }
    let worker_b = pane.ui.app.team.by_session(&b).unwrap();
    assert!(!worker_b.pane_kept && worker_b.pane_opened.is_none());
    assert!(!pane.ui.app.active_subagent_hooks.contains(&b));

    // When an overlay (such as Help) is open, a failed first open on `b` still clears worker
    // tracking without hijacking the foreground overlay or switching the viewed worker.
    pane.ui.app.team.viewed = None;
    pane.ui.app.status_toast = None;
    pane.ui.app.open_subagent_panes.insert(b.clone());
    open_subagent_action(&b, &mut pane.ui.app, &pane.ui.tx, true);
    pane.ui.app.overlay = Overlay::Help;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pane
        .ui
        .app
        .active_toast()
        .is_some_and(|s| s.contains("Hook failed"))
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for worker hook failure toast"
        );
        pane.settle().await;
    }
    let worker_b = pane.ui.app.team.by_session(&b).unwrap();
    assert_eq!(pane.ui.app.overlay, Overlay::Help);
    assert!(pane.ui.app.team.viewed.is_none());
    assert!(!worker_b.pane_kept && worker_b.pane_opened.is_none());
    assert!(!pane.ui.app.active_subagent_hooks.contains(&b));
    assert!(!pane.ui.app.open_subagent_panes.contains(&b));

    // In contrast, a failed re-open on `c` (which already has an active pane) preserves its
    // pre-existing pane state and active hook instead of clearing them.
    pane.ui.app.status_toast = None;
    pane.ui.app.open_subagent_panes.insert(c.clone());
    assert!(pane.ui.app.active_subagent_hooks.contains(&c));
    open_subagent_action(&c, &mut pane.ui.app, &pane.ui.tx, true);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pane
        .ui
        .app
        .active_toast()
        .is_some_and(|s| s.contains("Hook failed"))
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for worker re-open hook failure toast"
        );
        pane.settle().await;
    }
    let worker_c = pane.ui.app.team.by_session(&c).unwrap();
    assert_eq!(pane.ui.app.overlay, Overlay::Help);
    assert!(pane.ui.app.team.viewed.is_none());
    assert!(worker_c.pane_kept && worker_c.pane_opened.is_some());
    assert!(pane.ui.app.active_subagent_hooks.contains(&c));
    assert!(pane.ui.app.open_subagent_panes.contains(&c));
    pane.ui.app.overlay = Overlay::None;

    // `/team view` uses `subagent_hook` when configured rather than switching inline.
    pane.ui.app.team.viewed = None;
    let view_log = std::env::temp_dir().join(format!("eixo-team-view-{}", now_ms()));
    pane.ui.app.settings.subagent_hook = format!(
        "echo \"{{action}} ${{EIXO_SUBAGENT_TITLE%% *}}\" >> {}; echo open",
        view_log.display()
    );
    pane.enter("/team view c");
    pane.settle().await;
    assert!(pane.ui.app.team.viewed.is_none());
    assert!(pane.ui.app.hook_runner.flush(Duration::from_secs(5)));
    let view_logged = std::fs::read_to_string(&view_log).unwrap_or_default();
    let _ = std::fs::remove_file(&view_log);
    assert_eq!(view_logged.trim(), "open c");
}

#[tokio::test]
async fn closing_the_last_executor_is_saved() {
    let (mut pane, worker) = with_worker("team-last").await;
    pane.finish(&worker, "Done.");
    pane.settle().await;
    let main = pane.main_id();
    assert_eq!(load(&main).unwrap().workers.len(), 1);
    pane.enter("/team close all");
    pane.settle().await;
    let saved = load(&main).unwrap();
    assert!(saved.workers.is_empty());
    assert_eq!(saved.closed.executors, 1);
}

#[tokio::test]
async fn closing_the_last_executor_takes_its_request_away() {
    let (mut pane, worker) = with_worker("team-last-asks").await;
    let main = pane.main_id();
    pane.finish(&main, "Waiting.");
    let request = json!({ "request": {
        "id": "p1", "status": "pending", "kind": "permission", "title": "Run command",
        "prompt": "rm -r build",
    } });
    pane.daemon
        .event(&worker, "runtime_request.updated", request);
    pane.settle().await;
    assert_eq!(pane.ui.app.pending_requests.len(), 1);
    pane.enter("/team close all");
    pane.settle().await;
    assert!(pane.ui.app.pending_requests.is_empty());
}

#[tokio::test]
async fn a_team_is_there_again_after_a_restart() {
    let (mut pane, worker) = with_worker("team-restart").await;
    pane.finish(&worker, "Found it.");
    pane.settle().await;
    let main = pane.main_id();
    let open = park_all_workers(&mut pane.ui.app, &pane.ui.tx);
    assert_eq!(open, std::slice::from_ref(&worker));
    assert!(pane.ui.app.subagents.is_empty());

    let saved = load(&main).unwrap();
    assert!(saved.on);
    let tx = pane.ui.tx.clone();
    restore_workers(&mut pane.ui.app, Some(saved), &tx);
    pane.ui.run_team();
    pane.settle().await;
    assert_eq!(pane.state_of("exec-1"), WorkerState::Idle);

    // Its session opens again when it is needed, with the conversation it had.
    pane.call("c1", "message", json!({ "to": "exec-1", "text": "Go on" }));
    let attach = pane.expect("session.attach").await;
    assert_eq!(attach.params["sessionId"], worker);
    pane.daemon.reply(attach.id, json!({ "attached": false }));
    let (again, prompt) = pane.start_worker().await;
    assert_eq!(
        (again.as_str(), prompt.as_str()),
        (worker.as_str(), "Go on")
    );
    history::flush_history_writer();
    history::forget_session(worker);
}

#[tokio::test]
async fn a_run_without_a_user_ends_when_the_whole_team_is_done() {
    let (mut pane, worker) = with_worker("team-headless").await;
    pane.ui.app.team.without_user = true;
    let main = pane.main_id();
    pane.finish(&main, "Waiting.");
    pane.settle().await;
    assert_eq!(pane.ui.outcome(), None, "exec-1 still works");

    // Nobody can allow it.
    let request = json!({ "request": {
        "id": "a1", "status": "pending", "kind": "command", "title": "Run rm",
    } });
    pane.daemon
        .event(&worker, "runtime_request.updated", request);
    let refused = pane.expect("request.respond").await;
    assert_eq!(refused.params["decision"], "decline");
    pane.daemon.reply(refused.id, json!({ "ok": true }));
    pane.finish(&worker, "Could not run rm.");
    let wake = pane.expect("turn.start").await;
    pane.daemon.reply(wake.id, json!({ "ok": true }));
    pane.settle().await;
    assert_eq!(pane.ui.outcome(), None, "the orchestrator reads the report");

    pane.ui.app.settings.team_headless_max_turns = 1;
    let again = json!({ "to": "exec-1", "mode": "send", "text": "Try again" });
    pane.call("c1", "message", again);
    let refusal = pane.refusal("c1").await;
    assert!(refusal.contains("has had 1 turns"), "{refusal}");
    pane.finish(&main, "It did not work.");
    pane.settle().await;
    assert_eq!(pane.ui.outcome(), Some(Ok(())));
}

#[tokio::test]
async fn a_viewer_follows_a_session_without_owning_it() {
    let mut pane = Pane::ready("team-viewer").await;
    let app = &mut pane.ui.app;
    app.role = PaneRole::Viewer;
    app.session_id = "viewed".into();
    app.turns.clear();
    view_session(&mut pane.ui.app, &pane.ui.client, &pane.ui.tx);
    let early = pane.expect("session.attach").await;
    assert_eq!(early.params["readOnly"], true);
    // It is not open yet, so the viewer asks again.
    pane.daemon.reply(early.id, json!({ "attached": false }));
    let attach = pane.expect("session.attach").await;
    let info = json!({ "attached": true, "session": running("viewed") });
    pane.daemon.reply(attach.id, info);
    pane.settle().await;
    pane.finish("viewed", "Seen from afar.");
    pane.settle().await;
    let started = json!({ "text": "Next task" });
    pane.daemon.event("viewed", "turn.started", started);
    pane.settle().await;
    for (width, height) in [(160, 50), (80, 24), (40, 24)] {
        let screen = pane.screen(width, height);
        assert!(screen.contains("Next task"), "{screen}");
    }
    // The next turn was on disk before its event came.
    let turns = &mut pane.ui.app.turns;
    turns.last_mut().unwrap().completed = true;
    turns.push(TurnState::new("t-3".into(), "Third task".into()));
    let started = json!({ "text": "Third task", "uiTurn": 3 });
    pane.daemon.event("viewed", "turn.started", started);
    pane.settle().await;
    assert_eq!(pane.ui.app.turns.len(), 3);
    assert!(pane.ui.app.is_running);

    // The provider refuses that turn, so no `turn.completed` comes.
    let refused = json!({ "harnessState": "error" });
    pane.daemon.event("viewed", "session.status", refused);
    pane.settle().await;
    assert!(!pane.ui.app.is_running);
    assert_eq!(pane.ui.app.turns[2].status, "failed");

    pane.daemon.event("viewed", "session.closed", json!({}));
    pane.expect("session.attach").await;
    let screen = pane.screen(80, 24);
    assert!(screen.contains("asleep"), "{screen}");
    pane.key(KeyCode::Char('q'), NONE);
    assert!(pane.ui.app.should_quit);
    assert!(pane.ui.shut_down(false).await.is_none());
    assert!(!pane.daemon.called().contains(&"session.close".into()));
}

#[tokio::test]
async fn team_executors_stay_out_of_the_resume_menu() {
    let (mut pane, worker) = with_worker("team-unlisted-resume").await;
    let main = pane.main_id();
    pane.finish(&worker, "Checked the files.");
    pane.settle().await;

    // Persisting a worker explicitly (as --view and shutdown do) writes its turns file
    // without adding it to index.json or /resume.
    {
        let w = pane.ui.app.team.by_session_mut(&worker).unwrap();
        persist_session_sync(&mut w.app).unwrap();
    }
    let _ = park_all_workers(&mut pane.ui.app, &pane.ui.tx);
    persist_session_sync(&mut pane.ui.app).unwrap();
    history::flush_history_writer();

    open_resume_overlay(&mut pane.ui.app);
    let entries = filtered_resume_entries(&pane.ui.app);
    assert!(entries.iter().any(|e| e.session_id == main));
    assert!(
        !entries.iter().any(|e| e.session_id == worker),
        "executor {worker} must never appear in /resume"
    );
    assert!(history::find_session(&worker).is_none());
    let (saved_turns, _) = history::load_turns_windowed(&worker, 20).unwrap();
    assert_eq!(saved_turns.len(), 1);

    history::forget_session(worker);
}

#[tokio::test]
async fn sync_modes_does_not_resend_inflight_mode_after_mode_sent_is_taken() {
    let (mut pane, worker) = with_worker("team-sync-inflight").await;
    pane.finish(&worker, "Ready.");
    pane.settle().await;

    // Switch orchestrator to plan mode so sync_modes sends mode.set to the worker.
    pane.ui.app.interaction_mode = "plan".into();
    sync_modes(&mut pane.ui.app, &pane.ui.client);
    let first_mode = pane.daemon.expect("mode.set").await;
    assert_eq!(first_mode.params["sessionId"], worker);

    // Simulate start_turn taking mode_sent while mode.set is still in flight on the wire.
    {
        let w = pane.ui.app.team.by_session_mut(&worker).unwrap();
        assert!(w.app.mode_sent.take().is_some());
        assert!(w.app.mode_choice.is_some());
    }

    // A subsequent tick calling sync_modes must NOT resend mode.set while mode_choice is pending.
    sync_modes(&mut pane.ui.app, &pane.ui.client);
    pane.settle().await;
    assert!(
        !pane.daemon.has("mode.set"),
        "sync_modes must not resend an in-flight mode change"
    );

    pane.daemon.reply(
        first_mode.id,
        json!({ "ok": true, "interactionMode": "plan" }),
    );
    pane.settle().await;
    history::forget_session(worker);
}

#[tokio::test]
async fn restored_worker_with_unavailable_history_cannot_open_or_send_turns() {
    let mut pane = Pane::ready("team-restore-busy").await;
    let busy_sid = "team-restore-busy-worker";
    let held_lease = history::try_acquire_session_owner(busy_sid).unwrap();

    let saved = crate::team::saved::SavedTeam {
        on: true,
        started: 1,
        closed: Default::default(),
        workers: vec![crate::team::saved::SavedWorker {
            id: "w1".into(),
            session_id: busy_sid.into(),
            task: "Inspect files".into(),
            driver: pane.ui.app.driver.clone(),
            cwd: pane.ui.app.cwd.clone(),
            model: pane.ui.app.model.clone(),
            effort: None,
            speed: None,
            acp_agent_id: None,
            native_thread_id: None,
            read_only: false,
            worktree: None,
            reported_turns: 1,
            used_tokens: None,
            context_window: None,
            usage: Default::default(),
        }],
    };
    restore_workers(&mut pane.ui.app, Some(saved), &pane.ui.tx);

    let w = pane.ui.app.team.by_session_mut(busy_sid).unwrap();
    assert_eq!(w.app.session_state, SessionState::Failed);
    assert!(w.app.session_owner.is_none());
    assert!(w.app.open_error.is_some());

    // Trying to persist or wake this worker must fail / refuse to open a live session.
    w.app
        .turns
        .push(TurnState::new("t-x".into(), "stale".into()));
    assert!(persist_session_sync(&mut w.app).is_err());
    w.app.turns.clear();
    w.app
        .queued_prompts
        .push(QueuedPrompt::new("go".into(), Vec::new()));
    let client = pane.ui.client.clone();
    w.set_to_work(&client);
    pane.settle().await;
    assert!(!pane.daemon.has("session.attach"));
    assert!(!pane.daemon.has("session.create"));
    assert!(!pane.daemon.has("turn.start"));

    drop(held_lease);
}

fn has_done_notification(sent: &str) -> bool {
    sent.contains("\x1b]99;")
        || sent.contains("\x1b]777;notify;")
        || sent
            .split("\x1b]9;")
            .skip(1)
            .any(|rest| !rest.starts_with("4;"))
}

fn has_osc7501_done(sent: &str) -> bool {
    sent.contains("\x1b]7501;state=done")
}

#[tokio::test]
async fn team_suppresses_done_on_handoff_and_intermediate_wake_but_notifies_on_user_prompt_and_final_wake(
) {
    let mut pane = Pane::leading("team-notify-policy").await;
    pane.ui.app.settings.team_inline_wait_secs = 0;
    pane.ui.app.settings.team_wake = "each".into();
    pane.ui.proto.set_focused(false);
    let main = pane.main_id();

    // 1. Orchestrator delegates two executors and yields while both still run -> no Done notification.
    pane.call(
        "c1",
        "delegate",
        json!({ "tasks": ["First task", "Second task"] }),
    );
    let (w1, _) = pane.start_worker().await;
    let (w2, _) = pane.start_worker().await;
    let answer = pane.answer("c1").await;
    assert!(
        answer.contains("End your turn; reports wake you."),
        "{answer}"
    );

    pane.ui.proto.sent.borrow_mut().clear();
    pane.finish(&main, "Waiting on both executors.");
    pane.settle().await;
    let after_handoff = pane.ui.proto.sent.borrow().clone();
    assert!(
        !has_osc7501_done(&after_handoff) && !has_done_notification(&after_handoff),
        "handoff yield must not emit Done: {after_handoff:?}"
    );
    assert!(pane.ui.proto.is_working());

    // 2. User asks the orchestrator a direct question while executors are still running -> notifies Done.
    pane.enter("How does auth work?");
    let user_turn = pane.expect("turn.start").await;
    pane.daemon.reply(user_turn.id, json!({ "ok": true }));
    pane.settle().await;

    pane.ui.proto.sent.borrow_mut().clear();
    pane.finish(&main, "Auth uses signed tokens.");
    pane.settle().await;
    let after_user_q = pane.ui.proto.sent.borrow().clone();
    assert!(
        has_osc7501_done(&after_user_q) && has_done_notification(&after_user_q),
        "direct user question must notify Done even while executors run: {after_user_q:?}"
    );

    // 3. First executor finishes (waking orchestrator while second still runs) -> no Done notification.
    pane.finish(&w1, "First done.");
    let wake1 = pane.expect("turn.start").await;
    pane.daemon.reply(wake1.id, json!({ "ok": true }));
    pane.settle().await;

    pane.ui.proto.sent.borrow_mut().clear();
    pane.finish(&main, "Noted first, waiting on second.");
    pane.settle().await;
    let after_mid_wake = pane.ui.proto.sent.borrow().clone();
    assert!(
        !has_osc7501_done(&after_mid_wake) && !has_done_notification(&after_mid_wake),
        "intermediate wake with another executor still running must not emit Done: {after_mid_wake:?}"
    );
    assert!(pane.ui.proto.is_working());

    // 4. Last executor finishes -> orchestrator summarizes -> notifies Done once.
    pane.finish(&w2, "Second done.");
    let wake2 = pane.expect("turn.start").await;
    pane.daemon.reply(wake2.id, json!({ "ok": true }));
    pane.settle().await;

    pane.ui.proto.sent.borrow_mut().clear();
    pane.finish(&main, "All tasks complete.");
    pane.settle().await;
    let after_final = pane.ui.proto.sent.borrow().clone();
    assert!(
        has_osc7501_done(&after_final) && has_done_notification(&after_final),
        "final wake after last executor must notify Done: {after_final:?}"
    );

    history::forget_session(w1);
    history::forget_session(w2);
}

#[tokio::test]
async fn team_notifies_when_executor_question_is_forwarded_to_user() {
    let mut pane = Pane::leading("team-notify-question").await;
    pane.ui.app.settings.team_inline_wait_secs = 0;
    pane.ui.proto.set_focused(false);
    let main = pane.main_id();

    pane.call("c1", "delegate", json!({ "tasks": ["Ask when unsure"] }));
    let (worker, _) = pane.start_worker().await;
    pane.answer("c1").await;
    pane.finish(&main, "Waiting.");
    pane.settle().await;

    // Executor asks a question; orchestrator wakes and relays it to the user without answering the executor.
    let question = json!({ "request": {
        "id": "q1",
        "status": "pending",
        "kind": "question",
        "isUserInput": true,
        "title": "Pick database",
        "questions": [{ "id": "db", "question": "Postgres or SQLite?", "options": [] }],
    } });
    pane.daemon
        .event(&worker, "runtime_request.updated", question);
    let wake = pane.expect("turn.start").await;
    pane.daemon.reply(wake.id, json!({ "ok": true }));
    pane.settle().await;

    pane.ui.proto.sent.borrow_mut().clear();
    pane.finish(&main, "Do you prefer Postgres or SQLite?");
    pane.settle().await;
    let after_relay = pane.ui.proto.sent.borrow().clone();
    assert!(
        has_osc7501_done(&after_relay) && has_done_notification(&after_relay),
        "relaying an unanswered executor question to the user must notify: {after_relay:?}"
    );

    history::forget_session(worker);
}

#[tokio::test]
async fn team_approval_returns_to_working_and_held_team_clears_working() {
    let mut pane = Pane::leading("team-notify-approval").await;
    pane.ui.app.settings.team_inline_wait_secs = 0;
    pane.ui.proto.set_focused(false);
    let main = pane.main_id();

    pane.call("c1", "delegate", json!({ "tasks": ["Run build"] }));
    let (worker, _) = pane.start_worker().await;
    pane.answer("c1").await;
    pane.finish(&main, "Waiting.");
    pane.settle().await;
    assert!(pane.ui.proto.is_working());

    // Executor asks for an approval -> Blocked.
    let approval = json!({ "request": {
        "id": "a1", "status": "pending", "kind": "command", "title": "Run cargo test",
    } });
    pane.daemon
        .event(&worker, "runtime_request.updated", approval);
    pane.settle().await;
    assert!(pane.ui.proto.is_blocked());

    // User approves -> returns to Working (not Idle) because the executor is still running.
    pane.key(KeyCode::Char('y'), NONE);
    let resp = pane.expect("request.respond").await;
    pane.daemon.reply(resp.id, json!({ "ok": true }));
    let resolved = json!({ "request": {
        "id": "a1", "status": "resolved", "kind": "command", "title": "Run cargo test",
    } });
    pane.daemon
        .event(&worker, "runtime_request.updated", resolved);
    pane.settle().await;
    assert!(pane.ui.proto.is_working());

    // If the orchestrator is held and the executor finishes without waking it, Working clears cleanly.
    pane.ui.app.team.held = true;
    pane.finish(&worker, "Build passed.");
    pane.settle().await;
    assert!(!pane.ui.proto.is_working());

    history::forget_session(worker);
}

#[tokio::test]
async fn viewer_pane_does_not_emit_osc7501_done() {
    let mut pane = Pane::ready("team-viewer-no-done").await;
    pane.ui.app.role = PaneRole::Viewer;
    pane.ui.app.session_id = "viewed-worker".into();
    pane.ui.app.is_running = true;
    pane.ui.proto.set_focused(false);

    pane.ui.proto.sent.borrow_mut().clear();
    pane.finish("viewed-worker", "Step done.");
    pane.settle().await;
    let after_turn = pane.ui.proto.sent.borrow().clone();
    assert!(
        !has_osc7501_done(&after_turn) && !has_done_notification(&after_turn),
        "viewer turn.completed must not emit Done: {after_turn:?}"
    );
    assert!(
        after_turn.contains("\x1b]7501;state=idle"),
        "{after_turn:?}"
    );

    pane.ui.proto.sent.borrow_mut().clear();
    pane.daemon
        .event("viewed-worker", "session.closed", json!({}));
    pane.settle().await;
    let after_close = pane.ui.proto.sent.borrow().clone();
    assert!(
        !has_osc7501_done(&after_close) && !has_done_notification(&after_close),
        "viewer session.closed must not emit Done: {after_close:?}"
    );
    assert!(
        after_close.contains("\x1b]7501;state=clear"),
        "{after_close:?}"
    );
}
