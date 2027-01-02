//! Conversations with a scripted daemon over a real socket, driven by key presses.

use super::team_tests::with_worker;
use super::*;
use crate::ui::overlays::team_model;
use ratatui::style::Color;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

pub(super) struct Request {
    pub(super) id: u64,
    pub(super) params: Value,
}

pub(super) struct FakeDaemon {
    pub(super) socket: std::path::PathBuf,
    requests: mpsc::UnboundedReceiver<Value>,
    replies: mpsc::UnboundedSender<Option<Value>>,
    /// Calls that came while another was expected, for tests in which several run at a time.
    pub(super) kept: Option<Vec<Value>>,
}

impl FakeDaemon {
    pub(super) fn listen(socket: &std::path::Path) -> Self {
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket).unwrap();
        let (requests_tx, requests) = mpsc::unbounded_channel();
        let (replies, mut replies_rx) = mpsc::unbounded_channel::<Option<Value>>();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                loop {
                    tokio::select! {
                        Ok(Some(line)) = lines.next_line() => {
                            let _ = requests_tx.send(serde_json::from_str(&line).unwrap());
                        }
                        reply = replies_rx.recv() => match reply {
                            Some(Some(frame)) => {
                                write.write_all(format!("{frame}\n").as_bytes()).await.unwrap();
                            }
                            // Drop this connection and wait for the next one.
                            Some(None) => break,
                            None => return,
                        },
                    }
                }
            }
        });
        Self {
            socket: socket.to_path_buf(),
            requests,
            replies,
            kept: None,
        }
    }

    /// Whether `method` was called and kept.
    pub(super) fn has(&mut self, method: &str) -> bool {
        let kept = self.kept.get_or_insert_default();
        while let Ok(request) = self.requests.try_recv() {
            kept.push(request);
        }
        kept.iter().any(|r| r["method"] == method)
    }

    /// The next call of `method`. Other calls get an error, so what they ask for stays unknown.
    pub(super) async fn expect(&mut self, method: &str) -> Request {
        let as_request = |request: &Value| Request {
            id: request["id"].as_u64().unwrap(),
            params: request["params"].clone(),
        };
        if let Some(kept) = &mut self.kept {
            if let Some(at) = kept.iter().position(|r| r["method"] == method) {
                return as_request(&kept.remove(at));
            }
        }
        let wait = async {
            loop {
                let request = self.requests.recv().await.unwrap();
                if request["method"] == method {
                    return as_request(&request);
                }
                match &mut self.kept {
                    Some(kept) => kept.push(request),
                    None => self.fail(as_request(&request).id, "not scripted"),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .unwrap_or_else(|_| panic!("no {method} call"))
    }

    pub(super) fn reply(&self, id: u64, result: Value) {
        let _ = self
            .replies
            .send(Some(json!({ "id": id, "result": result })));
    }

    pub(super) fn fail(&self, id: u64, message: &str) {
        let _ = self.replies.send(Some(
            json!({ "id": id, "error": { "code": -32000, "message": message } }),
        ));
    }

    pub(super) fn event(&self, session_id: &str, event: &str, payload: Value) {
        let _ = self.replies.send(Some(
            json!({ "event": event, "sessionId": session_id, "payload": payload }),
        ));
    }

    pub(super) fn drop_connection(&self) {
        let _ = self.replies.send(None);
    }

    /// Methods called since the last look, once the UI has gone quiet.
    pub(super) fn called(&mut self) -> Vec<String> {
        let mut requests = self.kept.as_mut().map(std::mem::take).unwrap_or_default();
        while let Ok(request) = self.requests.try_recv() {
            requests.push(request);
        }
        let method = |r: Value| r["method"].as_str().unwrap().to_string();
        requests.into_iter().map(method).collect()
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

pub(super) struct Pane {
    pub(super) ui: Ui,
    internal: mpsc::UnboundedReceiver<InternalMsg>,
    events: mpsc::UnboundedReceiver<BridgeEvent>,
    pub(super) daemon: FakeDaemon,
}

impl Pane {
    /// A terminal that has just asked for its session.
    pub(super) fn open(name: &str) -> Self {
        let socket =
            std::env::temp_dir().join(format!("eixo-flow-{name}-{}.sock", std::process::id()));
        let daemon = FakeDaemon::listen(&socket);
        let client = BridgeClient::new(socket);
        let events = client.events();
        let (tx, internal) = mpsc::unbounded_channel();
        let mut app = AppState::new("/tmp".into(), "claudeAgent".into(), "claude".into());
        // The tests answer at once.
        app.settings.request_card_click_guard_ms = 0;
        app.settings.mode_switch_debounce_ms = 0;
        let mut ui = Ui {
            app,
            client,
            tx,
            proto: TerminalProto::new(None, false),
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
        ui.load_plugins();
        let params = session_params(&ui.app);
        let request = ui.app.begin_session_request();
        let (client, tx) = (ui.client.clone(), ui.tx.clone());
        tokio::spawn(async move {
            let info = attach_or_create_session(&client, params).await;
            let _ = tx.send(InternalMsg::SessionReady { request, info });
        });
        Self {
            ui,
            internal,
            events,
            daemon,
        }
    }

    /// A terminal with an idle session.
    pub(super) async fn ready(name: &str) -> Self {
        let mut pane = Self::open(name);
        let create = pane.daemon.expect("session.create").await;
        pane.daemon.reply(create.id, session(name));
        pane.settle().await;
        pane
    }

    /// Handles everything that arrives until nothing has for a moment.
    pub(super) async fn settle(&mut self) {
        let quiet = Duration::from_millis(60);
        loop {
            let due = self.ui.next_due();
            tokio::select! {
                Some(msg) = self.internal.recv() => self.ui.on_internal(msg),
                Some(ev) = self.events.recv() => {
                    self.ui.on_bridge_event(ev);
                }
                _ = tokio::time::sleep_until(due.unwrap_or_else(Instant::now).into()), if due.is_some() => {
                    self.ui.run_due();
                }
                _ = tokio::time::sleep(quiet) => return,
            }
        }
    }

    pub(super) fn enter(&mut self, text: &str) {
        self.ui.app.set_composer_text(text);
        self.ui
            .on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }

    pub(super) fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.ui.on_key(KeyEvent::new(code, modifiers));
    }

    pub(super) fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.key(KeyCode::Char(c), KeyModifiers::NONE);
        }
    }

    pub(super) fn prompts(&self) -> Vec<&str> {
        let turns = self.ui.app.turns.iter();
        turns.map(|t| t.user_prompt.as_str()).collect()
    }

    fn queued(&self) -> Vec<&str> {
        let queue = self.ui.app.queued_prompts.iter();
        queue.map(|q| q.text.as_str()).collect()
    }

    /// Draws what the user sees, and returns the text of each cell.
    fn draw(&mut self, width: u16, height: u16) -> ratatui::backend::TestBackend {
        use ratatui::backend::TestBackend;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        self.ui.on_screen(|ui| {
            let (app, kitty) = (&mut ui.app, &mut ui.kitty);
            let draw = |f: &mut ratatui::Frame| ui.areas = Some(render_app(f, app, kitty));
            terminal.draw(draw).unwrap();
        });
        terminal.backend().clone()
    }

    pub(super) fn screen(&mut self, width: u16, height: u16) -> String {
        self.draw(width, height).to_string()
    }

    /// Clicks the first matching control, skipping text echoed in a toast.
    pub(super) fn click(&mut self, text: &str, width: u16, height: u16) {
        let backend = self.draw(width, height);
        let buffer = backend.buffer();
        let toast = self
            .ui
            .areas
            .as_ref()
            .unwrap()
            .ui_hits
            .iter()
            .find(|r| r.hit == UiHit::DismissToast);
        let starts_at = |x: u16, y: u16| {
            if toast.is_some_and(|r| r.contains(x, y)) {
                return false;
            }
            let row = (x..width).map(|x| buffer[(x, y)].symbol());
            row.collect::<String>().starts_with(text)
        };
        let mut cells = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        let found = cells.find(|(x, y)| starts_at(*x, *y));
        let (column, row) = found.unwrap_or_else(|| panic!("no {text:?} in\n{backend}"));
        self.mouse(MouseEventKind::Down(MouseButton::Left), column, row);
        self.mouse(MouseEventKind::Up(MouseButton::Left), column, row);
    }

    pub(super) fn mouse(&mut self, kind: MouseEventKind, column: u16, row: u16) {
        self.ui.on_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }

    pub(super) fn toast(&self) -> &str {
        self.ui.app.active_toast().unwrap_or("")
    }
}

pub(super) fn session(id: &str) -> Value {
    json!({
        "sessionId": id, "driver": "claudeAgent", "oscApp": "claude", "displayName": "Claude",
        "cwd": "/tmp", "model": "claude-haiku-5-5",
        "interactionMode": "default", "runtimeMode": "full-access",
    })
}

pub(super) fn running(id: &str) -> Value {
    let mut info = session(id);
    info["isRunning"] = true.into();
    info
}

#[tokio::test]
async fn a_prompt_typed_while_the_session_opens_is_sent_when_it_is_ready() {
    let mut pane = Pane::open("flow-early");
    pane.enter("hello");
    assert_eq!(pane.queued(), ["hello"]);
    assert!(pane.prompts().is_empty());

    let create = pane.daemon.expect("session.create").await;
    pane.daemon.reply(create.id, session("flow-early"));
    pane.settle().await;

    let turn = pane.daemon.expect("turn.start").await;
    assert_eq!(turn.params["text"], "hello");
    assert_eq!(turn.params["uiTurn"], 1);
    assert_eq!(pane.prompts(), ["hello"]);
    assert!(pane.queued().is_empty());
}

#[tokio::test]
async fn a_harness_that_is_not_running_starts_while_a_prompt_is_typed() {
    let cold = |id| {
        let mut info = session(id);
        info["harnessState"] = "cold".into();
        info
    };
    // Typed before there is a session to start it for.
    let mut pane = Pane::open("flow-warm");
    pane.type_text("fix");
    let create = pane.daemon.expect("session.create").await;
    assert_eq!(pane.daemon.called(), Vec::<String>::new());
    pane.daemon.reply(create.id, cold("flow-warm"));
    pane.settle().await;
    let warm = pane.daemon.expect("session.warm").await;
    assert_eq!(warm.params["sessionId"], "flow-warm");
    pane.type_text(" it");
    pane.settle().await;
    let warms = |called: Vec<String>| called.iter().filter(|m| *m == "session.warm").count();
    assert_eq!(warms(pane.daemon.called()), 0, "once is enough");

    let warm = json!({ "harnessState": "warm" });
    pane.daemon.event("flow-warm", "session.status", warm);
    pane.settle().await;
    pane.type_text(" now");
    pane.ui.app.clear_composer();
    let reaped = json!({ "harnessState": "reaped" });
    pane.daemon.event("flow-warm", "session.status", reaped);
    pane.settle().await;
    pane.type_text("/model");
    pane.settle().await;
    let called = pane.daemon.called();
    assert_eq!(warms(called), 0, "a command needs no harness");
    pane.ui.app.clear_composer();
    pane.type_text("n");
    pane.daemon.expect("session.warm").await;
}

#[tokio::test]
async fn the_queue_goes_on_after_a_command_that_starts_no_turn() {
    let mut pane = Pane::ready("flow-queue").await;
    pane.enter("first");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    pane.enter("/plan");
    pane.enter("second");
    pane.enter("third");
    assert_eq!(pane.queued(), ["/plan", "second", "third"]);

    pane.daemon.event(
        "flow-queue",
        "turn.completed",
        json!({ "status": "completed" }),
    );
    pane.settle().await;
    assert_eq!(pane.prompts(), ["first", "second"]);
    assert_eq!(pane.queued(), ["third"]);
    let mode = pane.daemon.expect("mode.set").await;
    assert_eq!(mode.params["interactionMode"], "plan");
    pane.settle().await;
    assert!(!pane.daemon.called().contains(&"turn.start".into()));
    pane.daemon
        .reply(mode.id, json!({ "ok": true, "interactionMode": "plan" }));
    assert_eq!(
        pane.daemon.expect("turn.start").await.params["text"],
        "second"
    );
}

#[tokio::test]
async fn the_queue_goes_on_after_a_compaction() {
    let id = "flow-compact-queue";
    let mut pane = Pane::ready(id).await;
    pane.enter("first");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    let done = json!({ "status": "completed" });
    pane.daemon.event(id, "turn.completed", done.clone());
    pane.settle().await;

    // The harness has nothing to compact, so no turn follows.
    pane.enter("/compact");
    let compact = pane.daemon.expect("session.compact").await;
    pane.enter("second");
    assert_eq!(pane.queued(), ["second"]);
    let refused = json!({ "ok": false, "message": "Nothing to compact" });
    pane.daemon.reply(compact.id, refused);
    pane.settle().await;
    let turn = pane.daemon.expect("turn.start").await;
    assert_eq!(turn.params["text"], "second");
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    pane.daemon.event(id, "turn.completed", done);
    pane.settle().await;

    // It compacts, and only then says that it is done.
    pane.enter("/compact");
    let compact = pane.daemon.expect("session.compact").await;
    let status = json!({ "harnessState": "running" });
    pane.daemon.event(id, "session.status", status);
    let started = json!({ "ok": true, "message": "Compaction started." });
    pane.daemon.reply(compact.id, started);
    pane.settle().await;
    let activity = pane.ui.app.effective_activity();
    assert_eq!(activity, ActivityState::Compacting);
    pane.key(KeyCode::Esc, KeyModifiers::NONE);
    pane.daemon.expect("turn.interrupt").await;
    pane.enter("third");
    assert_eq!(pane.queued(), ["third"]);
    let stopped = json!({ "status": "interrupted" });
    pane.daemon.event(id, "turn.completed", stopped);
    pane.settle().await;
    assert_eq!(pane.ui.app.turns[1].status, "completed");
    pane.enter("");
    assert_eq!(pane.prompts(), ["first", "second", "third"]);
}

#[tokio::test]
async fn a_compaction_that_was_stopped_or_failed_keeps_the_queue_and_says_why() {
    let id = "flow-compact-stop";
    let mut pane = Pane::ready(id).await;
    pane.enter("/compact");
    let compact = pane.daemon.expect("session.compact").await;
    pane.key(KeyCode::Esc, KeyModifiers::NONE);
    pane.daemon.expect("turn.interrupt").await;
    pane.enter("later");
    // Enter in an empty composer sends the queue, but the bridge would refuse it now.
    pane.enter("");
    assert_eq!(pane.queued(), ["later"]);
    let stopped = json!({ "status": "interrupted", "abortedBeforeStart": true });
    pane.daemon.event(id, "turn.completed", stopped);
    pane.settle().await;
    let answer = json!({ "ok": false, "message": "Compaction was stopped." });
    pane.daemon.reply(compact.id, answer);
    pane.settle().await;
    assert_eq!(pane.queued(), ["later"]);

    pane.enter("");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    let done = json!({ "status": "completed" });
    pane.daemon.event(id, "turn.completed", done);
    pane.settle().await;
    pane.enter("/compact");
    let compact = pane.daemon.expect("session.compact").await;
    pane.daemon.reply(compact.id, json!({ "ok": true }));
    pane.settle().await;
    let failed = json!({ "status": "failed", "failure": { "message": "overloaded" } });
    pane.daemon.event(id, "turn.completed", failed);
    pane.settle().await;
    assert_eq!(pane.toast(), "Compaction failed: overloaded");
    assert_eq!(pane.ui.app.turns[0].status, "completed");
}

#[tokio::test]
async fn a_lost_connection_ends_a_compaction_too() {
    let mut pane = Pane::ready("flow-compact-drop").await;
    pane.enter("/compact");
    let compact = pane.daemon.expect("session.compact").await;
    pane.daemon.reply(compact.id, json!({ "ok": true }));
    pane.settle().await;
    pane.daemon.drop_connection();
    pane.settle().await;
    pane.enter("next");
    let create = pane.daemon.expect("session.create").await;
    pane.daemon.reply(create.id, session("flow-compact-drop"));
    pane.settle().await;
    assert_eq!(
        pane.daemon.expect("turn.start").await.params["text"],
        "next"
    );
}

#[tokio::test]
async fn a_late_answer_does_not_replace_the_session_the_user_moved_on_to() {
    let mut pane = Pane::open("flow-late");
    let slow = pane.daemon.expect("session.create").await;
    pane.enter("/harness codex");
    // Commands wait too, so the switch can only come from a newer request.
    assert_eq!(pane.queued(), ["/harness codex"]);
    pane.ui.app.queued_prompts.clear();
    start_new_session(&mut pane.ui.app, &pane.ui.client, &pane.ui.tx);
    let newer = pane.daemon.expect("session.create").await;
    pane.daemon.reply(newer.id, session("flow-newer"));
    pane.settle().await;
    pane.daemon.reply(slow.id, session("flow-late"));
    pane.settle().await;

    assert_eq!(pane.ui.app.session_id, "flow-newer");
    assert_eq!(pane.ui.app.session_state, SessionState::Live);
    let closed = pane.daemon.expect("session.close").await;
    assert_eq!(closed.params["sessionId"], "flow-late");
}

#[tokio::test]
async fn a_prompt_retries_when_the_session_could_not_be_opened() {
    let mut pane = Pane::open("flow-retry");
    let create = pane.daemon.expect("session.create").await;
    pane.daemon.fail(create.id, "signed out");
    pane.settle().await;
    assert_eq!(pane.ui.app.session_state, SessionState::Failed);
    assert!(pane.toast().contains("signed out"));

    pane.enter("hello");
    assert_eq!(pane.queued(), ["hello"]);
    let info = pane.daemon.expect("daemon.info").await;
    pane.daemon.reply(info.id, json!({ "pid": 1 }));
    let create = pane.daemon.expect("session.create").await;
    pane.daemon.reply(create.id, session("flow-retry"));
    pane.settle().await;
    assert_eq!(
        pane.daemon.expect("turn.start").await.params["text"],
        "hello"
    );
}

#[tokio::test]
async fn why_the_daemon_did_not_start_stays_on_screen() {
    let mut pane = Pane::open("flow-no-daemon");
    pane.daemon.expect("session.create").await;
    let client = pane.ui.client.clone();
    pane.ui.client = BridgeClient::new("/dev/null/no.sock".into());
    let params = session_params(&pane.ui.app);
    pane.ui.connect(params);
    pane.settle().await;
    pane.ui.app.status_toast = None;
    let has_reason = |screen: &str| {
        let reason = ["could not be opened", "create lock dir", "daemon.log"];
        reason.iter().all(|part| screen.contains(part)) && !screen.contains("eixo ready")
    };
    let screen = pane.screen(200, 30);
    assert!(has_reason(&screen), "{screen}");

    // Neither does the next attempt hide it.
    pane.enter("hello");
    assert!(has_reason(&pane.screen(200, 30)));
    pane.ui.client = client;
    pane.ui.app.reconnecting_bridge = false;
    spawn_bridge_reconnect(&mut pane.ui.app, &pane.ui.client, &pane.ui.tx);
    let create = pane.daemon.expect("session.create").await;
    pane.daemon.reply(create.id, session("flow-no-daemon"));
    pane.settle().await;
    assert!(!pane.screen(200, 30).contains("could not be opened"));
}

#[tokio::test]
async fn the_prompt_of_the_command_line_goes_to_the_composer_if_a_model_is_to_be_chosen() {
    for alone in [false, true] {
        let mut pane = Pane::open("flow-ambiguous");
        let prompt = QueuedPrompt::new("from the shell".into(), Vec::new());
        pane.ui.app.queued_prompts.push(prompt);
        pane.ui.app.team.without_user = alone;
        let create = pane.daemon.expect("session.create").await;
        let mut info = session("flow-ambiguous");
        info["ambiguousModels"] = json!([
            { "slug": "one", "name": "One" }, { "slug": "two", "name": "Two" },
        ]);
        pane.daemon.reply(create.id, info);
        pane.settle().await;
        assert!(pane.prompts().is_empty());
        if alone {
            let error = pane.ui.outcome().unwrap().unwrap_err();
            assert!(error.contains("one, two"), "{error}");
        } else {
            assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Model));
            assert_eq!(pane.ui.app.composer_text, "from the shell");
        }
    }
}

