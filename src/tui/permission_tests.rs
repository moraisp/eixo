//! Modes, approvals, questions and secrets with a scripted daemon.

use super::flow_tests::{session, Pane};
use super::*;
use crossterm::event::KeyEventKind;

const NONE: KeyModifiers = KeyModifiers::NONE;
const WIDE: (u16, u16) = (160, 50);
const NARROW: (u16, u16) = (40, 24);
const MARKER: &str = "Xy9-marker-secret";

impl Pane {
    /// The bridge asks something of the session.
    async fn asks(&mut self, request: Value) {
        let session = self.ui.app.session_id.clone();
        let mut request = request;
        request["status"] = "pending".into();
        let payload = json!({ "request": request });
        self.daemon
            .event(&session, "runtime_request.updated", payload);
        self.settle().await;
    }

    async fn answer_to(&mut self, id: &str) -> Value {
        let answer = self.daemon.expect("request.respond").await;
        assert_eq!(answer.params["requestId"], id);
        self.daemon.reply(answer.id, json!({ "ok": true }));
        answer.params
    }

    async fn mode_is_sent(&mut self) -> Value {
        // The event loop does this once the delay is over.
        apply_mode_choice(&mut self.ui.app, &self.ui.client, &self.ui.tx);
        let set = self.daemon.expect("mode.set").await;
        let mut reply =
            json!({ "ok": true, "bypassAll": self.ui.app.bypass_all, "modeNextTurn": false });
        for key in ["interactionMode", "runtimeMode"] {
            if let Some(mode) = set.params.get(key) {
                reply[key] = mode.clone();
            }
        }
        self.daemon.reply(set.id, reply);
        self.settle().await;
        set.params
    }

    fn sent(&self) -> String {
        self.ui.proto.sent.take()
    }

    fn mode(&self) -> PermissionMode {
        self.ui.app.permission_mode()
    }

    fn waiting(&self) -> usize {
        self.ui.app.pending_requests.len()
    }
}

fn approval(id: &str, command: &str) -> Value {
    json!({ "id": id, "requestKind": "command", "appName": "Run command", "prompt": command,
        "options": [
            { "decision": "accept", "label": "Allow" },
            { "decision": "acceptForSession", "label": "Allow for this session" },
            { "decision": "decline", "label": "Deny" },
        ] })
}

fn questions(id: &str, questions: Value) -> Value {
    json!({ "id": id, "kind": "user_input", "questions": questions })
}

fn secret(id: &str) -> Value {
    json!({ "id": id, "kind": "secret", "requestKind": "secret", "prompt": "sudo password",
        "reason": "Restart the web server", "cwd": "/srv/web",
        "secret": { "from": "tool", "argv": ["systemctl", "restart", "my site"],
            "program": "/usr/bin/systemctl", "goesTo": "sudo, for this one command", "masked": true,
            "again": false, "chain": [], "warnings": ["Runs as root."],
            "script": { "path": "/srv/web/run.sh", "text": "#!/bin/sh\necho \u{202e}ih\n",
                "truncated": false, "sha256": "00" } } })
}

// ---- modes

#[tokio::test]
async fn shift_tab_goes_through_the_modes_and_only_the_last_one_counts() {
    let mut pane = Pane::ready("perm-cycle").await;
    pane.ui.app.set_permission_mode(PermissionMode::Ask);
    pane.daemon.called();
    pane.ui.app.settings.mode_switch_debounce_ms = 60_000;
    let mut seen = Vec::new();
    for _ in 0..5 {
        pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
        seen.push(pane.mode().label());
    }
    assert_eq!(seen, ["Edits", "Auto", "Bypass", "Plan", "Ask"]);
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert!(mode_due(&pane.ui.app).unwrap() > Instant::now());
    pane.settle().await;
    assert!(!pane.daemon.called().contains(&"mode.set".into()));
    assert!(pane.screen(160, 50).contains("Edits"));

    let set = pane.mode_is_sent().await;
    assert_eq!(set["interactionMode"], "default");
    assert_eq!(set["runtimeMode"], "auto-accept-edits");
    assert_eq!(pane.ui.app.mode_choice, None);
    assert_eq!(pane.mode(), PermissionMode::Edits);
}

