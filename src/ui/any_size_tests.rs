//! Everything there is to draw, in terminals of every size. Nothing may panic, and nothing that
//! takes a click may lie outside of the screen.

use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use serde_json::{json, Value};

use crate::state::app::*;
use crate::state::plugins::*;
use crate::state::requests::*;
use crate::ui::kitty_media::KittyMediaManager;
use crate::ui::layout::render_app;

/// Wide, combined, zero-width and control characters, tabs, newlines and an endless word.
const WILD: &str = "日本語 👩‍💻⚠️ e\u{301}\u{200b}\tx\x1b[31m\r\n\nsecond\u{7} línea_que_no_termina_nunca_nunca_nunca_nunca 🇵🇹";

fn markdown() -> String {
    format!(
        "# {WILD}\n\n> quote {WILD}\n> > two\n\n1. one\n   - nested {WILD}\n     - [ ] deep\n\n\
         | 日本 | b |\n|---|:-:|\n| {} | `x` |\n|only|\n\n```rust\nfn f() {{ /* {WILD} */ }}\n\
         \tlet 日 = \"👩‍💻\";\n```\n\n[link {WILD}](https://example.com/日本) **b** *i* ~~s~~ `code`\n\n\
         ![日本](/nowhere.png)\n\n---\n\n```mermaid\ngraph TD\n```\n\n```\nopen fence {WILD}",
        WILD.replace('\n', " ")
    )
}

fn attachment(id: &str, kind: AttachmentKind) -> Attachment {
    Attachment {
        id: id.into(),
        kind,
        name: format!("{id} {WILD}.png"),
        mime_type: "image/png".into(),
        size_bytes: 123_456,
        stored_path: format!("/nowhere/{id}.png"),
        is_pasted_text: false,
        dimensions: Some((800, 600)),
        line_count: Some(3),
    }
}

fn turn(at: usize) -> TurnState {
    let mut turn = TurnState::new(format!("t{at}"), format!("{WILD} {at}\n{WILD}"));
    turn.attachments = vec![
        attachment("a", AttachmentKind::Image),
        attachment("b", AttachmentKind::File),
    ];
    turn.record_reasoning("r", "", Some(&markdown()), WILD, true, Some(1));
    for (i, kind) in ["command", "edit", "read", "search", "web", "other"]
        .iter()
        .enumerate()
    {
        let id = format!("tool{i}");
        turn.tools.push(ToolItemState {
            id: id.clone(),
            item_type: "command_execution".into(),
            status: ["completed", "failed", "running"][i % 3].into(),
            label: WILD.into(),
            action_kind: kind.to_string(),
            file_path: (i % 2 == 0).then(|| format!("/tmp/{WILD}/file.rs")),
            command: Some(WILD.into()),
            exit_code: Some(i as i64),
            has_detail: true,
            detail_preview: Some(WILD.into()),
            expanded_input: Some(WILD.into()),
            expanded_output: Some(format!("{WILD}\n10%\r20%\n{WILD}")),
            expanded_diff: Some(format!("@@ -1 +1 @@\n-{WILD}\n+{WILD}")),
            live_output: WILD.into(),
            live_running: i % 3 == 2,
            truncated: true,
            ..Default::default()
        });
        turn.record_tool_in_timeline(&id, Some(2 + i as u64));
    }
    turn.work_timeline.push(WorkTimelineEntry::Steer {
        id: "s".into(),
        text: WILD.into(),
        attachments: vec![attachment("c", AttachmentKind::File)],
        status: "pending".into(),
        seq: Some(20),
    });
    turn.set_assistant_final("answer", &markdown());
    turn.team_reports = markdown();
    turn.proposed_plan = Some(markdown());
    turn.group_summary = WILD.into();
    turn.completed = at < 2;
    turn.status = if at < 2 { "completed" } else { "running" }.into();
    turn.error = (at == 1).then(|| WILD.into());
    turn
}

fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn full_app() -> AppState {
    let mut app = AppState::new(
        format!("/tmp/{WILD}"),
        "claudeAgent".into(),
        "claude".into(),
    );
    app.settings = Default::default();
    app.model = WILD.into();
    app.title = WILD.into();
    app.effort = Some("high".into());
    app.git_branch = Some(WILD.into());
    app.used_tokens = Some(150_000);
    app.context_window = Some(200_000);
    app.turns = (0..3).map(turn).collect();
    app.hidden_earlier_turns = 7;
    app.is_running = true;
    app.composer_text = format!("{WILD} @file\n{WILD}");
    app.composer_cursor = app.composer_text.len();
    app.composer_selection = Some((0, app.composer_text.len()));
    app.attachments = vec![
        attachment("d", AttachmentKind::Image),
        attachment("e", AttachmentKind::File),
    ];
    app.todos = ["completed", "in_progress", "pending"]
        .map(|status| TodoItem {
            text: WILD.into(),
            status: status.into(),
        })
        .into();
    app.queued_prompts = vec![QueuedPrompt {
        text: WILD.into(),
        raw_text: WILD.into(),
        pasted_blocks: vec![],
        attachments: vec![attachment("f", AttachmentKind::File)],
    }];
    app.background_tasks = vec![from_json(
        json!({ "taskId": "bg", "kind": "command", "command": WILD, "label": WILD }),
    )];
    app.subagents = vec![from_json(json!({
        "id": "sa", "title": WILD, "prompt": WILD, "status": "running", "activity": WILD,
        "entries": [
            { "id": "1", "kind": "reasoning", "text": WILD, "status": "running" },
            { "id": "2", "kind": "command", "title": WILD, "text": WILD, "status": "failed", "exitCode": 2 },
            { "id": "3", "kind": "report", "text": markdown(), "status": "completed" },
        ],
    }))];
    app.resume_cache = (0..12)
        .map(|i| crate::state::history::SessionIndexEntry {
            session_id: format!("s{i}"),
            harness: ["claude", "codex", "cursor"][i % 3].into(),
            model: WILD.into(),
            effort: Some("high".into()),
            cwd: app.cwd.clone(),
            title: WILD.into(),
            turn_count: i,
            updated_at: 1,
            ..Default::default()
        })
        .collect();
    app.message_action_target = Some(MessageActionTarget {
        turn_idx: 1,
        role: MessageRole::User,
    });
    app.rollback_confirm = Some(crate::state::app::RollbackConfirmState {
        session_id: "s1".into(),
        total_turns: 2,
        turns_to_drop: 1,
        restore_prompt: true,
        first_dropped_turn_id: Some("t2".into()),
        target_label: "Turn 2/2 · You".into(),
        target_preview: WILD.into(),
        include_outside_repo: false,
        step: crate::state::app::RollbackConfirmStep::Review,
    });
    app.find_matches = vec![(1, WILD.into())];
    app.doc_title = WILD.into();
    app.doc_content = markdown();
    app.plugins = PluginBoard {
        card: Some(plugin_card()),
        list: vec![PluginInfo {
            name: WILD.into(),
            path: Some("/tmp/x.lua".into()),
            enabled: true,
            error: Some(WILD.into()),
        }],
        commands: vec![PluginCommand {
            plugin: WILD.into(),
            name: "/wild".into(),
            description: WILD.into(),
            shortcut: "Ctrl+U".into(),
        }],
        ..Default::default()
    };
    app
}

fn plugin_card() -> PluginCard {
    let piece = || Piece {
        text: WILD.replace(['\n', '\r', '\t', '\x1b', '\x07'], " "),
        style: "orange bold".into(),
    };
    PluginCard {
        plugin: "p".into(),
        title: piece().text,
        badge: piece(),
        tabs: (0..6)
            .map(|i| CardTab {
                label: format!("tab 日 {i}"),
                active: i == 1,
                selected: i == 2,
                right: i == 5,
            })
            .collect(),
        rows: vec![
            CardRow::Heading(piece().text),
            CardRow::Text(vec![piece(), piece()]),
            CardRow::Divider,
            CardRow::Field {
                label: piece(),
                value: vec![piece()],
            },
            CardRow::Gauge {
                label: piece(),
                percent: 93.0,
                note: piece().text,
                color: String::new(),
            },
        ],
        picks: vec![1, 3],
        actions: vec![CardAction {
            key: "r".into(),
            label: "refresh".into(),
        }],
    }
}