#[tokio::test]
async fn a_prompt_refused_because_a_turn_is_running_goes_back_to_the_queue() {
    let mut pane = Pane::ready("flow-busy").await;
    pane.enter("hello");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.fail(turn.id, "A turn is already running");
    pane.settle().await;
    assert!(pane.prompts().is_empty());
    assert_eq!(pane.queued(), ["hello"]);
    assert!(pane.ui.app.is_running);
}

#[tokio::test]
async fn a_turn_survives_a_lost_connection_only_if_the_daemon_still_runs_it() {
    for (name, survives) in [("flow-drop-a", true), ("flow-drop-b", false)] {
        let mut pane = Pane::ready(name).await;
        pane.enter("hello");
        let turn = pane.daemon.expect("turn.start").await;
        pane.daemon.reply(turn.id, json!({ "ok": true }));
        pane.daemon.event(
            name,
            "tool.updated",
            json!({ "summary": { "id": "c1", "itemType": "command_execution", "status": "running" } }),
        );
        pane.settle().await;
        pane.enter("next");

        pane.daemon.drop_connection();
        pane.settle().await;
        assert_eq!(pane.ui.app.session_state, SessionState::Opening);
        let info = pane.daemon.expect("daemon.info").await;
        pane.daemon.reply(info.id, json!({ "pid": 1 }));
        let attach = pane.daemon.expect("session.attach").await;
        let state = if survives {
            running(name)
        } else {
            session(name)
        };
        pane.daemon.reply(
            attach.id,
            json!({ "ok": true, "attached": true, "session": state }),
        );
        pane.settle().await;

        assert_eq!(pane.ui.app.session_state, SessionState::Live);
        assert_eq!(pane.ui.app.is_running, survives);
        assert_eq!(pane.prompts(), ["hello"]);
        assert_eq!(pane.queued(), ["next"]);
        let status = pane.ui.app.turns[0].status.as_str();
        assert_eq!(status, if survives { "running" } else { "failed" });
        assert_eq!(pane.ui.app.turns[0].tools[0].status, status);
    }
}

#[tokio::test]
async fn joining_a_session_shows_the_approval_it_waits_for() {
    let mut pane = Pane::open("flow-join");
    let create = pane.daemon.expect("session.create").await;
    let mut info = running("flow-join");
    info["pendingRequests"] = json!([{
        "id": "r1", "status": "pending", "requestKind": "command", "prompt": "rm -r build",
    }]);
    pane.daemon.reply(create.id, info);
    pane.settle().await;
    assert_eq!(pane.ui.app.pending_requests.len(), 1);
    assert_eq!(pane.ui.app.pending_requests[0].prompt, "rm -r build");
    assert_eq!(pane.ui.app.activity, ActivityState::Waiting);
}

#[tokio::test]
async fn a_running_turn_is_not_left_behind_by_a_switch() {
    let mut pane = Pane::ready("flow-stay").await;
    pane.enter("hello");
    pane.settle().await;
    pane.daemon.called();
    let entry = SessionIndexEntry {
        session_id: "other".into(),
        harness: "claudeAgent".into(),
        ..Default::default()
    };
    let (client, tx) = (pane.ui.client.clone(), pane.ui.tx.clone());
    let app = &mut pane.ui.app;
    resume_entry(app, entry, &client, &tx);
    start_new_session(app, &client, &tx);
    trigger_switch_harness(app, "codex".into(), None, true, &client, &tx);
    pane.settle().await;
    assert!(pane.toast().contains("Stop the active turn first"));
    assert_eq!(pane.daemon.called(), Vec::<String>::new());
    assert_eq!(pane.ui.app.session_id, "flow-stay");
}

#[tokio::test]
async fn a_failed_switch_leaves_the_session_usable() {
    let mut pane = Pane::ready("flow-switch").await;
    pane.enter("/harness codex");
    let switch = pane.daemon.expect("session.switchHarness").await;
    pane.enter("hello");
    assert_eq!(pane.queued(), ["hello"]);
    pane.daemon.fail(switch.id, "codex is not installed");
    pane.settle().await;
    assert!(pane.toast().contains("codex is not installed"));
    assert_eq!(pane.ui.app.driver, "claudeAgent");
    assert_eq!(pane.ui.app.session_state, SessionState::Live);
    assert_ne!(pane.ui.app.conn_status, "Connecting");
    assert!(!pane.ui.app.effective_activity().is_active());
    // The prompt was meant for the other harness, so it waits for another Enter.
    assert_eq!(pane.queued(), ["hello"]);
    pane.enter("");
    assert_eq!(
        pane.daemon.expect("turn.start").await.params["text"],
        "hello"
    );
}

/// A pane on Claude Code that knows of these harnesses.
async fn picker_pane(id: &str, harnesses: &[&str]) -> Pane {
    let mut pane = Pane::ready(id).await;
    let list = pane.daemon.expect("driver.list").await;
    let found: Vec<_> = harnesses
        .iter()
        .map(|kind| json!({ "kind": kind, "installed": true, "configured": true }))
        .collect();
    pane.daemon.reply(list.id, json!({ "drivers": found }));
    pane.settle().await;
    pane.ui.app.models = serde_json::from_value(json!([
        { "slug": "claude-haiku-5-5", "name": "Claude Haiku 5.5" },
        { "slug": "claude-opus-5-5", "name": "Claude Opus 5.5" },
    ]))
    .unwrap();
    pane
}

fn session_changes(pane: &mut Pane) -> Vec<String> {
    let changes = ["session.switchHarness", "model.select"];
    let called = pane.daemon.called().into_iter();
    called.filter(|m| changes.contains(&m.as_str())).collect()
}

#[tokio::test]
async fn toasts_leave_the_footer_and_composer_clickable() {
    for (w, h) in [(40, 24), (160, 50)] {
        let mut pane = Pane::ready(&format!("toast-{w}")).await;
        pane.ui.app.set_permission_mode(PermissionMode::Edits);
        let before = pane.draw(w, h);
        let composer = pane.ui.areas.as_ref().unwrap().composer;
        pane.ui.app.set_toast("Copied\n\x1b[31mselection");
        let after = pane.draw(w, h);
        let areas = pane.ui.areas.as_ref().unwrap();
        assert_eq!(areas.composer, composer);
        for y in composer.y..h {
            for x in 0..w {
                assert_eq!(before.buffer()[(x, y)], after.buffer()[(x, y)]);
            }
        }
        let hit = |kind| areas.ui_hits.iter().find(|r| r.hit == kind).unwrap().area;
        let toast = hit(UiHit::DismissToast);
        assert_eq!((toast.right(), toast.y), (w - 1, 0));
        let mode = hit(UiHit::OpenMode);
        assert_eq!(
            (mode.right(), mode.bottom()),
            (composer.right() - 1, composer.bottom())
        );
        assert!(hit(UiHit::OpenModel).y >= composer.bottom());
        pane.click("Edits", w, h);
        assert_eq!(pane.ui.app.overlay, Overlay::Mode);
        assert!(pane.screen(w, h).contains("Copied selection"));
        pane.mouse(MouseEventKind::Down(MouseButton::Left), toast.x, toast.y);
        pane.mouse(MouseEventKind::Up(MouseButton::Left), toast.x, toast.y);
        assert_eq!(pane.ui.app.overlay, Overlay::Mode);
        assert!(pane.toast().is_empty());
    }
}

#[tokio::test]
async fn fast_is_live_in_the_footer_and_staged_in_the_model_picker() {
    for (w, h) in [(40, 24), (160, 50)] {
        let mut pane = picker_pane(&format!("fast-{w}"), &["claudeAgent"]).await;
        pane.ui.app.option_descriptors = serde_json::from_value(json!([
            {"type":"boolean", "id":"fastMode", "label":"Fast"}
        ]))
        .unwrap();
        pane.ui.app.set_toast("Copied");
        let screen = pane.draw(w, h);
        let bolt = pane
            .ui
            .areas
            .as_ref()
            .unwrap()
            .ui_hits
            .iter()
            .find(|r| r.hit == UiHit::ToggleFast)
            .unwrap()
            .area;
        let pos = (bolt.x, bolt.y);
        let cell = &screen.buffer()[pos];
        assert!(cell.symbol().contains('⚡') && cell.symbol().contains('\u{338}'));
        assert_eq!(cell.fg, pane.ui.app.theme.muted);
        pane.click("⚡", w, h);
        let set = pane.daemon.expect("model.select").await;
        assert_eq!(set.params["speed"], "fast");
        pane.daemon.reply(set.id, json!({"speed":"fast"}));
        pane.settle().await;
        assert_eq!(pane.toast(), "Copied");
        assert_eq!(pane.draw(w, h).buffer()[pos].fg, pane.ui.app.theme.yellow);
        // On a model with two tiers a bar click still switches directly off.
        pane.ui.app.option_descriptors = serde_json::from_value(json!([
            {"type":"select","id":"serviceTier","label":"Speed","options":[
                {"id":"default","label":"Default"}, {"id":"priority","label":"Priority"},
                {"id":"ultrafast","label":"Ultrafast"}
            ]}
        ]))
        .unwrap();
        pane.click("⚡", w, h);
        let set = pane.daemon.expect("model.select").await;
        assert_eq!(set.params["speed"], "off");
        pane.daemon.reply(set.id, json!({"speed":"normal"}));
        pane.settle().await;
        pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
        pane.click("Fast off", w, h);
        assert!(pane.screen(w, h).contains("Fast on"));
        assert_eq!(pane.ui.app.speed.as_deref(), Some("normal"));
        pane.key(KeyCode::Down, KeyModifiers::NONE);
        assert!(!pane.screen(w, h).contains("Fast on"));
        assert!(!pane
            .ui
            .areas
            .as_ref()
            .unwrap()
            .ui_hits
            .iter()
            .any(|r| r.hit == UiHit::OverlayCycleSpeed));
        pane.key(KeyCode::Char('f'), KeyModifiers::ALT);
        assert_eq!(resolve_picker_target(&pane.ui.app).unwrap().speed, None);
        pane.key(KeyCode::Up, KeyModifiers::NONE);
        assert!(session_changes(&mut pane).is_empty());
        pane.click("Apply", w, h);
        let set = pane.daemon.expect("model.select").await;
        assert_eq!(set.params["speed"], "fast");
        pane.daemon.reply(set.id, json!({"speed":"fast"}));
        pane.settle().await;
        assert_eq!(pane.draw(w, h).buffer()[pos].fg, pane.ui.app.theme.yellow);
    }
}

#[test]
fn service_tiers_follow_the_selected_model() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.models = serde_json::from_value(json!([
        {"slug":"one", "name":"One", "optionDescriptors":[
            {"type":"select","id":"serviceTier","label":"Speed","options":[
                {"id":"default","label":"Default"}, {"id":"priority","label":"Priority"},
                {"id":"custom","label":"Ultrafast"}
            ]}
        ]},
        {"slug":"two", "name":"Two"}
    ]))
    .unwrap();
    open_model_picker(&mut app);
    for speed in ["fast", "ultrafast", "off", "fast"] {
        cycle_picker_speed(&mut app);
        assert_eq!(
            resolve_picker_target(&app).unwrap().speed.as_deref(),
            Some(speed)
        );
    }
    app.overlay_selected = 1;
    assert_eq!(resolve_picker_target(&app).unwrap().speed, None);
}

#[tokio::test]
async fn the_picker_changes_the_session_once_and_only_when_it_closes() {
    let none = KeyModifiers::NONE;
    let mut pane = picker_pane("flow-picker", &["claudeAgent", "codex"]).await;
    pane.key(KeyCode::Char('a'), KeyModifiers::ALT);
    pane.key(KeyCode::Down, none);
    pane.key(KeyCode::Enter, none);
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Harness));
    let probe = pane.daemon.expect("driver.probe").await;
    assert_eq!(probe.params["driver"], "codex");
    pane.key(KeyCode::Tab, none);
    assert!(model_picker_rows(&pane.ui.app).is_empty());
    pane.daemon.reply(probe.id, codex_models());
    pane.settle().await;

    // The models are those of Codex, while the session is still on Claude.
    let selected = |pane: &Pane| selected_picker_model_slug(&pane.ui.app);
    assert_eq!(selected(&pane).as_deref(), Some("gpt-6-sol"));
    pane.key(KeyCode::Down, none);
    pane.key(KeyCode::Right, none);
    pane.key(KeyCode::Tab, none);
    let app = &pane.ui.app;
    let orchestrator = TeamRole::Orchestrator;
    assert_eq!(team_model(app, orchestrator).as_deref(), Some("gpt-6-luna"));
    assert_eq!(team_effort(app, orchestrator).as_deref(), Some("high"));
    assert_eq!(app.driver, "claudeAgent");
    pane.settle().await;
    assert_eq!(session_changes(&mut pane), Vec::<String>::new());

    pane.key(KeyCode::Esc, none);
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    let switch = pane.daemon.expect("session.switchHarness").await;
    assert_eq!(switch.params["driver"], "codex");
    assert_eq!(switch.params["model"], "gpt-6-luna");
    assert_eq!(switch.params["effort"], "high");

    // A session that is not open yet takes no other choice, but the picker can always be closed.
    pane.key(KeyCode::Char('a'), KeyModifiers::ALT);
    pane.key(KeyCode::Down, none);
    pane.key(KeyCode::Enter, none);
    pane.key(KeyCode::Enter, none);
    assert_eq!(pane.toast(), "Still connecting...");
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Harness));
    pane.key(KeyCode::Esc, none);
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert!(pane.toast().starts_with("Still connecting, so"));

    let mut info = session("flow-picker");
    info["driver"] = "codex".into();
    info["model"] = "gpt-6-luna".into();
    info["effort"] = "high".into();
    info["models"] = codex_models()["models"].clone();
    pane.daemon.reply(switch.id, info);
    pane.settle().await;
    assert_eq!(pane.ui.app.driver, "codex");
    assert_eq!(session_changes(&mut pane), Vec::<String>::new());

    // Going to another harness and back changes nothing. Neither does Enter on the one in use.
    pane.key(KeyCode::Char('a'), KeyModifiers::ALT);
    pane.key(KeyCode::Up, none);
    pane.key(KeyCode::Enter, none);
    assert!(pane.ui.app.picker_switches());
    pane.key(KeyCode::Down, none);
    pane.key(KeyCode::Enter, none);
    assert!(!pane.ui.app.picker_switches());
    pane.key(KeyCode::Enter, none);
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    pane.settle().await;
    assert_eq!(session_changes(&mut pane), Vec::<String>::new());

    // With the same harness, only the model changes.
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    pane.key(KeyCode::Up, none);
    pane.key(KeyCode::Enter, none);
    let select = pane.daemon.expect("model.select").await;
    assert_eq!(select.params["model"], "gpt-6-sol");
}

#[tokio::test]
async fn a_harness_cannot_be_chosen_during_a_turn() {
    let none = KeyModifiers::NONE;
    let mut pane = picker_pane("flow-picker-busy", &["claudeAgent", "codex"]).await;
    pane.enter("work");
    pane.key(KeyCode::Char('a'), KeyModifiers::ALT);
    pane.key(KeyCode::Down, none);
    pane.key(KeyCode::Enter, none);
    assert_eq!(pane.toast(), "Stop the active turn first (Esc)");
    assert!(!pane.ui.app.picker_switches());
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Harness));
    pane.key(KeyCode::Esc, none);
    pane.settle().await;
    assert_eq!(session_changes(&mut pane), Vec::<String>::new());
}

#[tokio::test]
async fn a_fork_keeps_the_turns_that_are_not_on_screen() {
    let mut pane = Pane::ready("flow-fork").await;
    let app = &mut pane.ui.app;
    for n in 1..=4 {
        let mut turn = TurnState::new(format!("t-{n}"), format!("prompt {n}"));
        turn.completed = true;
        app.turns.push(turn);
    }
    persist_session_sync(app).unwrap();
    app.turns.drain(..3);
    app.hidden_earlier_turns = 3;

    pane.enter("/fork");
    let fork = pane.daemon.expect("session.fork").await;
    pane.daemon.reply(fork.id, session("flow-forked"));
    pane.settle().await;
    history::flush_history_writer();
    assert_eq!(pane.ui.app.session_id, "flow-forked");
    assert_eq!(pane.ui.app.hidden_earlier_turns, 3);
    for id in ["flow-fork", "flow-forked"] {
        let (turns, _) = history::load_turns_windowed(id, 10).unwrap();
        assert_eq!(turns.len(), 4, "{id}");
    }
}

/// A finished turn in which one command ran, whose output only the daemon has.
fn worked_turn(n: usize) -> TurnState {
    let mut turn = TurnState::new(format!("t-{n}"), format!("prompt {n}"));
    turn.completed = true;
    turn.record_tool_in_timeline(&format!("tool-{n}"), None);
    turn.tools.push(ToolItemState {
        id: format!("tool-{n}"),
        status: "completed".into(),
        command: Some(format!("make step-{n}")),
        has_detail: true,
        ..Default::default()
    });
    turn
}

#[tokio::test]
async fn another_harness_gets_the_whole_conversation() {
    let mut pane = Pane::ready("flow-handoff").await;
    let app = &mut pane.ui.app;
    app.turns = (1..=12).map(worked_turn).collect();
    persist_session_sync(app).unwrap();
    app.turns.drain(..10);
    app.hidden_earlier_turns = 10;

    pane.enter("/harness codex");
    for n in (1..=12).rev() {
        let detail = pane.daemon.expect("item.detail").await;
        assert_eq!(detail.params["itemId"], format!("tool-{n}"));
        if n == 1 {
            // The daemon forgets the oldest ones.
            pane.daemon.fail(detail.id, "unknown item");
        } else {
            let output = format!("result {n}");
            pane.daemon
                .reply(detail.id, json!({ "item": { "output": output } }));
        }
    }
    let switch = pane.daemon.expect("session.switchHarness").await;
    let handoff = switch.params["transcriptSummary"].as_str().unwrap();
    for n in 1..=12 {
        assert!(handoff.contains(&format!("## Turn {n}\n\nUser: prompt {n}\n")));
        assert!(handoff.contains(&format!("Tool: make step-{n}\n")));
        let output = format!("<output>\nresult {n}\n</output>");
        assert_eq!(handoff.contains(&output), n > 1, "{n}: {handoff}");
    }
}

#[tokio::test]
async fn a_rewind_hands_over_the_turns_that_stay_and_no_other() {
    let mut pane = Pane::ready("flow-rewind-handoff").await;
    let app = &mut pane.ui.app;
    app.settings.handoff_output_chars = 0;
    app.daemon_supports_rewind = true;
    app.turns = (1..=4).map(worked_turn).collect();
    persist_session_sync(app).unwrap();
    app.turns.drain(..2);
    app.hidden_earlier_turns = 2;

    pane.enter("/rewind 1");
    let rewind = pane.daemon.expect("session.rewind").await;
    let handoff = rewind.params["keptTranscriptSummary"].as_str().unwrap();
    assert!(handoff.contains("## Turn 1\n") && handoff.contains("User: prompt 3"));
    assert!(!handoff.contains("prompt 4"), "{handoff}");
    assert!(!pane.daemon.called().contains(&"item.detail".into()));
}

#[tokio::test]
async fn text_after_a_command_that_takes_none_stays_in_the_draft() {
    let mut pane = Pane::ready("flow-text").await;
    pane.enter("/plan\nfix the parser");
    assert_eq!(pane.ui.app.composer_text, "fix the parser");
    pane.daemon.expect("mode.set").await;
    pane.enter("/new write a changelog");
    let create = pane.daemon.expect("session.create").await;
    pane.daemon.reply(create.id, session("flow-text-2"));
    pane.settle().await;
    assert_eq!(pane.ui.app.session_id, "flow-text-2");
    let closed = pane.daemon.expect("session.close").await;
    assert_eq!(closed.params["sessionId"], "flow-text");
    assert_eq!(pane.ui.app.composer_text, "write a changelog");
}