#[tokio::test]
async fn a_mode_that_the_harness_lacks_is_left_out() {
    let mut pane = Pane::ready("perm-lacks").await;
    pane.ui.app.set_permission_mode(PermissionMode::Edits);
    pane.ui.app.runtime_modes = ["approval-required", "auto-accept-edits", "full-access"]
        .map(String::from)
        .to_vec();
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(pane.mode(), PermissionMode::Bypass);
    pane.mode_is_sent().await;
    pane.enter("/mode auto");
    assert!(pane.toast().contains("no Auto mode"), "{}", pane.toast());
    assert_eq!(pane.mode(), PermissionMode::Bypass);
}

#[tokio::test]
async fn a_prompt_goes_out_in_the_mode_the_bar_shows() {
    let mut pane = Pane::ready("perm-prompt").await;
    pane.ui.app.set_permission_mode(PermissionMode::Bypass);
    pane.ui.app.settings.mode_switch_debounce_ms = 60_000;
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(pane.mode(), PermissionMode::Plan);
    pane.enter("look around");
    let set = pane.daemon.expect("mode.set").await;
    assert_eq!(set.params["interactionMode"], "plan");
    assert_eq!(
        set.params.get("runtimeMode"),
        None,
        "it is the one to go back to"
    );
    pane.daemon
        .reply(set.id, json!({ "ok": true, "interactionMode": "plan" }));
    pane.daemon.expect("turn.start").await;
}

#[tokio::test]
async fn a_refused_mode_leaves_the_old_one_on_the_bar() {
    let mut pane = Pane::ready("perm-refused").await;
    pane.ui.app.set_permission_mode(PermissionMode::Ask);
    pane.enter("/mode bypass");
    assert_eq!(pane.mode(), PermissionMode::Bypass);
    let set = pane.daemon.expect("mode.set").await;
    pane.daemon.fail(set.id, "no such session");
    pane.settle().await;
    assert_eq!(pane.mode(), PermissionMode::Ask);
    assert!(pane.toast().contains("no such session"));
}

#[tokio::test]
async fn a_mode_picked_while_the_session_opens_is_kept() {
    let mut pane = Pane::open("perm-early");
    let create = pane.daemon.expect("session.create").await;
    assert_eq!(create.params["userPresent"], true);
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    let picked = pane.mode();
    assert_eq!(mode_due(&pane.ui.app), None, "nobody to tell yet");
    pane.daemon.reply(create.id, session("perm-early"));
    pane.settle().await;
    assert_eq!(pane.mode(), picked);
    assert!(mode_due(&pane.ui.app).is_some());
    let set = pane.mode_is_sent().await;
    assert_eq!(set["runtimeMode"], picked.runtime().unwrap());
}

#[tokio::test]
async fn plan_goes_back_to_the_mode_from_before() {
    let mut pane = Pane::ready("perm-plan").await;
    pane.ui.app.set_permission_mode(PermissionMode::Edits);
    pane.enter("/plan");
    pane.mode_is_sent().await;
    assert_eq!(pane.mode(), PermissionMode::Plan);
    pane.enter("/plan");
    let set = pane.mode_is_sent().await;
    assert_eq!(set["runtimeMode"], "auto-accept-edits");
    assert_eq!(pane.mode(), PermissionMode::Edits);
}

#[tokio::test]
async fn bypass_for_all_is_shown_and_comes_back_after_a_reconnect() {
    let mut pane = Pane::ready("perm-all").await;
    pane.ui.app.set_permission_mode(PermissionMode::Ask);
    assert!(!pane.screen(160, 50).contains("BYPASS"));
    pane.enter("/bypass");
    let set = pane.daemon.expect("permissions.set").await;
    assert_eq!(set.params, json!({ "bypassAll": true }));
    assert!(!pane.ui.app.settings.permission_bypass_all, "not saved");
    for (width, height) in [WIDE, NARROW] {
        assert!(pane.screen(width, height).contains("BYPASS ALL (Ask)"));
    }
    pane.ui.app.set_permission_mode(PermissionMode::Plan);
    assert!(!pane.screen(160, 50).contains("BYPASS"), "Plan is stronger");
    pane.ui.app.set_permission_mode(PermissionMode::Ask);

    pane.daemon.drop_connection();
    pane.settle().await;
    let set = pane.daemon.expect("permissions.set").await;
    assert_eq!(set.params["restoreBypassAll"], true);
    assert_eq!(set.params["safetyPrompts"], "ask");

    // Another terminal turned it off.
    let off = json!({ "bypassAll": false });
    apply_bridge_event(
        BridgeEvent {
            event: "permissions.updated".into(),
            session_id: None,
            payload: off,
        },
        &mut pane.ui.app,
        &mut pane.ui.proto,
        &pane.ui.client,
        &pane.ui.tx,
    );
    assert!(!pane.ui.app.bypass_all);
}