fn requests() -> Vec<PendingRequest> {
    let options: Vec<RequestOption> = (0..5)
        .map(|_| RequestOption {
            value: "x".into(),
            label: WILD.into(),
            description: WILD.into(),
            preview: Some(WILD.into()),
            warning: Some(WILD.into()),
        })
        .collect();
    let approval = PendingRequest {
        id: "r".into(),
        kind: "permission".into(),
        title: WILD.into(),
        prompt: markdown(),
        reason: Some(WILD.into()),
        cwd: Some(WILD.into()),
        safety_check: true,
        options: options.clone(),
        selected: 4,
        ..Default::default()
    };
    let mut question = PendingRequest {
        id: "q".into(),
        kind: "question".into(),
        is_user_input: true,
        questions: (0..3)
            .map(|i| UserInputQuestion {
                id: format!("q{i}"),
                header: WILD.into(),
                question: WILD.into(),
                options: options.clone(),
                multi_select: i == 1,
                allow_custom: true,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    question.start_questions();
    let secret = PendingRequest {
        id: "s".into(),
        kind: "auth".into(),
        prompt: WILD.into(),
        secret: Some(SecretPrompt {
            from: "tool".into(),
            argv: vec!["sudo".into(), WILD.into()],
            goes_to: WILD.into(),
            masked: true,
            again: true,
            chain: vec![WILD.into(); 3],
            warnings: vec![WILD.into()],
            ..Default::default()
        }),
        ..Default::default()
    };
    vec![approval, question, secret]
}

/// Draws it in every size up to 44 × 26, and in a few that people have.
fn draw_in_all_sizes(what: &str, app: &mut AppState, step: usize) {
    let small = (1..=44).flat_map(|w| (1..=26).map(move |h| (w, h)));
    let sizes = small
        .step_by(step)
        .chain([(1, 1), (20, 5), (60, 20), (100, 8), (160, 50)]);
    let mut problems = Vec::new();
    for kitty_enabled in [false, true] {
        let mut kitty = KittyMediaManager::new(kitty_enabled);
        for (width, height) in sizes.clone() {
            let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                let mut layout = None;
                terminal
                    .draw(|f| layout = Some(render_app(f, app, &mut kitty)))
                    .unwrap();
                layout.unwrap()
            }));
            let at = format!("{what} at {width}x{height}, kitty {kitty_enabled}");
            let Ok(layout) = drawn else {
                problems.push(format!("{at}: panics"));
                break;
            };
            let outside =
                |area: &Rect| !area.is_empty() && (area.right() > width || area.bottom() > height);
            let hits = layout.ui_hits.iter().filter(|hit| outside(&hit.area));
            problems.extend(hits.map(|hit| format!("{at}: {hit:?}")));
            let slots = layout.visible_media.iter();
            let slots =
                slots.filter(|s| outside(&Rect::new(s.screen_col, s.screen_row, s.cols, s.rows)));
            problems.extend(slots.map(|slot| format!("{at}: {slot:?}")));
        }
    }
    assert!(
        problems.is_empty(),
        "{}",
        problems[..problems.len().min(30)].join("\n")
    );
}

#[test]
fn the_session_can_be_drawn_in_any_size() {
    let mut app = full_app();
    draw_in_all_sizes("the session", &mut app, 7);
    app.set_toast(WILD);
    app.status_bar_expanded = true;
    app.todos_expanded = Some(true);
    app.global_collapsed = false;
    app.open_subagent_id = Some("sa".into());
    app.follow_tail = false;
    app.scroll_offset = 20;
    app.composer_cursor = 3;
    draw_in_all_sizes("all unfolded", &mut app, 37);
    app.toggle_bg_panel();
    draw_in_all_sizes("agents collapsed", &mut app, 37);
    app.bg_panel_expanded = true;
    app.open_subagent_id = None;
    app.open_bg_task_id = Some("bg".into());
    app.settings.compact_thoughts = true;
    app.settings.sticky_prompts = true;
    app.slash_popup = (0..9)
        .map(|_| PopupItem {
            label: WILD.into(),
            value: WILD.into(),
            description: Some(WILD.into()),
            badge: Some(WILD.into()),
        })
        .collect();
    draw_in_all_sizes("the popup", &mut app, 37);
    app.turns.clear();
    draw_in_all_sizes("no turns", &mut app, 37);
    for role in [PaneRole::Worker, PaneRole::Viewer] {
        app = full_app();
        app.role = role;
        app.pending_requests = requests();
        draw_in_all_sizes("the viewer", &mut app, 37);
    }
}

#[test]
fn requests_can_be_drawn_in_any_size() {
    for request in requests() {
        let mut app = full_app();
        app.turns.truncate(1);
        let what = format!("request {}", request.id);
        app.pending_requests = vec![request];
        draw_in_all_sizes(&what, &mut app, 37);
        app.pending_requests[0].editing_feedback = true;
        app.pending_requests[0].feedback = WILD.into();
        app.pending_requests[0].scroll = 99;
        draw_in_all_sizes(&what, &mut app, 53);
    }
}