#[tokio::test]
async fn the_help_menu_has_every_command_and_runs_it() {
    let mut pane = Pane::ready("flow-help").await;
    let listed = filtered_help_items_for_app(&pane.ui.app, "");
    for spec in BUILTIN_SLASH_SPECS.iter().filter(|s| s.name != "help") {
        let command = format!("/{}", spec.name);
        let by_key = |id: &str| {
            crate::ui::keybindings::lookup_builtin_shortcut(id)
                .is_some_and(|key| key.slash_cmd == Some(command.as_str()))
        };
        assert!(
            listed
                .iter()
                .any(|e| e.key == command || e.label.contains(&command) || by_key(&e.id)),
            "{command} is not in /help"
        );
    }

    pane.enter("go");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.fail(turn.id, "overloaded");
    pane.settle().await;
    pane.enter("/help");
    pane.type_text("interrupted or failed");
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    pane.settle().await;
    pane.daemon.expect("turn.resume").await;
}

#[tokio::test]
async fn a_call_in_flight_fails_when_the_connection_ends() {
    let mut pane = Pane::ready("flow-call").await;
    let client = pane.ui.client.clone();
    let call = tokio::spawn(async move { client.call("skills.list", None).await });
    pane.daemon.expect("skills.list").await;
    pane.daemon.drop_connection();
    let result = tokio::time::timeout(Duration::from_secs(5), call).await;
    assert!(result.unwrap().unwrap().is_err());
}

#[tokio::test]
async fn a_file_opens_in_the_tui_when_the_open_hook_declines_it() {
    let mut pane = Pane::ready("flow-open").await;
    let file = std::env::temp_dir().join(format!("eixo-flow-open-{}.md", std::process::id()));
    std::fs::write(&file, "# Hello").unwrap();
    for (hook, opens_here) in [
        ("true {path}", false),
        ("exit 2", true),
        ("no-such-eixo", true),
    ] {
        let ui = &mut pane.ui;
        ui.app.overlay = Overlay::None;
        ui.app.settings.open_hook = hook.into();
        let req = OpenRequest::from_local_path(&file, None, false).unwrap();
        let outcome = dispatch_open_request_with_remote(req, &mut ui.app, &ui.proto, &ui.tx, false);
        assert_eq!(outcome, OpenOutcome::HostHook);
        let done = pane.internal.recv().await.unwrap();
        pane.ui.on_internal(done);
        assert_eq!(
            pane.ui.app.overlay == Overlay::DocDiff,
            opens_here,
            "{hook}"
        );
    }
    let _ = std::fs::remove_file(file);
}

#[tokio::test]
async fn an_approval_is_not_answered_by_someone_typing_a_message() {
    let mut pane = Pane::ready("flow-approve").await;
    pane.enter("clean up");
    let request = json!({ "request": {
        "id": "r1", "status": "pending", "requestKind": "command", "prompt": "rm -r build",
    } });
    pane.type_text("wait, wh");
    pane.daemon
        .event("flow-approve", "runtime_request.updated", request);
    pane.settle().await;
    pane.type_text("y not?");
    assert_eq!(pane.ui.app.composer_text, "wait, why not?");
    assert_eq!(pane.ui.app.pending_requests.len(), 1);

    pane.ui.app.last_typed_at = Instant::now().checked_sub(TYPING_PAUSE);
    pane.key(KeyCode::Char('y'), KeyModifiers::CONTROL);
    pane.ui.app.overlay = Overlay::Help;
    pane.type_text("y");
    assert_eq!(pane.ui.app.pending_requests.len(), 1);
    pane.ui.app.overlay = Overlay::None;
    pane.type_text("y");
    assert!(pane.ui.app.pending_requests.is_empty());
    let answer = pane.daemon.expect("request.respond").await;
    assert_eq!(answer.params["decision"], "accept");
    assert_eq!(pane.ui.app.composer_text, "wait, why not?");
}

#[tokio::test]
async fn an_answer_that_comes_after_the_turn_is_the_next_prompt() {
    let mut pane = Pane::ready("flow-late-answer").await;
    pane.enter("paint it");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    let request = json!({ "request": {
        "id": "r1", "status": "pending", "kind": "user_input",
        "questions": [{ "id": "0", "question": "Which color?",
            "options": [{ "label": "Red" }, { "label": "Blue" }] }],
    } });
    let session = "flow-late-answer";
    pane.daemon
        .event(session, "runtime_request.updated", request);
    let done = json!({ "status": "completed" });
    pane.daemon.event(session, "turn.completed", done);
    pane.settle().await;
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    let answer = pane.daemon.expect("request.respond").await;
    assert_eq!(answer.params["answers"]["0"], "Red");
    let late = json!({ "ok": true, "prompt": "Which color?\nRed" });
    pane.daemon.reply(answer.id, late);
    pane.settle().await;
    let turn = pane.daemon.expect("turn.start").await;
    assert_eq!(turn.params["text"], "Which color?\nRed");
}

#[tokio::test]
async fn stopping_a_turn_withdraws_its_approvals() {
    let mut pane = Pane::ready("flow-withdraw").await;
    pane.enter("clean up");
    let request = json!({ "request": { "id": "r1", "status": "pending", "prompt": "rm" } });
    let session = "flow-withdraw";
    pane.daemon
        .event(session, "runtime_request.updated", request);
    pane.settle().await;
    assert_eq!(pane.ui.app.pending_requests.len(), 1);
    let stopped = json!({ "status": "interrupted" });
    pane.daemon.event(session, "turn.completed", stopped);
    pane.settle().await;
    assert!(pane.ui.app.pending_requests.is_empty());
}

#[tokio::test]
async fn a_forced_stop_ends_the_tools_of_the_turn_too() {
    let mut pane = Pane::ready("flow-stop-tools").await;
    let id = "flow-stop-tools";
    pane.enter("go");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    for tool in ["build", "server"] {
        let running = json!({ "summary": { "id": tool, "itemType": "command_execution", "status": "running", "label": tool, "actionKind": "command" } });
        pane.daemon.event(id, "tool.updated", running);
    }
    let server =
        json!([{ "taskId": "t1", "kind": "command", "itemId": "server", "label": "server" }]);
    let stopped = json!({ "status": "interrupted", "backgroundTasks": server });
    pane.daemon.event(id, "turn.completed", stopped);
    pane.settle().await;
    let turn = pane.ui.app.turns.last().unwrap();
    let states: Vec<_> = turn.tools.iter().map(|t| t.status.as_str()).collect();
    assert_eq!(states, ["failed", "running"], "only the server runs on");
}

#[tokio::test]
async fn a_reload_that_cannot_start_leaves_the_tui_running() {
    let mut pane = Pane::ready("flow-reload").await;
    pane.enter("/reload");
    assert!(pane.ui.app.hot_reload_requested.is_some());
    assert!(!pane.ui.app.should_quit);
    let result = pane.ui.save_for_reload(None, "test".into());
    assert!(result.unwrap_err().contains("not executable"));
}

#[tokio::test]
async fn only_a_reload_that_the_user_types_takes_over_what_agents_may_do_from_the_file() {
    let mut pane = Pane::ready("flow-reload-files").await;
    let kept = |app: &AppState| {
        let snapshot = hot_reload::HotReloadSnapshot::capture(app, None, "test".into());
        snapshot.settings.is_some()
    };
    assert!(kept(&pane.ui.app), "a new build must not lift a limit");
    pane.enter("/reload");
    assert!(!kept(&pane.ui.app));
}

#[tokio::test]
async fn stashing_a_second_draft_swaps_it_with_the_first() {
    let mut pane = Pane::ready("flow-stash").await;
    let app = &mut pane.ui.app;
    app.set_composer_text("one");
    stash_or_restore_draft(app);
    assert_eq!(app.composer_text, "");
    app.set_composer_text("two");
    stash_or_restore_draft(app);
    assert_eq!(app.composer_text, "one");
    app.clear_composer();
    stash_or_restore_draft(app);
    assert_eq!(app.composer_text, "two");
    assert!(app.stashed_draft.is_none());
}

#[tokio::test]
async fn the_default_model_setting_takes_an_effort() {
    let mut pane = Pane::ready("flow-default").await;
    pane.enter("/settings default_model claude-opus-5-5 high");
    let app = &pane.ui.app;
    let saved = app.settings.default_model_for(&app.driver, None).unwrap();
    assert_eq!(saved.model, "claude-opus-5-5");
    assert_eq!(saved.effort.as_deref(), Some("high"));
}

fn codex_models() -> Value {
    let effort = json!({
        "id": "reasoningEffort", "label": "Reasoning", "type": "select", "role": "reasoning",
        "options": [
            { "id": "low", "label": "Low", "isDefault": true },
            { "id": "high", "label": "High" },
        ],
    });
    json!({ "models": [
        { "slug": "gpt-6-sol", "name": "GPT-6 Sol", "optionDescriptors": [effort] },
        { "slug": "gpt-6-luna", "name": "GPT-6 Luna", "optionDescriptors": [effort] },
    ] })
}

fn codex_executor(model: Option<&str>, effort: Option<&str>) -> Option<TeamExecutor> {
    Some(TeamExecutor {
        driver: "codex".into(),
        model: model.map(String::from),
        effort: effort.map(String::from),
    })
}

#[tokio::test]
async fn the_team_tab_sets_an_executor_on_another_harness() {
    let none = KeyModifiers::NONE;
    let harnesses = ["antigravity", "claudeAgent", "codex"];
    let mut pane = picker_pane("flow-team", &harnesses).await;
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    pane.key(KeyCode::Tab, none);
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Team));
    for _ in 0..4 {
        pane.key(KeyCode::Down, none);
    }
    let executor = TeamRole::Executor;
    let row = selected_team_row(&pane.ui.app);
    assert_eq!(row, Some(TeamPickerRow::Harness(executor)));
    assert_eq!(team_driver(&pane.ui.app, executor), "claudeAgent");

    // Same as the orchestrator, then Antigravity, Claude Code and Codex.
    for _ in 0..3 {
        pane.key(KeyCode::Right, none);
    }
    assert_eq!(team_driver(&pane.ui.app, executor), "codex");
    let probe = loop {
        let probe = pane.daemon.expect("driver.probe").await;
        if probe.params["driver"] == "codex" {
            break probe;
        }
        pane.daemon.fail(probe.id, "not installed");
    };
    pane.daemon.reply(probe.id, codex_models());
    pane.settle().await;

    // Typing lists the models of the role that is selected. Esc only leaves the list.
    pane.type_text("luna");
    assert_eq!(pane.ui.app.picker.listing, Some(executor));
    pane.key(KeyCode::Esc, none);
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Team));
    let row = selected_team_row(&pane.ui.app);
    assert_eq!(row, Some(TeamPickerRow::Model(executor)));
    assert_eq!(team_model(&pane.ui.app, executor), None);
    pane.type_text("luna");
    pane.key(KeyCode::Enter, none);
    pane.key(KeyCode::Down, none);
    pane.key(KeyCode::Right, none);
    assert_eq!(pane.ui.app.settings.team_executor, None);
    pane.key(KeyCode::Esc, none);
    let app = &pane.ui.app;
    assert_eq!(app.overlay, Overlay::None);
    assert!(pane.toast().contains("Codex · GPT-6 Luna · high"));
    let luna = codex_executor(Some("gpt-6-luna"), Some("high"));
    assert_eq!(app.settings.team_executor, luna);
    // The session itself keeps its harness and model.
    assert_eq!(app.driver, "claudeAgent");
    pane.settle().await;
    assert_eq!(session_changes(&mut pane), Vec::<String>::new());

    // It opens on what was saved, without asking for the models again.
    pane.key(KeyCode::Char('a'), KeyModifiers::ALT);
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    let app = &pane.ui.app;
    assert_eq!(team_model(app, executor).as_deref(), Some("gpt-6-luna"));
    assert_eq!(team_effort(app, executor).as_deref(), Some("high"));
    pane.settle().await;
    let called = pane.daemon.called();
    assert!(!called.contains(&"driver.probe".to_string()));

    // Back to following the orchestrator.
    for _ in 0..4 {
        pane.key(KeyCode::Down, none);
    }
    pane.key(KeyCode::Right, none);
    pane.key(KeyCode::Enter, none);
    assert_eq!(pane.ui.app.settings.team_executor, None);

    pane.enter("/settings team_executor codex gpt-6-luna low");
    let low = codex_executor(Some("gpt-6-luna"), Some("low"));
    assert_eq!(pane.ui.app.settings.team_executor, low);
    pane.enter("/settings team_executor nonsense");
    assert!(pane.toast().starts_with("Usage:"));
    pane.enter("/settings team_executor codex");
    let default = codex_executor(None, None);
    assert_eq!(pane.ui.app.settings.team_executor, default);
    pane.enter("/settings team_executor clear");
    assert_eq!(pane.ui.app.settings.team_executor, None);
}

#[tokio::test]
async fn the_team_tab_and_the_other_tabs_share_the_orchestrator() {
    let none = KeyModifiers::NONE;
    let mut pane = picker_pane("flow-team-main", &["claudeAgent", "codex"]).await;
    pane.key(KeyCode::Char('a'), KeyModifiers::ALT);
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    let main = TeamRole::Orchestrator;
    pane.key(KeyCode::Down, none);
    let row = selected_team_row(&pane.ui.app);
    assert_eq!(row, Some(TeamPickerRow::Harness(main)));

    // The model of the session changes when the picker closes, also on this tab.
    pane.key(KeyCode::Down, none);
    pane.key(KeyCode::Right, none);
    pane.key(KeyCode::Tab, none);
    pane.key(KeyCode::Tab, none);
    let selected = selected_picker_model_slug(&pane.ui.app);
    assert_eq!(selected.as_deref(), Some("claude-opus-5-5"));
    pane.settle().await;
    assert_eq!(session_changes(&mut pane), Vec::<String>::new());
    pane.key(KeyCode::Esc, none);
    let select = pane.daemon.expect("model.select").await;
    assert_eq!(select.params["model"], "claude-opus-5-5");

    // An executor without a harness of its own follows the orchestrator to another one.
    pane.key(KeyCode::Char('a'), KeyModifiers::ALT);
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    pane.key(KeyCode::Down, none);
    pane.key(KeyCode::Right, none);
    assert_eq!(team_driver(&pane.ui.app, main), "codex");
    assert_eq!(team_driver(&pane.ui.app, TeamRole::Executor), "codex");
    let probe = pane.daemon.expect("driver.probe").await;
    pane.daemon.reply(probe.id, codex_models());
    pane.settle().await;
    pane.key(KeyCode::Tab, none);
    let harnesses = filtered_harnesses_for_app(&pane.ui.app, "");
    assert_eq!(harnesses[pane.ui.app.overlay_selected].0, "codex");
    pane.key(KeyCode::Enter, none);
    let switch = pane.daemon.expect("session.switchHarness").await;
    assert_eq!(switch.params["driver"], "codex");
    assert_eq!(switch.params.get("model"), Some(&json!("gpt-6-sol")));
}

#[tokio::test]
async fn the_team_tab_takes_a_model_that_is_not_listed() {
    let none = KeyModifiers::NONE;
    let mut pane = Pane::ready("flow-team-fail").await;
    pane.enter("/settings team_executor codex gpt-6-luna high");
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    pane.key(KeyCode::Tab, none);
    assert!(pane.ui.app.harness_models_loading.contains("codex"));
    let probe = pane.daemon.expect("driver.probe").await;
    pane.daemon.fail(probe.id, "codex is not installed");
    pane.settle().await;
    let app = &pane.ui.app;
    assert!(app.harness_models_loading.is_empty());
    let error = app.harness_models["codex"].as_ref().unwrap_err();
    assert!(error.contains("codex is not installed"), "{error}");

    for _ in 0..4 {
        pane.key(KeyCode::Down, none);
    }
    pane.type_text("gpt-7");
    pane.key(KeyCode::Enter, none);
    pane.key(KeyCode::Esc, none);
    let saved = codex_executor(Some("gpt-7"), None);
    assert_eq!(pane.ui.app.settings.team_executor, saved);
    // The next visit asks again.
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    pane.key(KeyCode::Tab, none);
    pane.daemon.expect("driver.probe").await;
}

#[tokio::test]
async fn enter_on_team_tab_applies_and_enables_team_without_opening_model_list() {
    let none = KeyModifiers::NONE;
    let harnesses = ["antigravity", "claudeAgent", "codex"];
    let mut pane = picker_pane("flow-team-enter", &harnesses).await;
    assert!(!pane.ui.app.team.on);

    // Open /team (lands on Executor Harness), move to Executor Model, press Enter.
    pane.enter("/team");
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Team));
    pane.key(KeyCode::Down, none);
    assert_eq!(
        selected_team_row(&pane.ui.app),
        Some(TeamPickerRow::Model(TeamRole::Executor))
    );
    pane.key(KeyCode::Enter, none);
    // Enter applies and turns team mode ON without opening the bigger model list.
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert_eq!(pane.ui.app.picker.listing, None);
    assert!(pane.ui.app.team.on);
    let set = pane.daemon.expect("session.setClientTools").await;
    assert_eq!(set.params["clientTools"].as_array().unwrap().len(), 3);
    pane.daemon
        .reply(set.id, json!({ "ok": true, "applied": true }));
    pane.settle().await;

    // Explicitly toggling Team mode to off and pressing Enter turns team mode OFF.
    pane.enter("/team");
    for _ in 0..4 {
        pane.key(KeyCode::Up, none);
    }
    assert_eq!(selected_team_row(&pane.ui.app), Some(TeamPickerRow::Mode));
    pane.key(KeyCode::Right, none);
    assert_eq!(pane.ui.app.picker.team_on, Some(false));
    pane.key(KeyCode::Enter, none);
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert!(!pane.ui.app.team.on);
    let off = pane.daemon.expect("session.setClientTools").await;
    assert!(off.params["clientTools"]
        .as_array()
        .is_none_or(Vec::is_empty));
    pane.daemon
        .reply(off.id, json!({ "ok": true, "applied": true }));
    pane.settle().await;

    // Pressing Enter on Team mode row while off also turns team mode ON directly.
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    pane.key(KeyCode::Tab, none);
    assert_eq!(selected_team_row(&pane.ui.app), Some(TeamPickerRow::Mode));
    pane.key(KeyCode::Enter, none);
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert!(pane.ui.app.team.on);
}