#[tokio::test]
async fn the_bar_tells_when_a_stricter_mode_waits_for_the_next_turn() {
    let mut pane = Pane::ready("perm-later").await;
    let status = json!({ "interactionMode": "default", "runtimeMode": "approval-required",
        "bypassAll": false, "modeNextTurn": true });
    pane.daemon.event("perm-later", "session.status", status);
    pane.settle().await;
    assert!(pane.screen(160, 50).contains("→ Ask next turn"));
}

#[tokio::test]
async fn the_mode_on_the_bar_opens_the_modes_to_choose_from() {
    for (width, height) in [WIDE, NARROW] {
        let mut pane = Pane::ready(&format!("perm-picker-{width}")).await;
        pane.ui.app.set_permission_mode(PermissionMode::Edits);
        pane.click("Edits", width, height);
        assert_eq!(pane.ui.app.overlay, Overlay::Mode);
        let screen = pane.screen(width, height);
        for part in [
            "Permissions",
            "Plan",
            "Ask",
            "Edits",
            "Auto",
            "Bypass",
            "Bypass all",
        ] {
            assert!(
                screen.contains(part),
                "{part} at {width}x{height}:\n{screen}"
            );
        }
        pane.click("Asks before", width, height);
        assert_eq!(pane.ui.app.overlay, Overlay::None);
        assert_eq!(
            pane.mode_is_sent().await["runtimeMode"],
            "approval-required"
        );

        pane.enter("/mode");
        assert_eq!(pane.ui.app.overlay_selected, 1);
        for _ in 0..4 {
            pane.key(KeyCode::Down, NONE);
        }
        pane.key(KeyCode::Enter, NONE);
        assert!(pane.ui.app.bypass_all);
        assert_eq!(pane.mode(), PermissionMode::Ask);
    }
}

#[test]
fn sessions_from_before_the_modes_do_not_go_on_in_full_access() {
    let settings = Settings::default();
    let opts = CliOptions::default();
    let modes = |opts: &CliOptions, entry: Option<&SessionIndexEntry>| {
        let (interaction, runtime) = modes_to_start_in(opts, entry, &settings);
        PermissionMode::from_wire(&interaction, &runtime)
    };
    let mut entry = SessionIndexEntry {
        interaction_mode: Some("default".into()),
        runtime_mode: Some("full-access".into()),
        ..Default::default()
    };
    assert_eq!(modes(&opts, None), PermissionMode::Ask);
    assert_eq!(modes(&opts, Some(&entry)), PermissionMode::Ask);
    entry.permission_schema = history::PERMISSION_SCHEMA;
    assert_eq!(modes(&opts, Some(&entry)), PermissionMode::Bypass);
    let edits = CliOptions {
        runtime_mode: Some("auto-accept-edits".into()),
        ..Default::default()
    };
    entry.interaction_mode = Some("plan".into());
    assert_eq!(modes(&opts, Some(&entry)), PermissionMode::Plan);
    assert_eq!(modes(&edits, Some(&entry)), PermissionMode::Edits);
}

#[tokio::test]
async fn the_default_mode_is_set_in_the_settings_and_holds_for_new_sessions() {
    for (width, height) in [WIDE, NARROW] {
        let name = format!("perm-default-{width}");
        let mut pane = Pane::ready(&name).await;
        pane.ui.app.set_permission_mode(PermissionMode::Bypass);
        pane.enter("/settings");
        // A narrow terminal cuts the label.
        let label = "Default permis";
        let screen = pane.screen(width, height);
        assert!(screen.contains(label), "{screen}");
        // By key and by click, in the order of Shift+Tab.
        pane.key(KeyCode::Right, NONE);
        assert_eq!(pane.ui.app.settings.default_mode(), PermissionMode::Edits);
        assert_eq!(
            pane.toast(),
            "Default permission mode → edits, for new sessions"
        );
        pane.click(label, width, height);
        assert_eq!(pane.ui.app.settings.default_mode(), PermissionMode::Auto);
        pane.key(KeyCode::Left, NONE);
        pane.key(KeyCode::Esc, NONE);
        assert_eq!(
            pane.mode(),
            PermissionMode::Bypass,
            "this session keeps its own"
        );

        pane.enter("/new");
        let create = pane.daemon.expect("session.create").await;
        assert_eq!(create.params["runtimeMode"], "auto-accept-edits");
        assert_eq!(create.params["interactionMode"], "default");
    }
}