#[test]
fn overlays_can_be_drawn_in_any_size() {
    use Overlay::*;
    let skill = json!({
        "id": "global:x", "name": WILD, "description": WILD, "source": "agents", "origin": "agents",
        "scope": "global", "dirPath": WILD, "usageCount": 4, "canDelete": true, "canDedup": true,
        "deletePlan": [{ "op": "unlink", "from": WILD }], "linkedHarnesses": ["agents"],
    });
    let data = json!({
        "servers": [{ "name": WILD, "enabled": true, "deferred": true, "sources": [WILD] }],
        "daemon": { "pid": 1, "uptimeMs": 65_000, "loadedDrivers": [WILD] },
        "auth": { "driver": "claudeAgent", "auth": { "status": WILD } },
        "homeDir": "/home/u", "skills": [skill, skill, skill],
        "rulesDir": WILD, "driver": "claudeAgent", "channel": "system_prompt", "usedBytes": 1,
        "maxBytes": 12000, "rules": [{ "name": WILD, "state": "on", "text": WILD, "bytes": 5 }],
    });
    let mut app = full_app();
    app.turns.truncate(1);
    app.overlay_data = data;
    for overlay in [
        Picker(PickerTab::Harness),
        Picker(PickerTab::Model),
        Picker(PickerTab::Team),
        Status,
        Context,
        Mcp,
        Skills,
        Rules,
        Resume,
        TurnJump,
        Find,
        Help,
        MessageActions,
        RollbackConfirm,
        Mode,
        Plugin,
    ] {
        let what = format!("{overlay:?}");
        app.overlay = overlay;
        for (selected, query) in [(0, ""), (99, ""), (0, WILD)] {
            app.overlay_selected = selected;
            app.overlay_query = query.into();
            draw_in_all_sizes(&what, &mut app, 53);
        }
    }
    app.overlay = Skills;
    app.overlay_query.clear();
    app.skills_confirm = Some(SkillConfirmState {
        skill_id: "global:x".into(),
        skill_name: WILD.into(),
        kind: SkillConfirmKind::Delete,
        ok_focused: true,
    });
    draw_in_all_sizes("deleting a skill", &mut app, 53);
}

#[test]
fn settings_can_be_drawn_in_any_size() {
    let mut app = full_app();
    app.turns.truncate(1);
    app.overlay = Overlay::Settings;
    for tab in SettingsTab::ALL {
        app.settings_tab = tab;
        for selected in [0, 3, 99] {
            app.overlay_selected = selected;
            draw_in_all_sizes(&format!("settings {tab:?}"), &mut app, 53);
        }
        app.settings_editing_text = match tab {
            SettingsTab::General => Some(("open_hook".into(), WILD.into())),
            SettingsTab::Bar => Some(("bar.0".into(), format!("{{model}} {WILD} {{ke"))),
            SettingsTab::Colors => Some(("color.red".into(), WILD.into())),
            _ => None,
        };
        app.settings_edit.after_cursor = 3;
        app.settings_edit.problem = Some(WILD.into());
        draw_in_all_sizes(&format!("editing {tab:?}"), &mut app, 53);
        app.settings_editing_text = None;
    }
}

#[test]
fn documents_can_be_drawn_in_any_size() {
    let mut app = full_app();
    app.turns.truncate(1);
    app.overlay = Overlay::DocDiff;
    let media = |kind: &str| DocViewerMode::Media {
        kind: kind.into(),
        path: "/nowhere.png".into(),
        mime: "image/png".into(),
        size_bytes: 5,
    };
    for mode in [
        DocViewerMode::Auto,
        DocViewerMode::Text,
        DocViewerMode::Diff,
        DocViewerMode::Markdown,
        media("image"),
        media("html"),
        DocViewerMode::Url {
            url: format!("https://example.com/{WILD}"),
            qr_lines: vec!["█▀█".into(); 8],
        },
        DocViewerMode::BinaryFile {
            path: WILD.into(),
            mime: "x/y".into(),
            size_bytes: 5,
        },
        DocViewerMode::Directory {
            path: "/tmp".into(),
            entries: vec![(WILD.into(), true); 30],
        },
    ] {
        let what = format!("{mode:?}");
        app.doc_mode = mode;
        app.doc_path = Some("/tmp/x.rs".into());
        for scroll in [0, 5, u16::MAX] {
            app.doc_scroll = scroll;
            draw_in_all_sizes(&what, &mut app, 53);
        }
    }
}

#[test]
fn a_document_is_not_scrolled_past_its_end() {
    let mut app = full_app();
    app.overlay = Overlay::DocDiff;
    app.doc_mode = DocViewerMode::Text;
    app.doc_content = "line\n".repeat(100);
    app.doc_scroll = 5000;
    let mut kitty = KittyMediaManager::new(false);
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let draw = terminal.draw(|f| drop(render_app(f, &mut app, &mut kitty)));
    draw.unwrap();
    assert!((70..100).contains(&app.doc_scroll), "{}", app.doc_scroll);
}