#[tokio::test]
async fn model_picker_starts_on_team_in_team_mode_and_switches_off_on_model_enter() {
    let none = KeyModifiers::NONE;
    let harnesses = ["antigravity", "claudeAgent", "codex"];
    let mut pane = picker_pane("flow-team-model-switch", &harnesses).await;
    assert!(!pane.ui.app.team.on);

    // Off -> Alt+M and /model start on the Model tab.
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Model));
    pane.key(KeyCode::Esc, none);
    pane.enter("/model");
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Model));
    pane.key(KeyCode::Esc, none);

    // Enable team mode via /team on.
    pane.enter("/team on");
    assert!(pane.ui.app.team.on);
    let on = pane.daemon.expect("session.setClientTools").await;
    pane.daemon
        .reply(on.id, json!({ "ok": true, "applied": true }));
    pane.settle().await;

    // In team mode, Alt+M and /model start on the Team tab instead of Model.
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Team));
    assert_eq!(selected_team_row(&pane.ui.app), Some(TeamPickerRow::Mode));
    // Pressing Alt+M again while inside the picker switches to the Model tab.
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Model));
    // Esc leaves team mode untouched.
    pane.key(KeyCode::Esc, none);
    assert!(pane.ui.app.team.on);

    // /model also starts on the Team tab when team mode is on.
    pane.enter("/model");
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Team));

    // Switch to Model tab, pick another model, press Enter -> team turns OFF and model switches.
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Model));
    pane.key(KeyCode::Down, none);
    assert_eq!(
        selected_picker_model_slug(&pane.ui.app).as_deref(),
        Some("claude-opus-5-5")
    );
    pane.key(KeyCode::Enter, none);
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert!(!pane.ui.app.team.on);
    let off = pane.daemon.expect("session.setClientTools").await;
    assert!(off.params["clientTools"]
        .as_array()
        .is_none_or(Vec::is_empty));
    pane.daemon
        .reply(off.id, json!({ "ok": true, "applied": true }));
    let select = pane.daemon.expect("model.select").await;
    assert_eq!(select.params["model"], "claude-opus-5-5");
    pane.daemon.reply(
        select.id,
        json!({ "model": "claude-opus-5-5", "modelName": "Claude Opus 5.5" }),
    );
    pane.settle().await;

    // Now that team mode is off, Alt+M starts on the Model tab again.
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Model));
    pane.key(KeyCode::Esc, none);

    // Turn team mode back on, then press Enter on the SAME model in Model tab -> turns team OFF.
    pane.enter("/team on");
    let on2 = pane.daemon.expect("session.setClientTools").await;
    pane.daemon
        .reply(on2.id, json!({ "ok": true, "applied": true }));
    pane.settle().await;
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    assert_eq!(pane.ui.app.overlay, Overlay::Picker(PickerTab::Team));
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(
        selected_picker_model_slug(&pane.ui.app).as_deref(),
        Some("claude-opus-5-5")
    );
    pane.key(KeyCode::Enter, none);
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert!(!pane.ui.app.team.on);
    let off2 = pane.daemon.expect("session.setClientTools").await;
    assert!(off2.params["clientTools"]
        .as_array()
        .is_none_or(Vec::is_empty));
    pane.daemon
        .reply(off2.id, json!({ "ok": true, "applied": true }));
    pane.settle().await;
    assert_eq!(session_changes(&mut pane), Vec::<String>::new());

    // Alt+D on Model tab while in team mode also leaves team mode.
    pane.enter("/team on");
    let on3 = pane.daemon.expect("session.setClientTools").await;
    pane.daemon
        .reply(on3.id, json!({ "ok": true, "applied": true }));
    pane.settle().await;
    pane.key(KeyCode::Char('m'), KeyModifiers::ALT);
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    pane.key(KeyCode::Char('d'), KeyModifiers::ALT);
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert!(!pane.ui.app.team.on);
    let off3 = pane.daemon.expect("session.setClientTools").await;
    assert!(off3.params["clientTools"]
        .as_array()
        .is_none_or(Vec::is_empty));
    pane.daemon
        .reply(off3.id, json!({ "ok": true, "applied": true }));
    pane.settle().await;

    // Disambiguating a model while in team mode keeps team mode ON.
    pane.enter("/team on");
    let on4 = pane.daemon.expect("session.setClientTools").await;
    pane.daemon
        .reply(on4.id, json!({ "ok": true, "applied": true }));
    pane.settle().await;
    pane.ui.app.overlay = Overlay::Picker(PickerTab::Model);
    pane.ui.app.overlay_query.clear();
    pane.ui.app.overlay_selected = 0;
    pane.ui.app.overlay_data = json!({
        "ambiguousModels": [
            { "slug": "claude-haiku-5-5", "name": "Claude Haiku 5.5" },
            { "slug": "claude-opus-5-5", "name": "Claude Opus 5.5" }
        ]
    });
    pane.key(KeyCode::Enter, none);
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert!(pane.ui.app.team.on);
    let select = pane.daemon.expect("model.select").await;
    assert_eq!(select.params["model"], "claude-haiku-5-5");
    pane.daemon.reply(
        select.id,
        json!({ "model": "claude-haiku-5-5", "modelName": "Claude Haiku 5.5" }),
    );
    pane.settle().await;
}

#[test]
fn loading_earlier_turns_keeps_what_is_selected() {
    let turn = |n: usize| TurnState::new(format!("t-{n}"), format!("fix {n}"));
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.session_id = "flow-earlier".into();
    app.turns = vec![turn(4), turn(5)];
    app.hidden_earlier_turns = 3;
    app.overlay = Overlay::TurnJump;
    app.overlay_query = "fix".into();
    app.overlay_selected = 1;
    app.update_find_matches();
    let found = |app: &AppState| app.turns[app.find_matches[0].0].id.clone();
    let selected = |app: &AppState| {
        let (turn_idx, ..) = filtered_turn_jumps(app)[app.overlay_selected];
        app.turns[turn_idx].id.clone()
    };
    let before = (found(&app), selected(&app));
    apply_earlier_turns_loaded(&mut app, "flow-earlier", 1..3, vec![turn(2), turn(3)]);
    assert_eq!((found(&app), selected(&app)), before);
    assert_eq!(app.hidden_earlier_turns, 1);
}

#[tokio::test]
async fn a_background_command_that_ends_after_its_turn_does_not_look_like_work() {
    let id = "flow-late-tool";
    let mut pane = Pane::ready(id).await;
    pane.enter("run it in the background");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    let tool = |status: &str| json!({ "summary": { "id": "sh", "status": status, "label": "sleep", "actionKind": "command" } });
    pane.daemon.event(id, "tool.updated", tool("running"));
    pane.settle().await;
    let busy = pane.ui.app.activity;
    assert!(pane.ui.app.effective_activity().is_active());

    let done = json!({ "status": "completed" });
    pane.daemon.event(id, "turn.completed", done);
    pane.settle().await;
    let idle = pane.ui.app.activity;
    assert_ne!(idle, busy);
    pane.daemon.event(id, "tool.updated", tool("completed"));
    pane.settle().await;
    assert_eq!(pane.ui.app.activity, idle);
    assert_eq!(pane.ui.app.active_turn_status_msg, None);
    assert_eq!(pane.ui.app.turns[0].tools[0].status, "completed");
}

#[tokio::test]
async fn a_compaction_between_turns_is_seen_and_the_old_size_is_not() {
    let id = "flow-compacted";
    let mut pane = Pane::ready(id).await;
    pane.enter("fill it");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    let usage = json!({ "tokenUsage": {
        "usedTokens": 368_000, "contextWindow": 1_000_000, "autoCompactThreshold": 367_000,
    }});
    pane.daemon.event(id, "usage.updated", usage);
    let done = json!({ "status": "completed" });
    pane.daemon.event(id, "turn.completed", done);
    pane.settle().await;
    assert_eq!(pane.ui.app.used_tokens, Some(368_000));
    assert_eq!(pane.ui.app.compact_at_percent(), Some(36));

    let unknown = json!({ "tokenUsage": { "usedTokens": null, "contextWindow": 1_000_000 } });
    pane.daemon.event(id, "usage.updated", unknown);
    let compacted = json!({ "summary": { "id": "c", "status": "completed", "label": "Context compacted", "actionKind": "compaction" } });
    pane.daemon.event(id, "tool.updated", compacted);
    pane.settle().await;
    let app = &pane.ui.app;
    assert_eq!(app.used_tokens, None);
    assert_eq!(app.context_window, Some(1_000_000));
    assert_eq!(app.turns[0].tools[0].label, "Context compacted");
    assert_eq!(app.status_toast.as_ref().unwrap().0, "Context compacted");
    // Reports without a size, as those on the quota, do not bring one back.
    let quota = json!({ "tokenUsage": null, "quotaPill": "5h 10%" });
    pane.daemon.event(id, "usage.updated", quota);
    pane.settle().await;
    assert_eq!(pane.ui.app.used_tokens, None);
}

#[tokio::test]
async fn provider_thread_rollover_clears_and_persists_native_thread_id() {
    let id = "flow-cursor-rollover";
    let mut pane = Pane::ready(id).await;
    pane.enter("work");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    pane.daemon.event(
        id,
        "provider_thread.updated",
        json!({ "providerThreadId": "pt-1", "nativeThreadId": "agent-old" }),
    );
    pane.daemon.event(
        id,
        "turn.completed",
        json!({ "status": "completed", "nativeThreadId": "agent-old" }),
    );
    pane.settle().await;
    assert_eq!(pane.ui.app.native_thread_id.as_deref(), Some("agent-old"));
    crate::state::history::flush_history_writer_checked().unwrap();
    let before = crate::state::history::find_session(id).expect("session saved before rollover");
    assert_eq!(before.native_thread_id.as_deref(), Some("agent-old"));

    pane.daemon.event(
        id,
        "provider_thread.updated",
        json!({ "providerThreadId": null, "nativeThreadId": null }),
    );
    pane.settle().await;
    assert_eq!(pane.ui.app.native_thread_id, None);
    crate::state::history::flush_history_writer_checked().unwrap();
    let saved = crate::state::history::find_session(id).expect("session saved after rollover");
    assert_eq!(saved.native_thread_id, None);
}

#[tokio::test]
async fn overlapping_session_requests_preserve_live_state_when_newer_fails() {
    let mut pane = Pane::ready("flow-overlap").await;
    let (client, tx) = (pane.ui.client.clone(), pane.ui.tx.clone());
    trigger_switch_harness(&mut pane.ui.app, "codex".into(), None, true, &client, &tx);
    let _first = pane.daemon.expect("session.switchHarness").await;
    trigger_switch_harness(&mut pane.ui.app, "cursor".into(), None, true, &client, &tx);
    let second = pane.daemon.expect("session.switchHarness").await;
    pane.daemon.fail(second.id, "cursor unavailable");
    pane.settle().await;
    assert_eq!(pane.ui.app.session_state, SessionState::Live);
    assert_ne!(pane.ui.app.conn_status, "Connecting");
}

#[tokio::test]
async fn modified_enter_never_accepts_a_pending_approval_and_new_keeps_queued_prompts() {
    let mut pane = Pane::ready("flow-approval-mods").await;
    pane.daemon.event(
        "flow-approval-mods",
        "runtime_request.updated",
        json!({
            "request": {
                "id": "req-mod",
                "status": "pending",
                "requestKind": "command",
                "prompt": "Run shell",
            }
        }),
    );
    pane.settle().await;
    assert_eq!(pane.ui.app.pending_requests.len(), 1);
    // Shift+Enter (InsertNewline) must NOT accept the approval.
    pane.ui
        .on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    pane.settle().await;
    assert_eq!(pane.ui.app.pending_requests.len(), 1);
    // Ctrl+C while editing feedback cancels feedback editing instead of quitting.
    pane.ui
        .on_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
    assert!(pane.ui.app.pending_requests[0].editing_feedback);
    pane.ui
        .on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!pane.ui.app.pending_requests[0].editing_feedback);
    assert!(!pane.ui.app.should_quit);

    // Queued prompt from one conversation must not auto-send into /new.
    pane.ui.app.pending_requests.clear();
    pane.ui
        .app
        .queued_prompts
        .push(QueuedPrompt::new("old-conv".into(), Vec::new()));
    start_new_session(&mut pane.ui.app, &pane.ui.client, &pane.ui.tx);
    let create = pane.daemon.expect("session.create").await;
    pane.daemon.reply(create.id, session("flow-fresh-new"));
    pane.settle().await;
    assert_eq!(pane.queued(), ["old-conv"]);
    assert!(pane.prompts().is_empty());
}

fn harness_commands() -> Value {
    let command = |name: &str, description: &str, hint: Option<&str>| {
        json!({ "name": name, "description": description, "hint": hint,
            "source": "claude", "badge": "claude", "offered": true })
    };
    json!([
        command("codex:result", "Show the output of a job", None),
        command(
            "goal",
            "Work until the condition is met",
            Some("<condition>")
        ),
        command("insights", "Report on your sessions", None),
        command("recap", "Say what the session cost and did", None),
        json!({ "name": "skill:recap-report", "source": "skill", "badge": "skill" }),
        json!({ "name": "caveman", "source": "claude", "badge": "claude", "offered": false }),
        // We have these ourselves, three of them by another name.
        command("model", "Set the AI model", None),
        command("Clear", "Start a new session", None),
        command("config", "Set a setting by key", None),
        command("autocompact", "Set how full the context gets", None),
        command("skill-doctor", "Show unused skills", None),
    ])
}

/// A terminal whose harness has listed its commands.
async fn with_harness_commands(name: &str) -> Pane {
    let mut pane = Pane::open(name);
    let create = pane.daemon.expect("session.create").await;
    let mut info = session(name);
    info["slashCommands"] = harness_commands();
    pane.daemon.reply(create.id, info);
    pane.settle().await;
    pane
}

fn offered(pane: &Pane) -> Vec<&str> {
    let popup = pane.ui.app.slash_popup.iter();
    popup.map(|item| item.value.trim_end()).collect()
}

#[tokio::test]
async fn two_slashes_offer_and_send_the_commands_of_the_harness() {
    let mut pane = with_harness_commands("flow-harness-cmd").await;
    let all = ["//goal", "//insights", "//recap", "//codex:result"];
    pane.type_text("//");
    assert_eq!(offered(&pane), all, "without those that we have ourselves");
    let screen = pane.screen(120, 30);
    assert!(screen.contains("Claude commands"), "{screen}");
    assert!(screen.contains("//goal <condition>"), "{screen}");

    let update = json!({ "slashCommands": harness_commands() });
    pane.daemon
        .event("flow-harness-cmd", "session.models_updated", update);
    pane.settle().await;
    pane.key(KeyCode::Backspace, KeyModifiers::NONE);
    pane.type_text("/");
    assert_eq!(
        offered(&pane),
        all,
        "also after the harness lists them anew"
    );

    // By name first, then by what they do, then by scattered letters.
    pane.type_text("cost");
    assert_eq!(offered(&pane), ["//recap", "//codex:result"]);
    pane.ui.app.clear_composer();
    pane.type_text("//recap");
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    let turn = pane.daemon.expect("turn.start").await;
    assert_eq!(turn.params["text"], "//recap");
    assert_eq!(pane.prompts(), ["//recap"]);
}

#[tokio::test]
async fn what_we_do_ourselves_never_goes_to_the_harness() {
    let mut pane = with_harness_commands("flow-harness-ours").await;
    pane.enter("//model opus");
    let select = pane.daemon.expect("model.select").await;
    assert_eq!(select.params["model"], "opus");
    pane.enter("//compact keep the plan");
    let compact = pane.daemon.expect("session.compact").await;
    assert_eq!(compact.params["instructions"], "keep the plan");
    pane.daemon.reply(compact.id, json!({ "ok": false }));
    pane.settle().await;
    // `//conf` finds nothing of the harness, and a full name is not completed to another command.
    pane.type_text("//config");
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(pane.ui.app.overlay, Overlay::Settings);
    pane.ui.app.close_overlay();
    pane.enter("//autocompact");
    assert_eq!(pane.ui.app.overlay, Overlay::Context);
    pane.ui.app.close_overlay();
    assert!(pane.prompts().is_empty());

    // Pasted code is a prompt, whatever its first comment says.
    pane.enter("//exit early\nreturn;");
    assert!(!pane.ui.app.should_quit);
    assert_eq!(pane.prompts(), ["//exit early\nreturn;"]);
}

#[tokio::test]
async fn enter_completes_an_unfinished_harness_command_and_shows_what_it_takes() {
    let mut pane = with_harness_commands("flow-harness-enter").await;
    pane.type_text("//go");
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(pane.ui.app.composer_text, "//goal ");
    assert!(pane.prompts().is_empty());
    let screen = pane.screen(120, 30);
    assert!(screen.contains("//goal <condition>"), "{screen}");

    pane.type_text("tests pass");
    let screen = pane.screen(120, 30);
    assert!(!screen.contains("<condition>"), "{screen}");
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    let turn = pane.daemon.expect("turn.start").await;
    assert_eq!(turn.params["text"], "//goal tests pass");
}

#[tokio::test]
async fn a_harness_command_that_is_not_listed_is_sent_as_typed() {
    let mut pane = Pane::ready("flow-harness-unlisted").await;
    pane.type_text("//doctor");
    for (width, height) in [(160, 50), (40, 24)] {
        let screen = pane.screen(width, height);
        assert!(screen.contains("Claude lists no commands"), "{screen}");
    }
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    let turn = pane.daemon.expect("turn.start").await;
    assert_eq!(turn.params["text"], "//doctor");
}