#[tokio::test]
async fn permission_settings_reach_the_daemon() {
    let mut pane = Pane::ready("perm-settings").await;
    pane.enter("/settings bypass_safety_prompts deny");
    let set = pane.daemon.expect("permissions.set").await;
    assert_eq!(set.params["safetyPrompts"], "deny");
    assert_eq!(
        set.params.get("bypassAll"),
        None,
        "it may be on in another terminal"
    );
    pane.enter("/settings secret_hook ask-me --now");
    let set = pane.daemon.expect("permissions.set").await;
    assert_eq!(set.params["secretHook"], "ask-me --now");
    assert_eq!(set.params["secretHookTimeoutMs"], 120_000);
    pane.enter("/settings permission_bypass_all on");
    let set = pane.daemon.expect("permissions.set").await;
    assert_eq!(set.params["bypassAll"], true);
    pane.enter("/settings default_permission_mode nonsense");
    assert!(pane.toast().starts_with("Usage:"), "{}", pane.toast());
    pane.enter("/settings default_permission_mode plan");
    assert_eq!(pane.ui.app.settings.default_mode(), PermissionMode::Plan);
}

// ---- approvals

#[tokio::test]
async fn an_approval_says_why_and_where_and_takes_a_click() {
    for (width, height) in [WIDE, NARROW] {
        let mut pane = Pane::ready(&format!("perm-click-{width}")).await;
        let mut request = approval("r1", "rm -r build");
        request["reason"] = "Matches a deny rule".into();
        request["cwd"] = "/srv/web".into();
        request["fullAccessOverride"] = "provider_check".into();
        request["options"][1]["warning"] = "Also allows sudo".into();
        pane.asks(request).await;
        let screen = pane.screen(width, height);
        for part in [
            "Run command",
            "rm -r build",
            "Matches a deny rule",
            "in /srv/web",
            "despite bypass",
            "Deny",
        ] {
            assert!(
                screen.contains(part),
                "{part} at {width}x{height}:\n{screen}"
            );
        }
        pane.key(KeyCode::Down, NONE);
        assert!(pane.screen(width, height).contains("Also allows sudo"));
        pane.click("Allow for this session", width, height);
        assert_eq!(pane.answer_to("r1").await["decision"], "acceptForSession");
        assert_eq!(pane.waiting(), 0);

        pane.asks(approval("r2", "make")).await;
        pane.click("n deny", width, height);
        assert_eq!(pane.answer_to("r2").await["decision"], "decline");
    }
}

#[tokio::test]
async fn a_click_or_key_does_not_answer_a_request_that_has_just_come_up() {
    let mut pane = Pane::ready("perm-guard").await;
    pane.ui.app.settings.request_card_click_guard_ms = 60_000;
    pane.asks(approval("r1", "one")).await;
    pane.asks(approval("r2", "two")).await;
    pane.click("Deny", 160, 50);
    assert_eq!(pane.waiting(), 2, "it has only just appeared");
    pane.ui.app.request_shown.as_mut().unwrap().1 = Instant::now() - Duration::from_secs(61);
    pane.click("Deny", 160, 50);
    assert_eq!(pane.answer_to("r1").await["decision"], "decline");

    // The second half of a double click, and of an impatient double press.
    pane.click("Deny", 160, 50);
    pane.key(KeyCode::Char('y'), NONE);
    assert_eq!(pane.waiting(), 1);
    pane.ui.app.request_answered_at = None;
    pane.ui.on_key(KeyEvent {
        kind: KeyEventKind::Repeat,
        ..KeyEvent::new(KeyCode::Char('y'), NONE)
    });
    assert_eq!(pane.waiting(), 1, "a key that is held down");
    pane.key(KeyCode::Char('y'), NONE);
    assert_eq!(pane.answer_to("r2").await["decision"], "accept");
}