#[tokio::test]
async fn up_goes_on_through_the_history_past_a_command() {
    let mut pane = with_harness_commands("flow-harness-history").await;
    pane.ui.app.prompt_history = vec!["first".into(), "//recap".into()];
    pane.key(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(pane.ui.app.composer_text, "//recap");
    pane.key(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(pane.ui.app.composer_text, "first");
}

#[tokio::test]
async fn a_draft_is_there_again_after_a_look_at_the_history() {
    let mut pane = Pane::ready("flow-draft-history").await;
    pane.ui.app.prompt_history = vec!["first".into(), "second".into()];
    let go = |pane: &mut Pane, code| {
        pane.key(code, KeyModifiers::NONE);
        pane.ui.app.composer_text.clone()
    };
    pane.type_text("half a tho");
    assert_eq!(go(&mut pane, KeyCode::Up), "second");
    assert_eq!(go(&mut pane, KeyCode::Down), "half a tho");
    assert_eq!(go(&mut pane, KeyCode::Up), "second");
    // An old prompt that was changed is a draft too.
    pane.type_text("!");
    assert_eq!(go(&mut pane, KeyCode::Up), "first");
    assert_eq!(go(&mut pane, KeyCode::Down), "second");
    assert_eq!(go(&mut pane, KeyCode::Down), "half a tho");
    assert_eq!(go(&mut pane, KeyCode::Down), "second!");
    assert_eq!(go(&mut pane, KeyCode::Down), "");
}

#[tokio::test]
async fn the_diff_of_the_folder_comes_later_and_names_new_files() {
    let dir = std::env::temp_dir().join(format!("eixo-diff-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let git = |args: &[&str]| {
        let mut git = std::process::Command::new("git");
        let user = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        let out = git.arg("-C").arg(&dir).args(user).args(args).output();
        assert!(out.unwrap().status.success(), "{args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(dir.join("known.txt"), "one\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "x", "--no-gpg-sign"]);
    std::fs::write(dir.join("known.txt"), "two\n").unwrap();
    std::fs::write(dir.join("new.txt"), "new\n").unwrap();

    let mut pane = Pane::ready("flow-diff").await;
    pane.ui.app.cwd = dir.join("sub").to_string_lossy().into_owned();
    pane.enter("/diff");
    assert_eq!(pane.ui.app.overlay, Overlay::DocDiff);
    while pane.ui.app.doc_content.starts_with("Reading") {
        pane.settle().await;
    }
    let shown = &pane.ui.app.doc_content;
    assert!(shown.contains("-one\n+two\n"), "{shown}");
    assert!(shown.ends_with("---\nnew.txt\n"), "{shown}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn what_a_hook_cannot_show_opens_here() {
    let mut pane = Pane::ready("flow-hook-fallback").await;
    pane.ui.app.settings.subagent_hook = "echo no display >&2; exit 1".into();
    pane.ui.app.settings.background_task_hook = "exit 1".into();
    let subagent = json!({ "subagent": { "id": "sa", "title": "Outside", "status": "running", "external": true } });
    pane.daemon
        .event("flow-hook-fallback", "subagent.updated", subagent);
    let tasks =
        json!({ "backgroundTasks": [{ "taskId": "t1", "label": "server", "kind": "shell" }] });
    pane.daemon
        .event("flow-hook-fallback", "session.status", tasks);
    pane.settle().await;

    open_subagent_action("sa", &mut pane.ui.app, &pane.ui.tx, true);
    while pane.ui.app.open_subagent_id.is_none() {
        pane.settle().await;
    }
    assert!(pane.toast().contains("no display"), "{}", pane.toast());

    pane.enter("/bg hook");
    while pane.ui.app.open_bg_task_id.is_none() {
        pane.settle().await;
    }
    assert_eq!(pane.ui.app.open_bg_task_id.as_deref(), Some("t1"));
}

#[tokio::test]
async fn subagent_hook_stdout_toggles_open_pane_indicator_in_bar() {
    let mut pane = Pane::ready("flow-hook-pane-state").await;
    let flag = std::env::temp_dir().join(format!(
        "eixo-pane-toggle-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_file(&flag);
    pane.ui.app.settings.subagent_hook = format!(
        "if [ -f '{p}' ]; then rm -f '{p}'; echo closed; else touch '{p}'; echo open; fi",
        p = flag.display()
    );
    let subagent = json!({ "subagent": { "id": "sa-toggle", "title": "Outside", "status": "running", "external": true } });
    pane.daemon
        .event("flow-hook-pane-state", "subagent.updated", subagent);
    pane.settle().await;
    assert!(!pane.ui.app.open_subagent_panes.contains("sa-toggle"));

    open_subagent_action("sa-toggle", &mut pane.ui.app, &pane.ui.tx, true);
    pane.until("pane opens", |ui| {
        ui.app.open_subagent_panes.contains("sa-toggle")
    })
    .await;

    open_subagent_action("sa-toggle", &mut pane.ui.app, &pane.ui.tx, true);
    pane.until("pane closes", |ui| {
        !ui.app.open_subagent_panes.contains("sa-toggle")
    })
    .await;
    let _ = std::fs::remove_file(&flag);
}

#[tokio::test]
async fn native_subagent_and_bg_task_use_hooks_everywhere_when_configured() {
    let mut pane = Pane::ready("flow-hooks-everywhere").await;
    let sa_log = std::env::temp_dir().join(format!(
        "eixo-sa-everywhere-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let bg_log = std::env::temp_dir().join(format!(
        "eixo-bg-everywhere-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_file(&sa_log);
    let _ = std::fs::remove_file(&bg_log);
    pane.ui.app.settings.subagent_hook = format!(
        "printf '%s:%s\\n' {{subagent_id}} {{action}} >> '{}'; echo open",
        sa_log.display()
    );
    pane.ui.app.settings.subagent_hook_auto = false;
    pane.ui.app.settings.background_task_hook = format!(
        "printf '%s:%s\\n' {{task_id}} {{action}} >> '{}'",
        bg_log.display()
    );
    pane.ui.app.settings.background_task_hook_auto = false;

    pane.ui
        .app
        .turns
        .push(TurnState::new("t-0".into(), "work".into()));
    pane.ui.app.turns[0].tools.push(ToolItemState {
        id: "sa-native".into(),
        item_type: "subagent".into(),
        status: "running".into(),
        label: "DSM Engineer".into(),
        action_kind: "tool".into(),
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
    let subagent = json!({
        "subagent": {
            "id": "sa-native",
            "title": "DSM Engineer",
            "status": "running",
            "external": false
        }
    });
    pane.daemon
        .event("flow-hooks-everywhere", "subagent.updated", subagent);
    let tasks = json!({
        "backgroundTasks": [{ "taskId": "bg-1", "label": "train-model", "kind": "command" }]
    });
    pane.daemon
        .event("flow-hooks-everywhere", "session.status", tasks);
    pane.settle().await;

    // 1. Clicking a native subagent row in the bar invokes subagent_hook and does not expand inline.
    pane.click("DSM Engineer", 120, 40);
    pane.until("native subagent pane opens", |ui| {
        ui.app.open_subagent_panes.contains("sa-native")
    })
    .await;
    assert!(pane.ui.app.open_subagent_id.is_none());

    // 2. Clicking the subagent tool in the timeline also invokes subagent_hook.
    toggle_single_tool(
        &mut pane.ui.app,
        0,
        "sa-native",
        &pane.ui.client,
        &pane.ui.tx,
    );
    assert!(pane.ui.app.open_subagent_id.is_none());

    // 3. Clicking a background task row in the bar invokes background_task_hook and does not expand inline.
    pane.click("train-model", 120, 40);
    assert!(pane.ui.app.open_bg_task_id.is_none());

    // 4. /bg (Alt+B) and /bg 1 also invoke hooks instead of opening inline.
    pane.enter("/bg");
    pane.enter("/bg 1");
    assert!(pane.ui.app.open_subagent_id.is_none());
    assert!(pane.ui.app.open_bg_task_id.is_none());

    // 5. Manually opened panes still fire `ended` when finished, even with *_hook_auto = false.
    pane.daemon.event(
        "flow-hooks-everywhere",
        "subagent.updated",
        json!({ "subagent": { "id": "sa-native", "title": "DSM Engineer", "status": "completed" } }),
    );
    pane.daemon.event(
        "flow-hooks-everywhere",
        "session.status",
        json!({ "backgroundTasks": [] }),
    );
    pane.settle().await;
    assert!(pane.ui.app.hook_runner.flush(Duration::from_secs(5)));

    let sa_calls: Vec<String> = std::fs::read_to_string(&sa_log)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect();
    let bg_calls: Vec<String> = std::fs::read_to_string(&bg_log)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect();
    let _ = std::fs::remove_file(&sa_log);
    let _ = std::fs::remove_file(&bg_log);
    assert_eq!(
        sa_calls,
        vec![
            "sa-native:open",
            "sa-native:open",
            "sa-native:open",
            "sa-native:ended"
        ]
    );
    assert_eq!(bg_calls, vec!["bg-1:open", "bg-1:open", "bg-1:ended"]);
}

#[tokio::test]
async fn subagent_and_bg_open_inline_without_hook_and_collapse_after_hook_fallback() {
    let mut pane = Pane::ready("flow-inline-and-fallback").await;
    let subagent = json!({
        "subagent": {
            "id": "sa-inline",
            "title": "Inline Agent",
            "status": "running",
            "external": false
        }
    });
    pane.daemon
        .event("flow-inline-and-fallback", "subagent.updated", subagent);
    let tasks = json!({
        "backgroundTasks": [{ "taskId": "bg-inline", "label": "build-job", "kind": "command" }]
    });
    pane.daemon
        .event("flow-inline-and-fallback", "session.status", tasks);
    pane.settle().await;

    // Without hooks configured, bar clicks expand and collapse inline.
    pane.click("Inline Agent", 120, 40);
    assert_eq!(pane.ui.app.open_subagent_id.as_deref(), Some("sa-inline"));
    pane.click("Inline Agent", 120, 40);
    assert!(pane.ui.app.open_subagent_id.is_none());

    pane.click("build-job", 120, 40);
    assert_eq!(pane.ui.app.open_bg_task_id.as_deref(), Some("bg-inline"));
    pane.click("build-job", 120, 40);
    assert!(pane.ui.app.open_bg_task_id.is_none());

    // With failing hooks configured, clicks fall back to inline, clear active hook tracking,
    // and clicking the expanded row again collapses it cleanly.
    pane.ui.app.settings.subagent_hook = "exit 1".into();
    pane.ui.app.settings.background_task_hook = "exit 1".into();

    pane.click("Inline Agent", 120, 40);
    pane.until("subagent fallback opens inline", |ui| {
        ui.app.open_subagent_id.as_deref() == Some("sa-inline")
    })
    .await;
    assert!(!pane.ui.app.active_subagent_hooks.contains("sa-inline"));
    pane.click("Inline Agent", 120, 40);
    assert!(pane.ui.app.open_subagent_id.is_none());

    pane.click("build-job", 120, 40);
    pane.until("bg task fallback opens inline", |ui| {
        ui.app.open_bg_task_id.as_deref() == Some("bg-inline")
    })
    .await;
    assert!(!pane.ui.app.active_bg_hooks.contains("bg-inline"));
    pane.click("build-job", 120, 40);
    assert!(pane.ui.app.open_bg_task_id.is_none());
}

// ---- Plugins ----

impl Pane {
    /// Waits for what takes time, such as a command that runs.
    async fn until(&mut self, what: &str, is_so: impl Fn(&Ui) -> bool) {
        for _ in 0..100 {
            self.settle().await;
            if is_so(&self.ui) {
                return;
            }
        }
        panic!("never {what}");
    }

    /// Runs this plugin in place of all others.
    fn plugin(&mut self, code: &str) {
        let source = crate::plugins::Source {
            name: "mine".into(),
            code: code.into(),
            ..Default::default()
        };
        self.ui.show_world();
        self.ui.plugins.load(vec![source], &self.ui.app.settings);
        self.ui.settle_plugins();
    }

    /// Answers a question about quota.
    async fn answer_usage(&mut self, driver: &str, usage: Value) -> Request {
        let request = self.daemon.expect("usage.summary").await;
        assert_eq!(request.params["driver"], driver);
        self.daemon.reply(request.id, usage);
        self.settle().await;
        request
    }

    fn card_shows(&self) -> bool {
        self.ui.app.overlay == Overlay::Plugin && self.ui.app.plugins.card.is_some()
    }
}

fn quota(percent: u32) -> Value {
    json!({
        "windows": [{ "label": "5h", "usedPercent": percent, "resetsAt": "2099-01-01T00:00:00Z" }],
        "quotaPill": format!("5h {percent}%"),
    })
}

const NONE: KeyModifiers = KeyModifiers::NONE;

#[tokio::test]
async fn usage_opens_a_card_with_what_the_bridge_says() {
    let mut pane = Pane::ready("flow-usage").await;
    pane.daemon.kept = Some(Vec::new());
    pane.enter("/usage");
    pane.settle().await;
    assert!(pane.card_shows());
    assert!(pane.screen(100, 30).contains("Loading usage limits…"));
    let request = pane.answer_usage("claudeAgent", quota(35)).await;
    let asked = json!({
        "driver": "claudeAgent", "sessionId": "flow-usage", "cwd": "/tmp", "fresh": true,
    });
    assert_eq!(request.params, asked);
    let screen = pane.screen(100, 30);
    assert!(screen.contains("Claude · claude-haiku-5-5"), "{screen}");
    assert!(screen.contains(" 35%  resets in "), "{screen}");
    // It never goes to the harness.
    assert!(pane.prompts().is_empty() && !pane.daemon.has("turn.start"));

    // The other harnesses come once it is known which are set up.
    let list = pane.daemon.expect("driver.list").await;
    let driver = |kind: &str| json!({ "kind": kind, "configured": true, "supportsUsage": true });
    let drivers = json!({ "drivers": [driver("claudeAgent"), driver("codex")] });
    pane.daemon.reply(list.id, drivers);
    pane.settle().await;
    assert!(pane.screen(100, 30).contains("1/2 · Ctrl+U"));
    pane.key(KeyCode::Right, NONE);
    pane.settle().await;
    let request = pane.answer_usage("codex", quota(64)).await;
    assert_eq!(request.params.get("sessionId"), None);
    let screen = pane.screen(100, 30);
    assert!(screen.contains("2/2") && screen.contains("64%"), "{screen}");
    // Codex is not the harness of the session.
    assert!(
        screen.contains("5h 35%") && !screen.contains("5h 64%"),
        "{screen}"
    );

    pane.key(KeyCode::Char('A'), KeyModifiers::SHIFT);
    pane.settle().await;
    let screen = pane.screen(100, 30);
    assert!(
        screen.contains("All (2)") && screen.contains("[a single]"),
        "{screen}"
    );
    assert!(screen.contains("35%") && screen.contains("64%"), "{screen}");
    pane.click(" Codex ", 100, 30);
    pane.settle().await;
    assert!(pane.screen(100, 30).contains("2/2"));
    pane.click("[r refresh]", 100, 30);
    pane.settle().await;
    assert!(pane.screen(100, 30).contains("refreshing…"));
    pane.answer_usage("codex", quota(65)).await;
    assert!(pane.screen(100, 30).contains("65%"));
    // Another key does nothing, and does not end up in the prompt.
    pane.key(KeyCode::Char('z'), NONE);
    pane.key(KeyCode::Char('r'), KeyModifiers::CONTROL);
    pane.settle().await;
    assert!(pane.ui.app.composer_text.is_empty() && !pane.daemon.has("usage.summary"));

    pane.key(KeyCode::Esc, NONE);
    pane.settle().await;
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert_eq!(pane.ui.app.plugins.card, None);
    assert_eq!(pane.ui.plugins.next_due(), None);
}

#[tokio::test]
async fn usage_opens_by_shortcut_in_the_bar_and_as_a_command_of_the_harness() {
    let mut pane = Pane::ready("flow-usage-ways").await;
    pane.daemon.kept = Some(Vec::new());
    let usage = quota(19);
    pane.daemon.event("flow-usage-ways", "usage.updated", usage);
    pane.settle().await;
    for way in ["shortcut", "bar", "//usage", "during a turn"] {
        match way {
            "shortcut" => pane.key(KeyCode::Char('u'), KeyModifiers::CONTROL),
            "bar" => pane.click("5h 19%", 100, 30),
            "during a turn" => {
                pane.enter("hello");
                let turn = pane.daemon.expect("turn.start").await;
                pane.daemon.reply(turn.id, json!({ "ok": true }));
                assert!(pane.ui.app.is_running);
                pane.enter("/usage");
            }
            command => pane.enter(command),
        }
        pane.settle().await;
        assert!(pane.card_shows(), "{way}");
        pane.answer_usage("claudeAgent", quota(19)).await;
        pane.key(KeyCode::Esc, NONE);
        pane.settle().await;
        assert!(!pane.card_shows(), "{way}");
    }
    assert_eq!(pane.prompts(), ["hello"]);
    assert!(pane.queued().is_empty());
}

#[tokio::test]
async fn commands_of_plugins_are_offered_while_typing() {
    let mut pane = Pane::ready("flow-offer").await;
    pane.type_text("/us");
    let offered = |pane: &Pane| {
        let items = pane.ui.app.slash_popup.iter();
        let item = items.clone().find(|item| item.value == "/usage").unwrap();
        (item.badge.clone().unwrap(), item.description.clone())
    };
    let ours = ("plugin".to_string(), Some("Quota & usage".to_string()));
    assert_eq!(offered(&pane), ours);
    // A harness that has one of that name does not replace or repeat it.
    let list = pane.daemon.expect("slash.list").await;
    let theirs = json!({ "items": [{ "name": "usage", "description": "x", "badge": "claude" }] });
    pane.daemon.reply(list.id, theirs);
    pane.settle().await;
    assert_eq!(offered(&pane), ours);
    let same = pane
        .ui
        .app
        .slash_popup
        .iter()
        .filter(|i| i.value == "/usage");
    assert_eq!(same.count(), 1);
}

#[tokio::test]
async fn the_quota_in_the_bar_is_that_of_the_session() {
    let mut pane = Pane::ready("flow-quota").await;
    let id = "flow-quota";
    pane.ui.app.team.on = true;
    let bar = |pane: &mut Pane| pane.screen(120, 30);
    assert!(!bar(&mut pane).contains("5h"));
    pane.daemon.event(id, "usage.updated", quota(19));
    pane.settle().await;
    assert!(bar(&mut pane).contains("5h 19%"));
    pane.daemon
        .event("someone-else", "usage.updated", quota(77));
    pane.settle().await;
    let screen = bar(&mut pane);
    assert!(
        screen.contains("5h 19%") && !screen.contains("77%"),
        "{screen}"
    );

    // It goes with the session.
    start_new_session(&mut pane.ui.app, &pane.ui.client, &pane.ui.tx);
    let create = pane.daemon.expect("session.create").await;
    let mut next = session("flow-quota-2");
    pane.daemon.reply(create.id, next.clone());
    pane.settle().await;
    assert!(!bar(&mut pane).contains("5h"));
    // And comes with one that knows it.
    start_new_session(&mut pane.ui.app, &pane.ui.client, &pane.ui.tx);
    let create = pane.daemon.expect("session.create").await;
    next["sessionId"] = "flow-quota-3".into();
    next["quotaPill"] = "5h 42%".into();
    pane.daemon.reply(create.id, next);
    pane.settle().await;
    assert!(bar(&mut pane).contains("5h 42%"));
}

#[tokio::test]
async fn a_plugin_knows_when_its_card_is_closed() {
    let mut pane = Pane::ready("flow-card").await;
    let code = r#"
        eixo.command({ name = "list", run = function()
          eixo.open({
            title = "List",
            rows = {
              { "one", run = function() eixo.toast("picked one") end },
              { "two", run = function() eixo.toast("picked two") end },
            },
            actions = { { key = "Ctrl+G", label = "go", run = function() eixo.toast("went") end } },
          })
        end })
        eixo.command({ name = "ask", run = function() eixo.toast(tostring(eixo.is_open())) end })
    "#;
    pane.plugin(code);
    pane.enter("/list");
    pane.settle().await;
    assert!(pane.card_shows());
    pane.key(KeyCode::Down, NONE);
    pane.key(KeyCode::Enter, NONE);
    pane.settle().await;
    assert_eq!(pane.toast(), "picked two");
    pane.click("one", 100, 30);
    pane.settle().await;
    assert_eq!(pane.toast(), "picked one");
    pane.key(KeyCode::Char('g'), KeyModifiers::CONTROL);
    pane.settle().await;
    assert_eq!(pane.toast(), "went");

    // By Esc, by a click beside it, and by another modal in its place.
    for way in 0..3 {
        let ask = PluginMsg::Command {
            name: "/ask".into(),
            arg: String::new(),
        };
        pane.ui.on_plugin_msg(ask);
        assert_eq!(pane.toast(), "true", "{way}");
        match way {
            0 => pane.key(KeyCode::Esc, NONE),
            1 => {
                pane.draw(100, 30);
                pane.mouse(MouseEventKind::Down(MouseButton::Left), 1, 1);
                pane.mouse(MouseEventKind::Up(MouseButton::Left), 1, 1);
            }
            _ => {
                let help = InternalMsg::RunTarget("help".into());
                pane.ui.on_internal(help);
                assert_eq!(pane.ui.app.overlay, Overlay::Help);
                pane.key(KeyCode::Esc, NONE);
            }
        }
        assert_eq!(pane.ui.app.overlay, Overlay::None, "{way}");
        pane.enter("/ask");
        pane.settle().await;
        assert_eq!(pane.toast(), "false", "{way}");
        pane.enter("/list");
        pane.settle().await;
        assert!(pane.card_shows());
    }
    // A plugin that is gone takes its card along.
    pane.plugin("");
    assert_eq!(pane.ui.app.overlay, Overlay::None);
}

#[tokio::test]
async fn what_goes_wrong_in_a_plugin_shows_as_a_toast() {
    let mut pane = Pane::ready("flow-plugin-error").await;
    pane.plugin("nonsense(");
    assert_eq!(
        pane.toast(),
        "Plugin mine: mine.lua:1: unexpected symbol near <eof>"
    );
    pane.plugin(r#"eixo.on("turn.started", function() error("no luck") end)"#);
    let started = json!({ "turnId": "t1" });
    pane.daemon
        .event("flow-plugin-error", "turn.started", started);
    pane.settle().await;
    assert_eq!(pane.toast(), "Plugin mine: mine.lua:1: no luck");
    let error = pane.ui.app.plugins.list[0].error.as_deref();
    assert_eq!(error, Some("mine.lua:1: no luck"));
}

#[tokio::test]
async fn a_changed_settings_file_changes_the_look_and_not_what_agents_may_do() {
    let (mut pane, _) = with_worker("flow-look").await;
    let read = |text: &str| {
        let settings: Settings = serde_json::from_str(text).unwrap();
        (settings.normalized(), None)
    };
    let (mode, hook) = {
        let own = &pane.ui.app.settings;
        (own.default_permission_mode.clone(), own.secret_hook.clone())
    };
    let changed = pane.ui.take_settings(read(
        r##"{"bar": ["hey {context.percent}"], "bar_separator": "/", "colors": {"accent": "#123456"},
             "default_permission_mode": "bypass", "permission_bypass_all": true,
             "bypass_safety_prompts": "allow", "secret_hook": "cat"}"##,
    ));
    assert!(changed);
    let accent = Color::Rgb(0x12, 0x34, 0x56);
    let worker = &pane.ui.app.team.workers[0].app;
    for app in [&pane.ui.app, worker] {
        assert_eq!(app.settings.bar, ["hey {context.percent}".into()]);
        assert_eq!(app.settings.bar_separator, "/");
        assert_eq!(app.theme.accent, accent);
    }
    let own = &pane.ui.app.settings;
    assert_eq!(own.default_permission_mode, mode);
    assert_eq!(own.secret_hook, hook);
    assert!(!own.permission_bypass_all && !pane.ui.app.is_lifted());

    pane.ui
        .take_settings(read(r#"{"bar": ["{modle}"], "theme": "nope"}"#));
    assert!(pane.toast().contains("bar[0]: there is no item {modle}"));
    // One that cannot be read is being written, most likely.
    let broken = (Settings::default(), Some("cannot be read".to_string()));
    pane.ui.take_settings(broken);
    assert_eq!(pane.toast(), "cannot be read");
    assert_eq!(pane.ui.app.settings.theme, "nope");
}

#[tokio::test]
async fn a_plugin_can_run_commands_write_a_prompt_and_wait() {
    let mut pane = Pane::ready("flow-plugin-does").await;
    pane.plugin(
        r#"
        eixo.after(0.05, function() eixo.bar("later", { click = function() eixo.slash("/help") end }) end)
        eixo.run("cat; pwd; echo oops >&2; exit 3", { stdin = "in ", cwd = "/" }, function(r)
          eixo.compose(r.stdout .. r.stderr .. r.code)
        end)
        "#,
    );
    pane.until("answered", |ui| !ui.app.composer_text.is_empty())
        .await;
    assert_eq!(pane.ui.app.composer_text, "in /\noops\n3");
    pane.until("later", |ui| ui.app.plugins.items.contains_key("mine"))
        .await;
    pane.ui.app.settings.bar = vec!["{mine}".into()];
    pane.click("later", 100, 30);
    pane.settle().await;
    assert_eq!(pane.ui.app.overlay, Overlay::Help);
}

#[tokio::test]
async fn the_bar_shows_the_branch_that_a_plugin_or_an_agent_went_to() {
    let mut pane = Pane::ready("flow-branch").await;
    let folder = std::env::temp_dir().join(format!("eixo-flow-branch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let switch_to = |branch: &str| {
        let head = format!("symbolic-ref HEAD refs/heads/{branch}");
        let git = std::process::Command::new("git")
            .current_dir(&folder)
            .args(head.split(' '))
            .status();
        assert!(git.unwrap().success());
    };
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&folder)
        .status();
    assert!(init.unwrap().success());
    pane.ui.app.cwd = folder.display().to_string();

    pane.plugin(r#"eixo.run({ "git", "symbolic-ref", "HEAD", "refs/heads/one" }, function() end)"#);
    pane.until("on one", |ui| ui.app.git_branch.as_deref() == Some("one"))
        .await;
    switch_to("two");
    let ended = json!({ "turnId": "t1", "status": "completed" });
    pane.daemon.event("flow-branch", "turn.completed", ended);
    pane.until("on two", |ui| ui.app.git_branch.as_deref() == Some("two"))
        .await;
    std::fs::remove_dir_all(&folder).unwrap();
}

#[tokio::test]
async fn a_plugin_that_starts_itself_again_does_not_go_on_for_ever() {
    let mut pane = Pane::ready("flow-plugin-loop").await;
    pane.plugin(
        r#"
        local n = 0
        eixo.command({ name = "again", run = function()
          n = n + 1
          eixo.bar(tostring(n))
          eixo.slash("/again")
        end })
        eixo.on("turn.started", function() eixo.slash("/again") end)
        "#,
    );
    let started = json!({ "turnId": "t1" });
    pane.daemon
        .event("flow-plugin-loop", "turn.started", started);
    tokio::time::timeout(Duration::from_secs(5), pane.settle())
        .await
        .expect("it goes on");
    assert!(pane.toast().contains("wants too much at once"));
    let runs: usize = pane.ui.app.plugins.items["mine"].pieces[0]
        .text
        .parse()
        .unwrap();
    assert!((10..200).contains(&runs), "{runs}");
}

#[tokio::test]
async fn the_bridge_is_not_asked_for_harnesses_again_and_again() {
    let mut pane = Pane::ready("flow-harnesses").await;
    pane.enter("/usage");
    // Nobody answers what is not expected.
    for _ in 0..3 {
        pane.settle().await;
        pane.daemon
            .event("flow-harnesses", "turn.started", json!({ "turnId": "t" }));
        pane.key(KeyCode::Char('r'), NONE);
    }
    pane.settle().await;
    let asked = pane.daemon.called();
    assert_eq!(
        asked.iter().filter(|m| *m == "driver.list").count(),
        1,
        "{asked:?}"
    );
}

#[tokio::test]
async fn an_entry_of_the_bar_shows_what_its_command_prints() {
    let mut pane = Pane::ready("flow-bar-run").await;
    let run = |run: &str, text: &str| crate::state::bar::BarEntry {
        text: text.into(),
        run: run.into(),
        ..Default::default()
    };
    // The session comes as JSON on stdin.
    let session = r#"grep -o '"id":"[^"]*"'"#;
    pane.ui.app.settings.bar = vec![
        run(session, "<{output}>"),
        run(r"printf '\n  \033[31mfirst\033[0m  \nsecond\n'", ""),
        run("echo broken >&2; exit 1", "never {output}"),
    ];
    pane.ui.run_plugins();
    pane.until("shown", |ui| ui.app.bar_outputs.len() == 3)
        .await;
    let screen = pane.screen(120, 30);
    assert!(screen.contains(r#"<"id":"flow-bar-run">"#), "{screen}");
    assert!(
        screen.contains("first") && !screen.contains("second"),
        "{screen}"
    );
    assert!(!screen.contains("never"), "{screen}");
    assert!(pane.ui.next_due().unwrap() > Instant::now() + Duration::from_secs(50));

    // Those that are gone from the settings do not run any more.
    pane.ui.app.settings.bar = Vec::new();
    pane.ui.run_plugins();
    assert!(pane.ui.app.bar_outputs.is_empty() && pane.ui.next_due().is_none());
}

#[tokio::test]
async fn a_command_that_takes_too_long_is_killed_with_all_it_started() {
    let mut pane = Pane::ready("flow-kill").await;
    let marks = std::env::temp_dir().join(format!("eixo-flow-kill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&marks);
    std::fs::create_dir_all(&marks).unwrap();
    // The one in the background holds the output open, so the command is not done without it.
    let code = r#"
        eixo.run("(sleep 1; touch late) & echo $! > child; echo started", {
          cwd = "MARKS", timeout = 0.4,
        }, function(result, err) eixo.bar(tostring(result) .. " " .. err) end)
    "#;
    pane.plugin(&code.replace("MARKS", marks.to_str().unwrap()));
    pane.until("stopped", |ui| ui.app.plugins.items.contains_key("mine"))
        .await;
    let said = &pane.ui.app.plugins.items["mine"].pieces[0].text;
    assert_eq!(said, "nil took longer than 400ms");
    assert!(marks.join("child").exists());
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert!(!marks.join("late").exists());
    let _ = std::fs::remove_dir_all(&marks);
}

#[tokio::test]
async fn the_output_of_a_command_is_cut_and_the_command_goes_on() {
    let mut pane = Pane::ready("flow-much").await;
    pane.plugin(
        r#"
        eixo.run("head -c 3000000 /dev/zero | tr '\\0' x; echo done >&2", function(r)
          eixo.bar(#r.stdout .. " " .. r.stderr .. r.code)
        end)
        "#,
    );
    pane.until("done", |ui| ui.app.plugins.items.contains_key("mine"))
        .await;
    let said = &pane.ui.app.plugins.items["mine"].pieces[0].text;
    assert_eq!(said, "1048576 done 0");
}

#[tokio::test]
async fn the_usage_card_shows_the_most_important_on_a_narrow_screen() {
    let mut pane = Pane::ready("flow-usage-narrow").await;
    pane.enter("/usage");
    pane.settle().await;
    pane.answer_usage("claudeAgent", quota(24)).await;
    let app = &mut pane.ui.app;
    app.token_details.session_turns = 3;
    app.token_details.session_input_tokens = 300_000;
    app.token_details.session_cached_input_tokens = 255_000;
    app.token_details.session_cost_usd = 0.72;
    app.token_details.session_priced_turns = 3;
    app.team.closed = crate::team::Spent {
        executors: 2,
        input: 100_000,
        cached: 80_000,
        output: 2_000,
        cost_usd: 0.05,
    };
    // The card follows what the session does, also when it is not asked to.
    pane.ui.run_plugins();
    for (width, height) in [(160, 50), (40, 24)] {
        let screen = pane.screen(width, height);
        for text in [
            " 24%",
            "Session Tokens & Cost",
            "85% hit",
            "$0.72",
            "+ Team    2 executors",
        ] {
            assert!(
                screen.contains(text),
                "{text} at {width}x{height}: {screen}"
            );
        }
    }
    let team = "in 100k (80% cached) · out 2k · ~$0.050";
    assert!(pane.screen(160, 50).contains(team));
}

fn rules_list(taken: bool, enabled: bool, path: &str) -> Value {
    json!({
        "rulesDir": "/r", "driver": "claudeAgent", "channel": "system_prompt",
        "usedBytes": 900, "maxBytes": 12000, "taken": taken,
        "rules": [
            {
                "id": "show_media", "description": null, "builtIn": true, "enabled": enabled,
                "harnesses": null, "sessions": ["interactive"], "order": 10, "bytes": 458,
                "path": null, "text": "Call the \u{1b}[31mtool.", "state": "on", "reason": null,
                "inSession": true, "pending": !enabled,
            },
            {
                "id": "pnpm", "description": "Package manager", "builtIn": false, "enabled": true,
                "harnesses": null, "sessions": ["interactive"], "order": 100, "bytes": 20,
                "path": path, "text": "Use pnpm.", "state": "on", "reason": null,
                "inSession": true, "pending": false,
            },
        ],
    })
}

#[tokio::test]
async fn rules_are_switched_and_read_from_the_list() {
    let mut pane = Pane::ready("flow-rules").await;
    let file = std::env::temp_dir().join(format!("eixo-flow-rules-{}.md", std::process::id()));
    std::fs::write(&file, "Use pnpm, from the file.").unwrap();
    let path = file.to_str().unwrap();

    pane.enter("/rules");
    assert!(pane.screen(100, 30).contains("Loading rules…"));
    let list = pane.daemon.expect("rules.list").await;
    assert_eq!(list.params, json!({ "sessionId": "flow-rules" }));
    pane.daemon.reply(list.id, rules_list(true, true, path));
    pane.settle().await;
    assert!(pane.screen(100, 30).contains("☑  show_media"));

    for (taken, said) in [
        (true, "Rule show_media is off from the next /new"),
        (false, "Rule show_media is off in this session"),
    ] {
        pane.ui.app.overlay_data = rules_list(taken, true, path);
        pane.key(KeyCode::Char(' '), KeyModifiers::NONE);
        let toggle = pane.daemon.expect("rules.toggle").await;
        let wanted = json!({ "sessionId": "flow-rules", "id": "show_media", "enabled": false });
        assert_eq!(toggle.params, wanted);
        pane.daemon.reply(toggle.id, rules_list(taken, false, path));
        pane.settle().await;
        assert_eq!(pane.toast(), said);
        assert!(pane.screen(100, 30).contains("☐  show_media"));
    }
    pane.click("☐", 100, 30);
    let toggle = pane.daemon.expect("rules.toggle").await;
    assert_eq!(toggle.params["enabled"], true);
    pane.daemon.fail(toggle.id, "disk is full");
    pane.settle().await;
    assert!(pane.toast().contains("disk is full"));
    assert!(pane.screen(100, 30).contains("☐  show_media"));

    pane.ui.app.overlay_data = rules_list(true, true, path);
    pane.ui.app.overlay_data["rules"][1]["path"] = Value::Null;
    pane.ui.app.overlay_selected = 1;
    pane.daemon.called();
    pane.key(KeyCode::Char(' '), KeyModifiers::NONE);
    pane.settle().await;
    assert_eq!(pane.toast(), "The file of this rule is gone");
    assert!(pane.daemon.called().is_empty());
    pane.ui.app.overlay_selected = 0;

    pane.key(KeyCode::Char('y'), KeyModifiers::NONE);
    assert!(pane.toast().contains("has no file"));
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(pane.ui.app.overlay, Overlay::DocDiff);
    assert_eq!(pane.ui.app.doc_content, "Call the tool.");
    assert_eq!(pane.ui.app.doc_path, None);
    pane.key(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(pane.ui.app.overlay, Overlay::None);

    // It is read again, and the filter takes the letters that are keys otherwise.
    pane.enter("/rules");
    let list = pane.daemon.expect("rules.list").await;
    pane.daemon.reply(list.id, rules_list(true, true, path));
    pane.settle().await;
    pane.type_text("/npm");
    let screen = pane.screen(40, 24);
    assert!(screen.contains("Type to filter · Enter done"), "{screen}");
    assert!(
        screen.contains("☑  pnpm") && !screen.contains("show_media"),
        "{screen}"
    );
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(pane.ui.app.doc_content, "Use pnpm, from the file.");
    assert_eq!(pane.ui.app.doc_path.as_deref(), Some(path));
    pane.ui.app.close_overlay();

    pane.enter("/rules");
    let list = pane.daemon.expect("rules.list").await;
    pane.daemon.reply(list.id, rules_list(true, true, path));
    pane.settle().await;
    pane.type_text("/x");
    for overlay in [Overlay::Rules, Overlay::Rules, Overlay::None] {
        pane.key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(pane.ui.app.overlay, overlay);
    }
    let _ = std::fs::remove_file(file);
}

#[tokio::test]
async fn one_toast_names_new_rules_and_those_left_out() {
    let mut pane = Pane::ready("flow-rules-toast").await;
    for (payload, said) in [
        (json!({ "skipped": [], "changed": [] }), ""),
        (
            json!({ "skipped": [], "changed": [{ "id": "x", "isNew": true }] }),
            "New rule: x (see /rules)",
        ),
        (
            json!({ "skipped": [{ "id": "z", "reason": "Unknown key." }], "changed": [] }),
            "Rule z was left out: Unknown key (see /rules)",
        ),
        (
            json!({
                "skipped": [{ "id": "y", "reason": "over budget" }, { "id": "z", "reason": "Unknown key." }],
                "changed": [
                    { "id": "a", "isNew": true }, { "id": "b", "isNew": false }, { "id": "c", "isNew": true },
                ],
            }),
            "New rules: a, c · Changed rule: b · Left out: y, z (see /rules)",
        ),
    ] {
        pane.ui.app.status_toast = None;
        pane.daemon
            .event("flow-rules-toast", "session.rules", payload);
        pane.settle().await;
        assert_eq!(pane.toast(), said);
    }
}

/// `/doc` shows a picture as a picture, and names a file that is not there.
#[tokio::test]
async fn doc_shows_every_kind_of_file() {
    let dir = std::env::temp_dir().join(format!("eixo-flow-doc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("shot.png"), [0x89, b'P', b'N', b'G', 0, 1]).unwrap();
    std::fs::write(dir.join("notes.md"), "# Notes").unwrap();
    let mut pane = Pane::ready("flow-doc").await;
    pane.ui.app.cwd = std::fs::canonicalize(&dir).unwrap().display().to_string();

    pane.enter("/doc shot.png");
    assert_eq!(pane.ui.app.doc_title, "shot.png");
    assert!(
        matches!(&pane.ui.app.doc_mode, crate::state::app::DocViewerMode::Media { kind, .. } if kind == "image"),
        "{:?}",
        pane.ui.app.doc_mode
    );
    pane.ui.app.close_overlay();
    pane.enter("/doc notes.md");
    assert_eq!(pane.ui.app.doc_content, "# Notes");

    pane.ui.app.close_overlay();
    pane.enter("/doc gone.md");
    assert!(pane.toast().contains("File not found"));
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn an_edit_is_not_done_while_it_waits_for_the_user_or_after_it_was_stopped() {
    let id = "flow-edit-waits";
    let mut pane = Pane::ready(id).await;
    pane.enter("edit it");
    for (status, shown) in [
        ("waiting", "Editing notes/a.txt"),
        ("interrupted", "✗ Edited notes/a.txt"),
        ("completed", "✓ Edited notes/a.txt"),
    ] {
        let summary = json!({
            "id": "e1", "itemType": "file_change", "status": status,
            "label": "Edited notes/a.txt", "filePath": "notes/a.txt", "actionKind": "edit",
        });
        pane.daemon
            .event(id, "tool.updated", json!({ "summary": summary, "seq": 1 }));
        pane.settle().await;
        let screen = pane.screen(80, 24);
        assert!(screen.contains(shown), "{status}: {screen}");
    }
}

#[tokio::test]
async fn help_button_opens_help_and_normal_shortcuts_work_without_cluttering_help() {
    let mut pane = Pane::ready("flow-shortcuts").await;

    // Default bar has a clickable [?] button on the bottom right at both wide and narrow sizes.
    for (w, h) in [(160, 50), (40, 24)] {
        pane.ui.app.close_overlay();
        pane.click("[?]", w, h);
        pane.settle().await;
        assert_eq!(pane.ui.app.overlay, Overlay::Help, "{w}x{h}");
    }

    // Basic clipboard/selection editing shortcuts are not listed in /help.
    let help_ids: Vec<String> = filtered_help_items_for_app(&pane.ui.app, "")
        .into_iter()
        .map(|e| e.id)
        .collect();
    for omitted in ["copy", "paste", "select-all"] {
        assert!(!help_ids.iter().any(|id| id == omitted), "{help_ids:?}");
    }

    // Clipboard text paste works while an overlay filter is open.
    pane.ui
        .on_internal(InternalMsg::ClipboardPasted(Ok(ClipboardPayload::Text(
            "compact\n".into(),
        ))));
    assert_eq!(pane.ui.app.overlay_query, "compact ");
    pane.ui.app.close_overlay();

    // Ctrl+Shift+C with no selection neither clears the composer nor quits.
    pane.type_text("hello world foo/bar");
    let ctrl_shift = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
    pane.key(KeyCode::Char('C'), ctrl_shift);
    assert_eq!(pane.ui.app.composer_text, "hello world foo/bar");
    assert!(!pane.ui.app.should_quit);

    // Normal word navigation, selection, copy, and deletion shortcuts work in the composer.
    pane.key(KeyCode::Left, KeyModifiers::CONTROL);
    assert_eq!(pane.ui.app.composer_cursor, "hello world foo/".len());
    pane.key(KeyCode::Left, ctrl_shift);
    assert_eq!(pane.ui.app.selected_composer_text().as_deref(), Some("/"));
    pane.key(KeyCode::Char('C'), ctrl_shift);
    assert!(pane.toast().contains("Copied 1 char"), "{}", pane.toast());

    pane.key(KeyCode::End, KeyModifiers::CONTROL);
    pane.key(KeyCode::Backspace, KeyModifiers::CONTROL);
    assert_eq!(pane.ui.app.composer_text, "hello world foo/");
    pane.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!(pane.ui.app.composer_text, "hello world foo");
    pane.key(KeyCode::Home, KeyModifiers::CONTROL);
    pane.key(KeyCode::Delete, KeyModifiers::CONTROL);
    assert_eq!(pane.ui.app.composer_text, " world foo");
    pane.key(KeyCode::Right, KeyModifiers::CONTROL);
    pane.key(KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert_eq!(pane.ui.app.composer_text, " world");
    pane.key(KeyCode::Home, KeyModifiers::NONE);
    pane.key(KeyCode::Char('e'), KeyModifiers::CONTROL);
    assert_eq!(pane.ui.app.composer_cursor, pane.ui.app.composer_text.len());

    // Viewer does not quit on Ctrl+Shift+C when nothing is selected.
    pane.ui.app.role = PaneRole::Viewer;
    pane.ui.app.clear_selection();
    pane.key(KeyCode::Char('C'), ctrl_shift);
    assert!(!pane.ui.app.should_quit);
}

#[tokio::test]
async fn second_main_pane_cannot_erase_newer_turn_and_ownership_transfers_after_release() {
    let sid = "flow-b3-shared-owner";
    let mut pane_a = Pane::ready(sid).await;
    let mut t1 = TurnState::new("t-1".into(), "first prompt".into());
    t1.append_assistant_delta("a-1", "first answer");
    t1.completed = true;
    pane_a.ui.app.turns.push(t1.clone());
    persist_session_sync(&mut pane_a.ui.app).unwrap();

    // Second main pane opens the same session while Pane A still owns it -> demoted to read-only Viewer.
    let mut pane_b = Pane::ready(sid).await;
    assert_eq!(pane_b.ui.app.role, PaneRole::Viewer);
    assert!(pane_b.ui.app.session_owner.is_none());
    assert!(
        pane_b.toast().contains("--view") || pane_b.toast().contains("/fork"),
        "{}",
        pane_b.toast()
    );

    // Pane A submits and completes a second prompt.
    let mut t2 = TurnState::new("t-2".into(), "second prompt".into());
    t2.append_assistant_delta("a-2", "second answer");
    t2.completed = true;
    pane_a.ui.app.turns.push(t2);

    // Order 1: A saves, then B tries to save (viewer cannot write, turn 2 stays intact).
    persist_session_sync(&mut pane_a.ui.app).unwrap();
    let _ = persist_session_sync(&mut pane_b.ui.app);

    let (saved, hidden) = history::load_turns_windowed(sid, 10).unwrap();
    assert_eq!(hidden, 0);
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].id, "t-1");
    assert_eq!(saved[0].user_prompt, "first prompt");
    assert_eq!(saved[1].id, "t-2");
    assert_eq!(saved[1].user_prompt, "second prompt");
    assert_eq!(saved[1].assistant_items[0].1, "second answer");
    assert_eq!(history::find_session(sid).unwrap().turn_count, 2);

    // Order 2: A exits/drops (simulating close/crash), then B drops.
    drop(pane_a);
    drop(pane_b);

    // Ownership transfers cleanly to a new pane after reloading the latest state from disk.
    let mut pane_c = Pane::ready(sid).await;
    assert_eq!(pane_c.ui.app.role, PaneRole::Main);
    assert!(pane_c.ui.app.session_owner.is_some());
    let (loaded, hidden) = history::load_turns_windowed(sid, 10).unwrap();
    pane_c.ui.app.turns = loaded;
    pane_c.ui.app.hidden_earlier_turns = hidden;
    pane_c
        .ui
        .app
        .session_owner
        .as_ref()
        .unwrap()
        .note_durable_turns(hidden + pane_c.ui.app.turns.len());
    let mut t3 = TurnState::new("t-3".into(), "third prompt".into());
    t3.append_assistant_delta("a-3", "third answer");
    t3.completed = true;
    pane_c.ui.app.turns.push(t3);
    persist_session_sync(&mut pane_c.ui.app).unwrap();

    let (final_turns, _) = history::load_turns_windowed(sid, 10).unwrap();
    assert_eq!(final_turns.len(), 3);
    assert_eq!(final_turns[2].id, "t-3");
    assert_eq!(final_turns[2].assistant_items[0].1, "third answer");
    assert_eq!(history::find_session(sid).unwrap().turn_count, 3);
}

#[tokio::test]
async fn interactive_resume_refuses_session_owned_by_another_pane() {
    let owned_sid = "flow-b3-resume-owned";
    let mut owner = Pane::ready(owned_sid).await;
    let mut t1 = TurnState::new("t-1".into(), "owned turn".into());
    t1.completed = true;
    owner.ui.app.turns.push(t1);
    persist_session_sync(&mut owner.ui.app).unwrap();

    let mut other = Pane::ready("flow-b3-resume-other").await;
    let entry = history::find_session(owned_sid).unwrap();
    resume_entry(&mut other.ui.app, entry, &other.ui.client, &other.ui.tx);
    other.settle().await;

    assert_eq!(other.ui.app.session_id, "flow-b3-resume-other");
    assert!(other.toast().contains("--view"), "{}", other.toast());
    assert!(other.toast().contains("fork"), "{}", other.toast());
}

#[tokio::test]
async fn switching_sessions_and_reacquiring_with_async_jobs_preserves_all_turns() {
    let sid1 = "flow-b3-switch-a";
    let sid2 = "flow-b3-switch-b";
    let mut pane = Pane::ready(sid1).await;
    for i in 1..=2 {
        let mut t = TurnState::new(format!("t-{i}"), format!("prompt {i}"));
        t.completed = true;
        pane.ui.app.turns.push(t);
    }
    // Queue an async save, then immediately start a new session (which flushes & saves sync).
    persist_session(&mut pane.ui.app);
    pane.enter("/new");
    let create = pane.daemon.expect("session.create").await;
    pane.daemon.reply(create.id, session(sid2));
    pane.settle().await;
    assert_eq!(pane.ui.app.session_id, sid2);

    // Switch back to sid1 via resume_entry: lease is re-acquired and all turns are reloaded.
    let entry = history::find_session(sid1).unwrap();
    resume_entry(&mut pane.ui.app, entry, &pane.ui.client, &pane.ui.tx);
    let attach = pane.daemon.expect("session.attach").await;
    pane.daemon.reply(
        attach.id,
        json!({ "attached": true, "session": session(sid1) }),
    );
    pane.settle().await;

    assert_eq!(pane.ui.app.session_id, sid1);
    assert_eq!(pane.ui.app.turns.len(), 2);
    assert_eq!(pane.ui.app.turns[1].id, "t-2");
    assert!(pane
        .ui
        .app
        .session_owner
        .as_ref()
        .is_some_and(|l| l.session_id() == sid1));
}

#[tokio::test]
async fn failed_save_during_session_change_blocks_new_resume_and_fork() {
    let sid = "flow-b4-block-switch";
    let other_sid = "flow-b4-block-switch-target";
    {
        let mut target = Pane::ready(other_sid).await;
        let mut t = TurnState::new("t-other".into(), "other".into());
        t.completed = true;
        target.ui.app.turns.push(t);
        persist_session_sync(&mut target.ui.app).unwrap();
    }

    let mut pane = Pane::ready(sid).await;
    let mut t1 = TurnState::new("t-1".into(), "first".into());
    t1.completed = true;
    pane.ui.app.turns.push(t1);
    persist_session_sync(&mut pane.ui.app).unwrap();

    // Corrupt local hidden prefix expectation so sync save fails.
    pane.ui.app.hidden_earlier_turns = 4;
    let mut t5 = TurnState::new("t-5".into(), "unsaved".into());
    t5.completed = true;
    pane.ui.app.turns = vec![t5];

    // /new refuses to leave and makes no daemon call.
    pane.enter("/new");
    pane.settle().await;
    assert_eq!(pane.ui.app.session_id, sid);
    assert!(
        pane.toast().contains("Failed to save session"),
        "{}",
        pane.toast()
    );

    // /resume refuses to leave.
    let entry = history::find_session(other_sid).unwrap();
    resume_entry(&mut pane.ui.app, entry, &pane.ui.client, &pane.ui.tx);
    pane.settle().await;
    assert_eq!(pane.ui.app.session_id, sid);

    // /fork refuses to leave.
    pane.enter("/fork");
    pane.settle().await;
    assert_eq!(pane.ui.app.session_id, sid);
    assert_eq!(pane.ui.app.turns.len(), 1);
    assert_eq!(pane.ui.app.turns[0].user_prompt, "unsaved");
}

#[tokio::test]
async fn eviction_waits_for_durable_write_and_recovers_after_async_failure() {
    let sid = "flow-b4-evict-durable";
    let mut pane = Pane::ready(sid).await;
    let app = &mut pane.ui.app;
    app.settings.resume_window_turns = 12;
    app.follow_tail = true;
    for i in 1..=25 {
        let mut t = TurnState::new(format!("t-{i}"), format!("prompt {i}"));
        t.completed = true;
        app.turns.push(t);
    }

    // Without durability confirmation, eviction refuses and keeps all 25 turns in RAM.
    assert_eq!(evict_distant_turns_if_safe(app, &None, false), 0);
    assert_eq!(app.turns.len(), 25);

    // Simulate a failed async save (hidden_earlier = 2 when no file exists yet).
    app.hidden_earlier_turns = 2;
    assert_eq!(evict_distant_turns_if_safe(app, &None, true), 0);
    history::flush_history_writer_checked().unwrap();
    assert!(app.session_owner.as_ref().unwrap().has_error());
    // All 25 turns are still preserved in memory despite the failed async save.
    assert_eq!(app.turns.len(), 25);
    assert_eq!(evict_distant_turns_if_safe(app, &None, true), 0);
    assert!(
        pane.toast().contains("Failed to save session"),
        "{}",
        pane.toast()
    );

    // Recover: fix hidden_earlier_turns back to 0 and save; once durable, eviction succeeds.
    pane.ui.app.hidden_earlier_turns = 0;
    persist_session(&mut pane.ui.app);
    history::flush_history_writer_checked().unwrap();
    assert!(!pane.ui.app.session_owner.as_ref().unwrap().has_error());
    let evicted = evict_distant_turns_if_safe(&mut pane.ui.app, &None, true);
    assert_eq!(evicted, 13);
    assert_eq!(pane.ui.app.turns.len(), 12);
    assert_eq!(pane.ui.app.hidden_earlier_turns, 13);

    // All 25 turns are durably on disk.
    let (on_disk, _) = history::load_turns_windowed(sid, 50).unwrap();
    assert_eq!(on_disk.len(), 25);
    assert_eq!(on_disk[0].id, "t-1");
    assert_eq!(on_disk[24].id, "t-25");
}

#[tokio::test]
async fn reload_aborts_and_shutdown_writes_recovery_copy_on_save_failure() {
    let sid = "flow-b4-reload-shutdown";
    let mut pane = Pane::ready(sid).await;
    let mut t1 = TurnState::new("t-1".into(), "first".into());
    t1.completed = true;
    pane.ui.app.turns.push(t1);
    persist_session_sync(&mut pane.ui.app).unwrap();

    // Corrupt local expectation so save will fail with short prefix (file has 1, expects 4).
    pane.ui.app.hidden_earlier_turns = 4;
    let mut t5 = TurnState::new("t-5".into(), "unsaved fifth".into());
    t5.completed = true;
    pane.ui.app.turns = vec![t5];

    // Hot-reload MUST abort and propagate the error instead of exec'ing with unsaved turns.
    let exe = std::env::current_exe().unwrap();
    let reload_err = pane
        .ui
        .save_for_reload(Some(&exe), "test reload".into())
        .unwrap_err();
    assert!(reload_err.contains("only has 1"), "{reload_err}");

    // Original 1-turn file on disk is untouched.
    let (on_disk, _) = history::load_turns_windowed(sid, 10).unwrap();
    assert_eq!(on_disk.len(), 1);
    assert_eq!(on_disk[0].id, "t-1");

    // Shutdown writes a recovery copy and returns a visible sanitized warning with its path.
    pane.ui.app.intentional_exit = true;
    let hint = pane.ui.shut_down(false).await.expect("exit warning");
    assert!(
        !hint.contains('\x1b'),
        "warning must be sanitized: {hint:?}"
    );
    assert!(hint.contains("Warning: failed to save session"), "{hint}");
    assert!(hint.contains("Recovery copy saved to: "), "{hint}");
    let rec_path = hint
        .lines()
        .find_map(|l| l.strip_prefix("Recovery copy saved to: "))
        .unwrap();
    let raw = std::fs::read(rec_path).unwrap();
    let snap: history::RecoverySnapshot = serde_json::from_slice(&raw).unwrap();
    assert_eq!(snap.meta.session_id, sid);
    assert_eq!(snap.hidden_earlier_turns, 4);
    assert_eq!(snap.turns.len(), 1);
    assert_eq!(snap.turns[0].user_prompt, "unsaved fifth");
    let _ = std::fs::remove_file(rec_path);
}

#[tokio::test]
async fn failed_fork_copy_keeps_original_session_intact() {
    let sid = "flow-b4-fork-fail-src";
    let mut pane = Pane::ready(sid).await;
    for i in 1..=4 {
        let mut t = TurnState::new(format!("t-{i}"), format!("prompt {i}"));
        t.completed = true;
        pane.ui.app.turns.push(t);
    }
    persist_session_sync(&mut pane.ui.app).unwrap();
    pane.ui.app.turns.drain(..3);
    pane.ui.app.hidden_earlier_turns = 3;

    pane.enter("/fork");
    let fork = pane.daemon.expect("session.fork").await;
    // Truncate the source file while session.fork is in flight to simulate a failed fork copy.
    let src_file = history::sessions_dir().join(format!("{sid}.jsonl"));
    std::fs::write(&src_file, b"").unwrap();
    pane.daemon.reply(fork.id, session("flow-b4-fork-fail-dst"));
    pane.settle().await;

    // Fork copy failed -> stayed on original session and closed the unused forked session.
    assert_eq!(pane.ui.app.session_id, sid);
    assert!(
        pane.toast()
            .contains("Could not copy session history for fork"),
        "{}",
        pane.toast()
    );
    let close = pane.daemon.expect("session.close").await;
    assert_eq!(close.params["sessionId"], "flow-b4-fork-fail-dst");
}

#[tokio::test]
async fn rollback_command_two_step_flow_scope_toggle_and_rpc_contract() {
    let mut pane = Pane::ready("flow-rollback-cmd").await;
    pane.ui.app.daemon_supports_rewind = true;
    pane.ui.app.turns = (1..=3).map(worked_turn).collect();

    pane.enter("/rollback 2");
    pane.settle().await;
    assert_eq!(pane.ui.app.overlay, Overlay::RollbackConfirm);
    let st = pane.ui.app.rollback_confirm.as_ref().unwrap();
    assert_eq!(st.step, crate::state::app::RollbackConfirmStep::Review);
    assert!(!st.include_outside_repo);
    assert_eq!(st.turns_to_drop, 2);
    assert_eq!(pane.ui.app.overlay_selected, 2); // Safe default: Cancel (row 2)
    assert!(!pane.daemon.called().contains(&"session.rollback".into()));
    assert!(!pane.daemon.called().contains(&"session.rewind".into()));

    // Toggle outside-repo via Space and 'o'.
    pane.key(KeyCode::Char(' '), KeyModifiers::NONE);
    assert!(
        pane.ui
            .app
            .rollback_confirm
            .as_ref()
            .unwrap()
            .include_outside_repo
    );
    pane.key(KeyCode::Char('o'), KeyModifiers::NONE);
    assert!(
        !pane
            .ui
            .app
            .rollback_confirm
            .as_ref()
            .unwrap()
            .include_outside_repo
    );
    pane.key(KeyCode::Char(' '), KeyModifiers::NONE);
    assert!(
        pane.ui
            .app
            .rollback_confirm
            .as_ref()
            .unwrap()
            .include_outside_repo
    );

    // Move up to row 1 ("Continue to final confirmation") and press Enter -> Step 2, still no RPC.
    pane.key(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(pane.ui.app.overlay_selected, 1);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    pane.settle().await;
    assert_eq!(pane.ui.app.overlay, Overlay::RollbackConfirm);
    assert_eq!(
        pane.ui.app.rollback_confirm.as_ref().unwrap().step,
        crate::state::app::RollbackConfirmStep::ConfirmDestructive
    );
    assert_eq!(pane.ui.app.overlay_selected, 0); // Safe default: Cancel
    assert!(!pane.daemon.called().contains(&"session.rollback".into()));

    // Backspace returns to Step 1 preserving toggle, turn it back off, advance again.
    pane.key(KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(
        pane.ui.app.rollback_confirm.as_ref().unwrap().step,
        crate::state::app::RollbackConfirmStep::Review
    );
    assert_eq!(pane.ui.app.overlay_selected, 2);
    pane.key(KeyCode::Char(' '), KeyModifiers::NONE);
    assert!(
        !pane
            .ui
            .app
            .rollback_confirm
            .as_ref()
            .unwrap()
            .include_outside_repo
    );
    pane.key(KeyCode::Up, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        pane.ui.app.rollback_confirm.as_ref().unwrap().step,
        crate::state::app::RollbackConfirmStep::ConfirmDestructive
    );

    // Explicitly move to row 2 ("Roll back files & conversation now") and confirm.
    pane.key(KeyCode::Down, KeyModifiers::NONE);
    pane.key(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(pane.ui.app.overlay_selected, 2);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);

    let req = pane.daemon.expect("session.rollback").await;
    assert_eq!(req.params["turns"], 2);
    assert!(req.params.get("rollbackFiles").is_none());
    assert_eq!(req.params["includeOutsideRepo"], false);

    pane.daemon.reply(
        req.id,
        json!({
            "ok": true,
            "rewound": 2,
            "remainingTurns": 1,
            "message": "Rolled back 2 files (1 skipped outside repo)",
        }),
    );
    pane.settle().await;
    assert_eq!(pane.ui.app.turns.len(), 1);
    assert_eq!(pane.ui.app.composer_text, "prompt 2");
    assert!(
        pane.toast()
            .contains("Rolled back 2 files (1 skipped outside repo)"),
        "{}",
        pane.toast()
    );
    assert!(
        pane.toast().contains("prompt restored to composer"),
        "{}",
        pane.toast()
    );
}

#[tokio::test]
async fn rollback_message_click_path_partial_file_failure_and_preflight_error() {
    let mut pane = Pane::ready("flow-rollback-click").await;
    pane.ui.app.daemon_supports_rewind = true;
    pane.ui.app.turns = (1..=3).map(worked_turn).collect();

    // Simulate clicking user message on turn 2 (index 1) -> drops 2 turns.
    open_message_actions(&mut pane.ui.app, 1, MessageRole::User);
    assert_eq!(pane.ui.app.overlay, Overlay::MessageActions);
    pane.key(KeyCode::Char('b'), KeyModifiers::NONE);
    assert_eq!(pane.ui.app.overlay, Overlay::RollbackConfirm);
    assert_eq!(
        pane.ui.app.rollback_confirm.as_ref().unwrap().turns_to_drop,
        2
    );

    // Enable outside-repo, advance to step 2 (row 1), confirm (row 2).
    pane.key(KeyCode::Char('o'), KeyModifiers::NONE);
    pane.key(KeyCode::Up, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    pane.key(KeyCode::Down, KeyModifiers::NONE);
    pane.key(KeyCode::Down, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);

    let req = pane.daemon.expect("session.rollback").await;
    assert_eq!(req.params["turns"], 2);
    assert!(req.params.get("rollbackFiles").is_none());
    assert_eq!(req.params["includeOutsideRepo"], true);

    // Case 1: Daemon preflight failure (ok: false) -> turns stay untouched and error is surfaced.
    pane.daemon.reply(
        req.id,
        json!({
            "ok": false,
            "message": "No file checkpoint available for turn 2",
        }),
    );
    pane.settle().await;
    assert_eq!(pane.ui.app.turns.len(), 3);
    assert!(
        pane.toast()
            .contains("No file checkpoint available for turn 2"),
        "{}",
        pane.toast()
    );

    // Case 2: Conversation already rewound but files partially failed (ok: true, filesOk: false)
    // -> conversation IS updated AND warning is surfaced first in toast.
    open_message_actions(&mut pane.ui.app, 1, MessageRole::User);
    pane.key(KeyCode::Char('b'), KeyModifiers::NONE);
    pane.key(KeyCode::Up, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    pane.key(KeyCode::Down, KeyModifiers::NONE);
    pane.key(KeyCode::Down, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);

    let req2 = pane.daemon.expect("session.rollback").await;
    pane.daemon.reply(
        req2.id,
        json!({
            "ok": true,
            "filesOk": false,
            "rewound": 2,
            "remainingTurns": 1,
            "message": "Conversation rewound, but 1 file could not be restored",
        }),
    );
    pane.settle().await;
    assert_eq!(pane.ui.app.turns.len(), 1);
    assert_eq!(pane.ui.app.composer_text, "prompt 2");
    assert!(
        pane.toast()
            .starts_with("⚠ Conversation rewound, but 1 file could not be restored"),
        "{}",
        pane.toast()
    );
    assert!(
        pane.toast().contains("prompt restored to composer"),
        "{}",
        pane.toast()
    );
}

#[tokio::test]
async fn rollback_safe_cancel_defaults_stale_guard_and_older_daemon_fails_closed() {
    let mut pane = Pane::ready("flow-rollback-safe").await;
    pane.ui.app.daemon_supports_rewind = true;
    pane.ui.app.turns = (1..=2).map(worked_turn).collect();

    // Step 1 default Enter cancels safely without RPC.
    pane.enter("/rollback");
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    pane.settle().await;
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert!(pane.toast().contains("Rollback cancelled"));
    assert!(!pane.daemon.called().contains(&"session.rollback".into()));

    // Step 2 default Enter cancels safely without RPC.
    pane.enter("/rollback");
    pane.key(KeyCode::Up, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        pane.ui.app.rollback_confirm.as_ref().unwrap().step,
        crate::state::app::RollbackConfirmStep::ConfirmDestructive
    );
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    pane.settle().await;
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert!(pane.toast().contains("Rollback cancelled"));
    assert!(!pane.daemon.called().contains(&"session.rollback".into()));

    // Stale conversation guard: if a new turn arrives before final confirm, abort with no RPC.
    pane.enter("/rollback 1");
    pane.key(KeyCode::Up, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    pane.ui.app.turns.push(worked_turn(3));
    pane.key(KeyCode::Down, KeyModifiers::NONE);
    pane.key(KeyCode::Down, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    pane.settle().await;
    assert_eq!(pane.ui.app.overlay, Overlay::None);
    assert!(pane.toast().contains("Conversation changed"));
    assert!(!pane.daemon.called().contains(&"session.rollback".into()));

    // Older daemon without session.rollback fails closed: never falls back to session.create or session.rewind.
    pane.enter("/rollback 1");
    pane.key(KeyCode::Up, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    pane.key(KeyCode::Down, KeyModifiers::NONE);
    pane.key(KeyCode::Down, KeyModifiers::NONE);
    pane.key(KeyCode::Enter, KeyModifiers::NONE);
    let req = pane.daemon.expect("session.rollback").await;
    pane.daemon
        .fail(req.id, "Unknown RPC method: session.rollback");
    pane.settle().await;
    assert_eq!(pane.ui.app.turns.len(), 3);
    assert!(
        pane.toast()
            .contains("Rollback failed: Unknown RPC method: session.rollback"),
        "{}",
        pane.toast()
    );
    assert!(!pane.daemon.called().contains(&"session.rewind".into()));
    assert!(!pane.daemon.called().contains(&"session.create".into()));
}

#[tokio::test]
async fn ordinary_rewind_and_undo_keep_existing_contract() {
    let mut pane = Pane::ready("flow-rewind-unchanged").await;
    pane.ui.app.daemon_supports_rewind = true;
    pane.ui.app.turns = (1..=3).map(worked_turn).collect();

    pane.enter("/rewind 1");
    let req = pane.daemon.expect("session.rewind").await;
    assert_eq!(req.params["turns"], 1);
    assert!(req.params.get("rollbackFiles").is_none());
    assert!(req.params.get("includeOutsideRepo").is_none());
    pane.daemon.reply(
        req.id,
        json!({ "ok": true, "rewound": 1, "remainingTurns": 2 }),
    );
    pane.settle().await;
    assert!(pane
        .toast()
        .contains("Context cleaned (-1 turn, files kept)"));

    pane.ui.app.composer_text.clear();
    pane.enter("/undo 1");
    let req2 = pane.daemon.expect("session.rewind").await;
    assert_eq!(req2.params["turns"], 1);
    assert!(req2.params.get("rollbackFiles").is_none());
    assert!(req2.params.get("includeOutsideRepo").is_none());
}

#[tokio::test]
async fn switching_harness_selects_catalog_default_when_no_saved_default() {
    let mut pane = picker_pane("flow-switch-default", &["claudeAgent", "codex"]).await;
    let models: Vec<ModelInfo> = serde_json::from_value(json!([
        {
            "slug": "gpt-6-sol",
            "name": "GPT-6 Sol",
            "isDefault": false,
            "optionDescriptors": [{
                "id": "reasoningEffort", "label": "Reasoning", "type": "select", "role": "reasoning",
                "options": [
                    { "id": "low", "label": "Low", "isDefault": true },
                    { "id": "high", "label": "High" }
                ]
            }]
        },
        {
            "slug": "gpt-6-luna",
            "name": "GPT-6 Luna",
            "isDefault": true,
            "optionDescriptors": [{
                "id": "reasoningEffort", "label": "Reasoning", "type": "select", "role": "reasoning",
                "options": [
                    { "id": "low", "label": "Low", "isDefault": true },
                    { "id": "high", "label": "High" }
                ]
            }]
        }
    ]))
    .unwrap();
    pane.ui
        .app
        .harness_models
        .insert("codex".into(), Ok(models));
    pane.ui.app.settings.clear_default_model("codex", None);

    trigger_switch_harness(
        &mut pane.ui.app,
        "codex".into(),
        None,
        false,
        &pane.ui.client,
        &pane.ui.tx,
    );
    let switch = pane.daemon.expect("session.switchHarness").await;
    assert_eq!(switch.params["driver"], "codex");
    assert_eq!(switch.params["model"], "gpt-6-luna");
    assert_eq!(switch.params["effort"], "low");
}

#[tokio::test]
async fn interactive_main_session_persists_last_config_on_changes() {
    let mut pane = Pane::ready("flow-last-config").await;
    let dir = default_data_dir().join(format!("flow-last-config-test-{}", now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("last_config.json");
    let _last_config_guard = LastConfig::override_path_for_test(path.clone());

    assert!(should_save_last_config(&pane.ui.app));
    assert_eq!(LastConfig::load_from(&path), None);

    pane.enter("/team on");
    pane.settle().await;
    let loaded = LastConfig::load_from(&path).expect("production save on /team on");
    assert_eq!(loaded.driver, pane.ui.app.driver);
    assert!(loaded.team_on);

    let _ = pane.ui.tx.send(InternalMsg::ModelUpdated {
        session_id: pane.ui.app.session_id.clone(),
        value: json!({
            "model": "claude-opus-5-5",
            "modelName": "Claude Opus 5.5",
            "effort": "high",
            "speed": "fast",
        }),
        show_toast: false,
        toast_override: None,
    });
    pane.settle().await;
    let loaded = LastConfig::load_from(&path).expect("production save on ModelUpdated");
    assert_eq!(loaded.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(loaded.effort.as_deref(), Some("high"));
    assert_eq!(loaded.speed.as_deref(), Some("fast"));
    assert!(loaded.team_on);

    pane.enter("/team off");
    pane.settle().await;
    let loaded = LastConfig::load_from(&path).expect("production save on /team off");
    assert!(!loaded.team_on);
    assert_eq!(loaded.model.as_deref(), Some("claude-opus-5-5"));

    // Viewer, headless team, and worker sessions must not persist last_config on production updates.
    for (role, without_user, model) in [
        (PaneRole::Viewer, false, "viewer-model"),
        (PaneRole::Main, true, "headless-model"),
        (PaneRole::Worker, false, "worker-model"),
    ] {
        let _ = std::fs::remove_file(&path);
        pane.ui.app.role = role;
        pane.ui.app.team.without_user = without_user;
        assert!(!should_save_last_config(&pane.ui.app));
        let _ = pane.ui.tx.send(InternalMsg::ModelUpdated {
            session_id: pane.ui.app.session_id.clone(),
            value: json!({ "model": model, "modelName": model }),
            show_toast: false,
            toast_override: None,
        });
        pane.settle().await;
        assert_eq!(
            LastConfig::load_from(&path),
            None,
            "excluded session ({role:?}, without_user={without_user}) must not write last_config"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn clicking_agents_panel_header_toggles_collapse_and_wheel_scrolls_long_list() {
    let mut pane = Pane::ready("flow-bg-collapse").await;
    pane.ui.app.subagents = (1..=6)
        .map(|i| SubagentState {
            id: format!("sa-{i}"),
            child_thread_id: None,
            native_task_id: None,
            title: format!("Agent {i}"),
            prompt: format!("Work {i}"),
            model: None,
            status: if i <= 3 { "running" } else { "idle" }.into(),
            summary: None,
            activity: None,
            step_count: 1,
            started_at: None,
            started_at_ms: 0,
            log_path: None,
            external: false,
            command: None,
            entries: Vec::new(),
            transcript: String::new(),
            osc_app: None,
            worker: i > 3,
        })
        .collect();

    pane.draw(100, 32);
    assert!(pane.ui.app.bg_panel_expanded);
    let open_count = pane
        .ui
        .areas
        .as_ref()
        .unwrap()
        .ui_hits
        .iter()
        .filter(|hr| matches!(hr.hit, UiHit::OpenSubagent(_)))
        .count();
    assert_eq!(open_count, 6);

    // Click the header to collapse.
    pane.click("Agents 6", 100, 32);
    assert!(!pane.ui.app.bg_panel_expanded);
    pane.draw(100, 32);
    let collapsed_open_count = pane
        .ui
        .areas
        .as_ref()
        .unwrap()
        .ui_hits
        .iter()
        .filter(|hr| matches!(hr.hit, UiHit::OpenSubagent(_)))
        .count();
    assert_eq!(collapsed_open_count, 0);

    // Click the collapsed header to expand again.
    pane.click("Agents 6", 100, 32);
    assert!(pane.ui.app.bg_panel_expanded);

    // With 18 agents on a 24-row viewport, wheel scroll moves through the list.
    for i in 7..=18 {
        pane.ui.app.subagents.push(SubagentState {
            id: format!("sa-{i}"),
            child_thread_id: None,
            native_task_id: None,
            title: format!("Agent {i}"),
            prompt: format!("Work {i}"),
            model: None,
            status: "running".into(),
            summary: None,
            activity: None,
            step_count: 1,
            started_at: None,
            started_at_ms: 0,
            log_path: None,
            external: false,
            command: None,
            entries: Vec::new(),
            transcript: String::new(),
            osc_app: None,
            worker: false,
        });
    }
    pane.draw(80, 24);
    let panel = pane.ui.areas.as_ref().unwrap().bg_panel;
    assert!(pane.ui.app.bg_list_total > pane.ui.app.bg_list_viewport);
    assert_eq!(pane.ui.app.bg_list_scroll, 0);
    pane.mouse(MouseEventKind::ScrollDown, panel.x + 2, panel.y + 1);
    assert!(pane.ui.app.bg_list_scroll > 0);
    pane.mouse(MouseEventKind::ScrollUp, panel.x + 2, panel.y + 1);
    assert_eq!(pane.ui.app.bg_list_scroll, 0);
}

#[tokio::test]
async fn task_hook_failure_clears_tracking_when_help_is_open_and_preserves_active_hooks() {
    let mut pane = Pane::ready("flow-hook-failure-overlay").await;
    pane.daemon.event(
        "flow-hook-failure-overlay",
        "session.status",
        json!({
            "backgroundTasks": [
                {"taskId": "job", "label": "build-job", "kind": "command"},
                {"taskId": "job-active", "label": "active-job", "kind": "command"},
                {"taskId": "job-fallback", "label": "fallback-job", "kind": "command"}
            ]
        }),
    );
    pane.settle().await;
    pane.ui.app.subagents = vec![
        SubagentState {
            id: "sa-fail".into(),
            child_thread_id: None,
            native_task_id: None,
            title: "Subagent Fail".into(),
            prompt: "Inspect".into(),
            model: None,
            status: "running".into(),
            summary: None,
            activity: None,
            step_count: 1,
            started_at: None,
            started_at_ms: 0,
            log_path: None,
            external: false,
            command: None,
            entries: Vec::new(),
            transcript: String::new(),
            osc_app: None,
            worker: false,
        },
        SubagentState {
            id: "sa-active".into(),
            child_thread_id: None,
            native_task_id: None,
            title: "Subagent Active".into(),
            prompt: "Keep".into(),
            model: None,
            status: "running".into(),
            summary: None,
            activity: None,
            step_count: 1,
            started_at: None,
            started_at_ms: 0,
            log_path: None,
            external: false,
            command: None,
            entries: Vec::new(),
            transcript: String::new(),
            osc_app: None,
            worker: false,
        },
    ];
    pane.ui.app.settings.background_task_hook = "exit 1".into();
    pane.ui.app.settings.subagent_hook = "exit 1".into();

    // 1. Background task hook fails while Help overlay is open: clears active_bg_hooks, keeps Help.
    pane.click("build-job", 120, 40);
    assert!(pane.ui.app.active_bg_hooks.contains("job"));
    pane.ui.app.overlay = Overlay::Help;
    pane.until("bg hook failure reported", |ui| {
        ui.app
            .active_toast()
            .is_some_and(|s| s.contains("Hook failed"))
    })
    .await;
    assert_eq!(pane.ui.app.overlay, Overlay::Help);
    assert!(!pane.ui.app.active_bg_hooks.contains("job"));
    assert_eq!(pane.ui.app.open_bg_task_id, None);

    // 2. Subagent hook fails while Help overlay is open: clears active_subagent_hooks & open_subagent_panes, keeps Help.
    pane.ui.app.status_toast = None;
    pane.ui.app.open_subagent_panes.insert("sa-fail".into());
    pane.ui.app.overlay = Overlay::None;
    pane.click("Subagent Fail", 120, 40);
    assert!(pane.ui.app.active_subagent_hooks.contains("sa-fail"));
    pane.ui.app.overlay = Overlay::Help;
    pane.until("subagent hook failure reported", |ui| {
        ui.app
            .active_toast()
            .is_some_and(|s| s.contains("Hook failed"))
    })
    .await;
    assert_eq!(pane.ui.app.overlay, Overlay::Help);
    assert!(!pane.ui.app.active_subagent_hooks.contains("sa-fail"));
    assert!(!pane.ui.app.open_subagent_panes.contains("sa-fail"));
    assert_eq!(pane.ui.app.open_subagent_id, None);

    // 3. Legitimate already-active hooks and panes (remove_active_hook = false) are preserved on failed re-open.
    pane.ui.app.active_bg_hooks.insert("job-active".into());
    pane.ui.app.active_subagent_hooks.insert("sa-active".into());
    pane.ui.app.open_subagent_panes.insert("sa-active".into());
    let _ = pane.ui.tx.send(InternalMsg::TaskHookFailed {
        id: "job-active".into(),
        is_subagent: false,
        remove_active_hook: false,
        error: "transient".into(),
    });
    let _ = pane.ui.tx.send(InternalMsg::TaskHookFailed {
        id: "sa-active".into(),
        is_subagent: true,
        remove_active_hook: false,
        error: "transient".into(),
    });
    pane.settle().await;
    assert!(pane.ui.app.active_bg_hooks.contains("job-active"));
    assert!(pane.ui.app.active_subagent_hooks.contains("sa-active"));
    assert!(pane.ui.app.open_subagent_panes.contains("sa-active"));
    assert_eq!(pane.ui.app.overlay, Overlay::Help);

    // 4. With Overlay::None, failed hooks still clean up and fall back inline.
    pane.ui.app.overlay = Overlay::None;
    pane.ui.app.status_toast = None;
    pane.click("fallback-job", 120, 40);
    pane.until("inline bg fallback opened", |ui| {
        ui.app.open_bg_task_id.as_deref() == Some("job-fallback")
    })
    .await;
    assert!(!pane.ui.app.active_bg_hooks.contains("job-fallback"));

    pane.ui.app.open_bg_task_id = None;
    pane.ui.app.status_toast = None;
    pane.click("Subagent Fail", 120, 40);
    pane.until("inline subagent fallback opened", |ui| {
        ui.app.open_subagent_id.as_deref() == Some("sa-fail")
    })
    .await;
    assert!(!pane.ui.app.active_subagent_hooks.contains("sa-fail"));
}

#[tokio::test]
async fn auto_copy_on_selection_copies_on_mouse_release_when_enabled() {
    let mut pane = Pane::ready("flow-auto-copy-selection").await;
    assert!(pane.ui.app.settings.auto_copy_on_selection);

    pane.ui.app.set_composer_text("hello world");
    let mut turn = TurnState::new("t1".into(), "alpha beta gamma".into());
    turn.completed = true;
    pane.ui.app.turns.push(turn);
    let _ = pane.draw(100, 30);

    // Drag selection in the composer auto-copies on mouse release.
    let comp = pane.ui.areas.as_ref().unwrap().composer_text_rect;
    pane.ui.app.status_toast = None;
    pane.mouse(MouseEventKind::Down(MouseButton::Left), comp.x, comp.y);
    pane.mouse(MouseEventKind::Drag(MouseButton::Left), comp.x + 5, comp.y);
    pane.mouse(MouseEventKind::Up(MouseButton::Left), comp.x + 5, comp.y);
    assert_eq!(
        pane.ui.app.selected_composer_text().as_deref(),
        Some("hello")
    );
    assert_eq!(pane.ui.app.active_toast(), Some("Copied 5 chars"));

    // Double-click word selection in the composer auto-copies on release.
    pane.ui.app.status_toast = None;
    pane.mouse(MouseEventKind::Down(MouseButton::Left), comp.x + 7, comp.y);
    pane.mouse(MouseEventKind::Up(MouseButton::Left), comp.x + 7, comp.y);
    pane.mouse(MouseEventKind::Down(MouseButton::Left), comp.x + 7, comp.y);
    pane.mouse(MouseEventKind::Up(MouseButton::Left), comp.x + 7, comp.y);
    assert_eq!(
        pane.ui.app.selected_composer_text().as_deref(),
        Some("world")
    );
    assert_eq!(pane.ui.app.active_toast(), Some("Copied 5 chars"));

    // Drag selection in the timeline auto-copies on release.
    let tl = pane.ui.areas.as_ref().unwrap().timeline;
    let delta_row = (0..tl.height)
        .find(|&dy| {
            let line_idx = dy as usize + pane.ui.areas.as_ref().unwrap().scroll_y;
            pane.ui
                .areas
                .as_ref()
                .unwrap()
                .timeline_plain_lines
                .get(line_idx)
                .is_some_and(|l| l.contains("alpha beta"))
        })
        .expect("prompt line visible in timeline");
    let y = tl.y + delta_row;
    pane.ui.app.status_toast = None;
    pane.mouse(MouseEventKind::Down(MouseButton::Left), tl.x, y);
    pane.mouse(MouseEventKind::Drag(MouseButton::Left), tl.x + 8, y);
    pane.mouse(MouseEventKind::Up(MouseButton::Left), tl.x + 8, y);
    assert!(pane.ui.app.timeline_selection_range().is_some());
    assert!(
        pane.ui
            .app
            .active_toast()
            .is_some_and(|t| t.starts_with("Copied ")),
        "expected copy toast after timeline drag, got {:?}",
        pane.ui.app.active_toast()
    );

    // Turning the setting off via /settings stops auto-copying while keeping selection.
    pane.ui.app.clear_selection();
    pane.enter("/settings auto_copy_on_selection false");
    assert!(!pane.ui.app.settings.auto_copy_on_selection);

    pane.ui.app.set_composer_text("hello world");
    let _ = pane.draw(100, 30);
    let comp = pane.ui.areas.as_ref().unwrap().composer_text_rect;
    pane.ui.app.status_toast = None;
    pane.mouse(MouseEventKind::Down(MouseButton::Left), comp.x, comp.y);
    pane.mouse(MouseEventKind::Drag(MouseButton::Left), comp.x + 5, comp.y);
    pane.mouse(MouseEventKind::Up(MouseButton::Left), comp.x + 5, comp.y);
    assert_eq!(
        pane.ui.app.selected_composer_text().as_deref(),
        Some("hello")
    );
    assert_eq!(pane.ui.app.active_toast(), None);
}