#[tokio::test]
async fn a_long_command_can_be_read_to_its_end() {
    let mut pane = Pane::ready("perm-scroll").await;
    let lines: Vec<String> = (1..=200).map(|n| format!("echo line-{n}")).collect();
    pane.asks(approval("r1", &format!("{}\nrm -rf /", lines.join("\n"))))
        .await;
    let screen = pane.screen(80, 30);
    assert!(
        screen.contains("line-1 ") && screen.contains("more lines"),
        "{screen}"
    );
    let card = pane.ui.areas.as_ref().unwrap().request_card;
    pane.mouse(MouseEventKind::ScrollDown, card.x + 3, card.y + 3);
    assert!(!pane.screen(80, 30).contains("line-1 "));
    for _ in 0..40 {
        pane.key(KeyCode::PageDown, NONE);
    }
    let screen = pane.screen(80, 30);
    assert!(
        screen.contains("rm -rf /") && screen.contains("lines above"),
        "{screen}"
    );
    pane.key(KeyCode::PageUp, NONE);
    assert!(!pane.screen(80, 30).contains("rm -rf /"));
}

#[tokio::test]
async fn hidden_characters_in_a_command_are_written_out() {
    let mut pane = Pane::ready("perm-hidden").await;
    pane.asks(approval("r1", "echo \u{202e}fr- mr\u{1b}[2K ok"))
        .await;
    let screen = pane.screen(160, 50);
    assert!(screen.contains("\\u{202e}fr- mr\\u{1b}[2K ok"), "{screen}");
}

#[tokio::test]
async fn a_repeated_request_keeps_what_the_user_typed() {
    let mut pane = Pane::ready("perm-again").await;
    pane.asks(approval("r1", "make")).await;
    pane.key(KeyCode::Char('f'), NONE);
    pane.type_text("use ninja");
    pane.asks(approval("r1", "make")).await;
    pane.key(KeyCode::Enter, NONE);
    pane.key(KeyCode::Char('n'), NONE);
    let answer = pane.answer_to("r1").await;
    assert_eq!(answer["feedback"], "use ninja");
    assert_eq!(answer["decision"], "decline");
}

// ---- questions

#[tokio::test]
async fn a_question_takes_an_answer_that_is_not_among_the_options() {
    for (width, height) in [WIDE, NARROW] {
        let mut pane = Pane::ready(&format!("perm-other-{width}")).await;
        let color = json!([{ "id": "c", "header": "Color", "question": "Which color?", "options": [
            { "label": "Red", "description": "Like a rose", "preview": "+---+\n|red|" },
            { "label": "Blue", "description": "Like the sea" },
        ] }]);
        pane.asks(questions("q1", color.clone())).await;
        let screen = pane.screen(width, height);
        for part in ["Which color?", "Like a rose", "|red|", "Other…"] {
            assert!(
                screen.contains(part),
                "{part} at {width}x{height}:\n{screen}"
            );
        }
        pane.click("Other…", width, height);
        pane.type_text("teal");
        assert!(pane.screen(width, height).contains("Other: teal▏"));
        pane.key(KeyCode::Enter, NONE);
        assert_eq!(
            pane.answer_to("q1").await["answers"],
            json!({ "c": "teal" })
        );

        // Typing on that row starts the answer too.
        pane.asks(questions("q2", color.clone())).await;
        pane.key(KeyCode::Down, NONE);
        pane.key(KeyCode::Down, NONE);
        pane.type_text("fuchsia");
        pane.key(KeyCode::Enter, NONE);
        assert_eq!(
            pane.answer_to("q2").await["answers"],
            json!({ "c": "fuchsia" })
        );

        pane.asks(questions("q3", color)).await;
        pane.click("Blue", width, height);
        assert_eq!(
            pane.answer_to("q3").await["answers"],
            json!({ "c": "Blue" })
        );
        assert_eq!(pane.ui.app.composer_text, "");
    }
}

#[tokio::test]
async fn a_question_without_custom_answers_offers_none() {
    let mut pane = Pane::ready("perm-fixed").await;
    let fixed = json!([{ "id": "c", "question": "Go on?", "allowCustomAnswer": false,
        "options": [{ "label": "Yes" }, { "label": "No" }] }]);
    pane.asks(questions("q1", fixed)).await;
    assert!(!pane.screen(160, 50).contains("Other"));
    let free = json!([{ "id": "n", "question": "Your name?" }]);
    pane.click("No", 160, 50);
    pane.answer_to("q1").await;
    pane.asks(questions("q2", free)).await;
    pane.type_text("Ada Y");
    pane.key(KeyCode::Enter, NONE);
    assert_eq!(
        pane.answer_to("q2").await["answers"],
        json!({ "n": "Ada Y" })
    );
}

#[tokio::test]
async fn several_questions_can_be_gone_through_and_changed_before_sending() {
    for (width, height) in [WIDE, NARROW] {
        let mut pane = Pane::ready(&format!("perm-tabs-{width}")).await;
        let both = json!([
            { "id": "a", "header": "Auth", "question": "How to sign in?",
              "options": [{ "label": "OAuth" }, { "label": "Password" }] },
            { "id": "b", "header": "Parts", "question": "Which parts?", "multiSelect": true, "minSelections": 2,
              "options": [{ "label": "Api" }, { "label": "Web" }, { "label": "Docs" }] },
        ]);
        pane.asks(questions("q1", both)).await;
        assert!(pane.screen(width, height).contains("QUESTION 1/2"));
        pane.click("OAuth", width, height);
        assert!(pane.screen(width, height).contains("Which parts?"));
        pane.click("Web", width, height);
        pane.click("Enter confirm", width, height);
        assert!(pane.toast().contains("at least 2"), "{}", pane.toast());
        pane.key(KeyCode::Char(' '), NONE);
        pane.key(KeyCode::Up, NONE);
        pane.key(KeyCode::Char(' '), NONE);
        // Web is off again, so take it once more.
        pane.click("Web", width, height);
        // Back to the first question, with the ticks of the second kept.
        pane.key(KeyCode::Left, NONE);
        assert!(pane.screen(width, height).contains("How to sign in?"));
        pane.click("Password", width, height);
        let screen = pane.screen(width, height);
        assert_eq!(screen.matches("[x]").count(), 2, "{screen}");
        pane.key(KeyCode::Enter, NONE);
        let screen = pane.screen(width, height);
        for part in ["Review", "Password", "Api, Web"] {
            assert!(
                screen.contains(part),
                "{part} at {width}x{height}:\n{screen}"
            );
        }
        assert_eq!(pane.waiting(), 1, "only sent when the user says so");
        pane.click("Auth", width, height);
        pane.click("OAuth", width, height);
        pane.click("Enter send", width, height);
        let answers = pane.answer_to("q1").await["answers"].clone();
        assert_eq!(answers, json!({ "a": "OAuth", "b": ["Api", "Web"] }));
    }
}

// ---- secrets

#[tokio::test]
async fn a_secret_goes_to_the_bridge_and_nowhere_else() {
    for (width, height) in [WIDE, NARROW] {
        let name = format!("perm-secret-{width}");
        let mut pane = Pane::ready(&name).await;
        pane.enter("restart it");
        let turn = pane.daemon.expect("turn.start").await;
        pane.daemon.reply(turn.id, json!({ "ok": true }));
        pane.sent();
        pane.asks(secret("s1")).await;
        let screen = pane.screen(width, height);
        for part in ["SECRET", "systemctl", "Runs as root", "Password:"] {
            assert!(
                screen.contains(part),
                "{part} at {width}x{height}:\n{screen}"
            );
        }
        if width > 100 {
            for part in [
                "'my site'",
                "/usr/bin/systemctl",
                "/srv/web",
                "the agent's words",
                "Claude ·",
                "sudo, for this",
            ] {
                assert!(screen.contains(part), "{part}:\n{screen}");
            }
        }
        pane.key(KeyCode::Tab, NONE);
        assert!(pane.screen(width, height).contains("echo \\u{202e}ih"));
        pane.key(KeyCode::Tab, NONE);

        pane.type_text("wrong");
        pane.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
        pane.type_text(&MARKER[..5]);
        pane.ui.on_paste(format!("{}\n", &MARKER[5..]));
        let screen = pane.screen(width, height);
        assert!(!screen.contains(&MARKER[..5]), "{screen}");
        assert!(screen.contains("••••"), "{screen}");
        let state = format!("{:?}", pane.ui.app);
        assert!(!state.contains(&MARKER[..5]) && !state.contains(&MARKER[5..]));
        let snapshot = HotReloadSnapshot::capture(&pane.ui.app, None, "test".into());
        assert!(!serde_json::to_string(&snapshot).unwrap().contains(MARKER));

        pane.key(KeyCode::Enter, NONE);
        let answer = pane.answer_to("s1").await;
        assert_eq!(answer["decision"], "accept");
        assert_eq!(answer["secret"], MARKER);
        assert_eq!(pane.ui.app.composer_text, "");
        assert!(!format!("{:?}", pane.ui.app).contains(MARKER));
        let sent = pane.sent();
        assert!(sent.contains("kind=auth"), "{sent:?}");
        assert!(
            !sent.contains(MARKER) && !sent.contains("systemctl"),
            "{sent:?}"
        );
    }
}

#[tokio::test]
async fn the_rest_of_a_sentence_goes_neither_into_the_secret_nor_into_the_draft() {
    let mut pane = Pane::ready("perm-typing").await;
    pane.type_text("please als");
    pane.asks(secret("s1")).await;
    pane.type_text("o fix it");
    pane.key(KeyCode::Enter, NONE);
    assert_eq!(pane.waiting(), 1);
    assert!(pane.ui.app.pending_requests[0].secret_input.is_empty());
    assert_eq!(pane.ui.app.composer_text, "please als");
    pane.ui.app.last_typed_at = None;
    // Shortcuts would put the clipboard into the draft or change the mode.
    let mode = pane.mode();
    pane.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    pane.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    pane.key(KeyCode::Enter, NONE);
    assert_eq!(
        (pane.mode(), pane.waiting()),
        (mode, 1),
        "nothing typed yet"
    );
    pane.key(KeyCode::Esc, NONE);
    let answer = pane.answer_to("s1").await;
    assert_eq!(answer["decision"], "decline");
    assert_eq!(answer.get("secret"), None);
    assert_eq!(pane.ui.app.composer_text, "please als");
}

// ---- what the terminal hears

#[tokio::test]
async fn every_request_is_told_once_and_the_status_goes_on_with_the_answers() {
    let mut pane = Pane::ready("perm-osc").await;
    pane.enter("go");
    let turn = pane.daemon.expect("turn.start").await;
    pane.daemon.reply(turn.id, json!({ "ok": true }));
    pane.settle().await;
    pane.ui.proto.set_focused(false);
    pane.sent();
    let states = |sent: &str| {
        let states = sent.split("\x1b]7501;").skip(1);
        let state = |s: &str| {
            let end = s.find(['\x07', '\x1b']).unwrap_or(s.len());
            ["working", "blocked", "idle"]
                .into_iter()
                .find(|w| s[..end].contains(w))
        };
        states.filter_map(state).collect::<Vec<_>>()
    };
    let notifications = |sent: &str| {
        ["\x1b]9;", "\x1b]99;i=eixo:d=0", "\x1b]777;"]
            .iter()
            .map(|start| sent.matches(start).count())
            .sum::<usize>()
            - sent.matches("\x1b]9;4;").count()
    };
    pane.asks(approval("r1", "make one")).await;
    let sent = pane.sent();
    assert_eq!(states(&sent), ["blocked"]);
    assert_eq!(notifications(&sent), 1, "{sent:?}");
    // The bridge sends it again with more details.
    let mut again = approval("r1", "make one");
    again["cwd"] = "/tmp".into();
    pane.asks(again).await;
    assert_eq!(pane.sent(), "");

    pane.asks(questions(
        "q1",
        json!([{ "id": "c", "question": "Which color?" }]),
    ))
    .await;
    let sent = pane.sent();
    assert_eq!(
        notifications(&sent),
        1,
        "also while another one waits: {sent:?}"
    );
    assert!(sent.contains("kind=question"), "{sent:?}");

    pane.key(KeyCode::Char('y'), NONE);
    let sent = pane.sent();
    assert_eq!(states(&sent), ["blocked"], "the next one: {sent:?}");
    assert!(sent.contains("kind=question") && notifications(&sent) == 0);
    pane.type_text("red");
    pane.key(KeyCode::Enter, NONE);
    assert_eq!(states(&pane.sent()), ["working"]);
}
