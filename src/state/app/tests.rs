use super::*;

#[test]
fn turn_folding_keeps_retained_and_terminal_assistant_replies() {
    let mut t = TurnState::new("1".into(), "hi".into());
    t.assistant_items.push(("a1".into(), "interim".into()));
    t.assistant_items.push(("a2".into(), "kept answer".into()));
    t.assistant_items.push(("a3".into(), "final".into()));
    t.retained_assistant_ids.insert("a2".into());
    t.completed = true;
    assert_eq!(t.visible_assistant_text(true), "kept answer\n\nfinal");
    assert_eq!(
        t.visible_assistant_text(false),
        "interim\n\nkept answer\n\nfinal"
    );
}

#[test]
fn composer_editing_and_queries() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.insert_str("/mod");
    assert_eq!(app.current_slash_query(), Some("mod"));
    app.clear_composer();
    app.insert_str("look at @src/ma");
    assert_eq!(app.current_at_query(), Some("src/ma"));
    app.backspace();
    assert_eq!(app.current_at_query(), Some("src/m"));
    app.move_cursor_left();
    app.insert_str("x");
    assert_eq!(app.composer_text, "look at @src/xm");
    app.move_cursor_home();
    assert_eq!(app.composer_cursor, 0);
    app.move_cursor_end();
    assert_eq!(app.composer_cursor, app.composer_text.len());
    app.insert_str(" ");
    assert_eq!(app.current_at_query(), None, "the mention has ended");

    app.clear_composer();
    app.insert_str("a👩‍💻e\u{301}");
    app.move_cursor_left();
    app.move_cursor_left();
    assert_eq!(app.composer_cursor, 1, "an emoji is one step");
    app.move_cursor_right();
    app.backspace();
    app.delete_forward();
    assert_eq!(app.composer_text, "a");
}

#[test]
fn attachment_serializes_valid_chat_image_attachment() {
    let img = Attachment {
        id: "paste-12345".into(),
        kind: AttachmentKind::Image,
        name: "paste-12345.png".into(),
        mime_type: "image/png".into(),
        size_bytes: 2048,
        stored_path: "/tmp/paste-12345.png".into(),
        is_pasted_text: false,
        dimensions: Some((640, 480)),
        line_count: None,
    };
    let v = img.to_chat_attachment_json();
    assert_eq!(v["type"], "image");
    assert_eq!(v["id"], "paste-12345");
    assert!(!v["id"].as_str().unwrap().contains('.'));
    assert_eq!(v["name"], "paste-12345.png");
    assert_eq!(v["mimeType"], "image/png");
    assert_eq!(v["sizeBytes"], 2048);

    let doc = Attachment {
        id: "att-1-1".into(),
        kind: AttachmentKind::File,
        name: "report.pdf".into(),
        mime_type: "application/pdf".into(),
        size_bytes: 4096,
        stored_path: "/tmp/att-1-1.pdf".into(),
        is_pasted_text: false,
        dimensions: None,
        line_count: None,
    };
    let dv = doc.to_chat_attachment_json();
    assert_eq!(dv["type"], "file");
    assert_eq!(dv["mimeType"], "application/pdf");
    assert!(dv.get("source").is_none());

    let pasted = Attachment {
        id: "att-2-2".into(),
        kind: AttachmentKind::File,
        name: "pasted-text.txt".into(),
        mime_type: "text/plain".into(),
        size_bytes: 40000,
        stored_path: "/tmp/att-2-2.txt".into(),
        is_pasted_text: true,
        dimensions: None,
        line_count: Some(900),
    };
    let pv = pasted.to_chat_attachment_json();
    assert_eq!(pv["type"], "file");
    assert_eq!(pv["source"]["_tag"], "pasted-text");
}

#[test]
fn pasted_blocks_resolve_single_pass_expand_and_delete_atomically() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    let id1 = app.insert_pasted_block("line1\nline2\n[Pasted #2 · 2 lines]".into());
    app.insert_str(" ");
    let id2 = app.insert_pasted_block("a\nb".into());
    assert_eq!(id1, 1);
    assert_eq!(id2, 2);
    assert_eq!(
        app.composer_text,
        "[Pasted #1 · 3 lines] [Pasted #2 · 2 lines]"
    );

    // Single-pass resolution must NOT recursively expand block #2 inside block #1's text.
    assert_eq!(
        app.resolve_composer_text_for_send(),
        "line1\nline2\n[Pasted #2 · 2 lines] a\nb"
    );

    // Atomic backspace removes entire second paste token.
    app.backspace();
    assert_eq!(app.composer_text, "[Pasted #1 · 3 lines] ");
    assert_eq!(app.pasted_blocks.len(), 1);

    // Atomic delete forward removes entire first paste token.
    app.move_cursor_home();
    app.delete_forward();
    assert_eq!(app.composer_text, " ");
    assert!(app.pasted_blocks.is_empty());

    // One-time expand replaces token inline and moves cursor to end of expanded text.
    app.clear_composer();
    let id3 = app.insert_pasted_block("x1\nx2\nx3".into());
    let res = app.expand_pasted_block(id3);
    assert_eq!(res, Some((id3, 3)));
    assert_eq!(app.composer_text, "x1\nx2\nx3");
    assert!(app.pasted_blocks.is_empty());
    assert_eq!(app.composer_cursor, app.composer_text.len());
}

#[test]
fn per_model_effort_levels_respect_model_descriptors() {
    use crate::bridge::protocol::{ModelInfo, ModelOptionChoice, OptionDescriptor};

    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.models = vec![
        ModelInfo {
            slug: "sol".into(),
            name: "GPT Sol".into(),
            short_name: None,
            is_default: true,
            option_descriptors: vec![OptionDescriptor {
                id: "reasoning_effort".into(),
                label: "Effort".into(),
                kind: "select".into(),
                role: Some("reasoning".into()),
                current_value: Some(Value::String("high".into())),
                options: vec![
                    ModelOptionChoice {
                        id: "low".into(),
                        label: "Low".into(),
                        is_default: false,
                    },
                    ModelOptionChoice {
                        id: "high".into(),
                        label: "High".into(),
                        is_default: true,
                    },
                ],
            }],
        },
        ModelInfo {
            slug: "no-eff".into(),
            name: "Fast Only".into(),
            short_name: None,
            is_default: false,
            option_descriptors: Vec::new(),
        },
    ];
    assert_eq!(
        app.effort_levels_for_model(Some("sol")),
        vec!["low", "high"]
    );
    assert_eq!(
        app.default_effort_for_model(Some("sol")),
        Some("high".into())
    );
    assert!(app.effort_levels_for_model(Some("no-eff")).is_empty());
    assert_eq!(app.default_effort_for_model(Some("no-eff")), None);

    // Catalog without any descriptors falls back to session/default effort levels.
    let mut fallback = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    fallback.models = vec![ModelInfo {
        slug: "plain".into(),
        name: "Plain".into(),
        short_name: None,
        is_default: true,
        option_descriptors: Vec::new(),
    }];
    assert_eq!(
        fallback.effort_levels_for_model(Some("plain")),
        vec!["low", "medium", "high", "xhigh", "max"]
    );

    // Unlisted stale current_value falls back to is_default option instead of returning stale id.
    let mut stale = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    stale.models = vec![ModelInfo {
        slug: "m1".into(),
        name: "M1".into(),
        short_name: None,
        is_default: true,
        option_descriptors: vec![OptionDescriptor {
            id: "reasoning_effort".into(),
            label: "Effort".into(),
            kind: "select".into(),
            role: Some("reasoning".into()),
            current_value: Some(Value::String("obsolete".into())),
            options: vec![
                ModelOptionChoice {
                    id: "low".into(),
                    label: "Low".into(),
                    is_default: false,
                },
                ModelOptionChoice {
                    id: "high".into(),
                    label: "High".into(),
                    is_default: true,
                },
            ],
        }],
    }];
    assert_eq!(
        stale.default_effort_for_model(Some("m1")),
        Some("high".into())
    );

    // Lazy-probed Antigravity models inherit sibling thought_level options and default.
    let mut agy = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    agy.model = "gemini-helium".into();
    agy.models = vec![
        ModelInfo {
            slug: "gemini-4-neon".into(),
            name: "Gemini Neon".into(),
            short_name: None,
            is_default: true,
            option_descriptors: vec![OptionDescriptor {
                id: "thought_level".into(),
                label: "Thinking Level".into(),
                kind: "select".into(),
                role: Some("reasoning".into()),
                current_value: Some(Value::String("high".into())),
                options: vec![
                    ModelOptionChoice {
                        id: "low".into(),
                        label: "Low".into(),
                        is_default: false,
                    },
                    ModelOptionChoice {
                        id: "medium".into(),
                        label: "Medium".into(),
                        is_default: false,
                    },
                    ModelOptionChoice {
                        id: "high".into(),
                        label: "High".into(),
                        is_default: false,
                    },
                    ModelOptionChoice {
                        id: "xhigh".into(),
                        label: "Extra".into(),
                        is_default: false,
                    },
                ],
            }],
        },
        ModelInfo {
            slug: "gemini-helium".into(),
            name: "Gemini Helium".into(),
            short_name: None,
            is_default: false,
            option_descriptors: Vec::new(),
        },
    ];
    assert_eq!(
        agy.effort_levels_for_model(Some("gemini-helium")),
        vec!["low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        agy.default_effort_for_model(Some("gemini-helium")),
        Some("high".into())
    );

    // acpRegistry models with shared non-reasoning options (e.g. mode) still inherit sibling reasoning.
    let mut acp = AppState::new("/tmp".into(), "acpRegistry".into(), "acp".into());
    acp.model = "agent-b".into();
    let mode_desc = OptionDescriptor {
        id: "mode".into(),
        label: "Mode".into(),
        kind: "select".into(),
        role: None,
        current_value: Some(Value::String("code".into())),
        options: vec![ModelOptionChoice {
            id: "code".into(),
            label: "Code".into(),
            is_default: true,
        }],
    };
    acp.models = vec![
        ModelInfo {
            slug: "agent-a".into(),
            name: "Agent A".into(),
            short_name: None,
            is_default: true,
            option_descriptors: vec![
                mode_desc.clone(),
                OptionDescriptor {
                    id: "thought_level".into(),
                    label: "Thinking".into(),
                    kind: "select".into(),
                    role: Some("reasoning".into()),
                    current_value: Some(Value::String("medium".into())),
                    options: vec![
                        ModelOptionChoice {
                            id: "low".into(),
                            label: "Low".into(),
                            is_default: false,
                        },
                        ModelOptionChoice {
                            id: "medium".into(),
                            label: "Medium".into(),
                            is_default: true,
                        },
                        ModelOptionChoice {
                            id: "high".into(),
                            label: "High".into(),
                            is_default: false,
                        },
                    ],
                },
            ],
        },
        ModelInfo {
            slug: "agent-b".into(),
            name: "Agent B".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![mode_desc],
        },
    ];
    assert_eq!(
        acp.effort_levels_for_model(Some("agent-b")),
        vec!["low", "medium", "high"]
    );
    assert_eq!(
        acp.default_effort_for_model(Some("agent-b")),
        Some("medium".into())
    );
}

#[test]
fn selection_editing_pasted_expansion_and_mutual_exclusion() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.insert_str("hello ");
    let _pid = app.insert_pasted_block("line1\nline2\nline3\nline4\nline5\nline6".into());
    app.insert_str(" world");
    app.select_all_composer();
    assert!(app.has_selection());
    let expanded = app.selected_composer_text().unwrap();
    assert!(expanded.starts_with("hello line1\nline2"));
    assert!(expanded.ends_with("line6 world"));

    // Setting timeline selection clears composer selection and vice versa.
    app.set_timeline_selection((2, 4), (0, 1));
    assert!(app.composer_selection_range().is_none());
    assert_eq!(app.timeline_selection_range(), Some(((0, 1), (2, 4))));
    app.set_composer_selection(0, 5);
    assert!(app.timeline_selection_range().is_none());
    assert_eq!(app.composer_selection_range(), Some((0, 5)));

    // Typing replaces selection cleanly; backspace deletes selection.
    app.insert_str("hi");
    assert!(app.composer_text.starts_with("hi "));
    assert!(app.composer_selection_range().is_none());

    app.composer_cursor = 0;
    app.move_cursor_right_selecting();
    app.move_cursor_right_selecting();
    assert_eq!(app.selected_composer_text().as_deref(), Some("hi"));
    app.backspace();
    assert!(app.composer_text.starts_with(" [Pasted #"));
    assert!(app.composer_selection_range().is_none());
}

#[test]
fn activity_precedence_elapsed_format_and_unlock_queued_prompt() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    assert_eq!(app.effective_activity(), ActivityState::Connecting);
    app.conn_status = "Cold".into();
    app.activity = ActivityState::Reaped;
    assert_eq!(app.effective_activity(), ActivityState::Reaped);
    app.conn_status = "Reaped".into();
    assert_eq!(app.effective_activity(), ActivityState::Reaped);
    app.conn_status = "Warm".into();
    app.activity = ActivityState::Idle;
    assert_eq!(app.effective_activity(), ActivityState::Idle);
    app.conn_status = "Running".into();
    app.is_running = true;
    app.activity = ActivityState::from_action_kind("read");
    assert_eq!(app.effective_activity(), ActivityState::Reading);
    app.pending_requests.push(PendingRequest {
        id: "r1".into(),
        ..Default::default()
    });
    assert_eq!(app.effective_activity(), ActivityState::Waiting);

    assert_eq!(
        AppState::format_elapsed_clock(std::time::Duration::from_secs(75)),
        "01:15"
    );
    assert_eq!(
        AppState::format_elapsed_clock(std::time::Duration::from_secs(3661)),
        "1:01:01"
    );
    assert_eq!(
        AppState::format_elapsed_compact(std::time::Duration::from_secs(0)),
        "<1s"
    );
    assert_eq!(
        AppState::format_elapsed_compact(std::time::Duration::from_secs(14)),
        "14s"
    );
    assert_eq!(
        AppState::format_elapsed_compact(std::time::Duration::from_secs(84)),
        "1m 24s"
    );

    // Unlocking queued message restores raw_text, pasted_blocks, and attachments when empty.
    let att = Attachment {
        id: "a1".into(),
        kind: AttachmentKind::File,
        name: "notes.txt".into(),
        mime_type: "text/plain".into(),
        size_bytes: 10,
        stored_path: "/tmp/notes.txt".into(),
        is_pasted_text: false,
        dimensions: None,
        line_count: None,
    };
    let pb = PastedBlock {
        id: 7,
        token: "[Pasted #7 · 3 lines]".into(),
        content: "x\ny\nz".into(),
        line_count: 3,
        char_count: 5,
    };
    app.queued_prompts.push(QueuedPrompt {
        text: "check x\ny\nz".into(),
        raw_text: "check [Pasted #7 · 3 lines]".into(),
        pasted_blocks: vec![pb],
        attachments: vec![att.clone()],
    });
    assert!(app.unlock_first_queued_to_composer());
    assert_eq!(app.composer_text, "check [Pasted #7 · 3 lines]");
    assert_eq!(app.pasted_blocks.len(), 1);
    assert_eq!(app.attachments.len(), 1);
    assert!(app.next_paste_id > 7);

    // Unlocking when composer already has content merges cleanly with resolved text to avoid ID collisions.
    app.queued_prompts.push(QueuedPrompt {
        text: "resolved first".into(),
        raw_text: "first [Pasted #7 · 3 lines]".into(),
        pasted_blocks: vec![PastedBlock {
            id: 7,
            token: "[Pasted #7 · 3 lines]".into(),
            content: "dup".into(),
            line_count: 3,
            char_count: 3,
        }],
        attachments: vec![att],
    });
    assert!(app.unlock_first_queued_to_composer());
    assert!(app.composer_text.starts_with("resolved first\ncheck "));
    assert_eq!(app.attachments.len(), 2);
}

#[test]
fn prev_and_next_prompt_place_prompts_at_top_when_possible() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    for i in 0..3 {
        app.turns
            .push(TurnState::new(format!("t{i}"), format!("prompt {i}")));
    }
    app.timeline_total_lines = 150;
    app.timeline_viewport_height = 30; // max_scroll = 120
    app.follow_tail = true;
    app.scroll_offset = 0;
    let prompts = [0usize, 50, 100];

    // Starting at tail (scroll_y = 120), prev lands on turn 2 at row 0 (line 100).
    app.jump_to_prev_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(2));
    assert_eq!(app.current_timeline_scroll_y(), 100);
    assert!(!app.follow_tail);

    // Next prev steps to turn 1 (line 50), then turn 0 (line 0), then stays at 0.
    app.jump_to_prev_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(1));
    assert_eq!(app.current_timeline_scroll_y(), 50);

    app.jump_to_prev_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(0));
    assert_eq!(app.current_timeline_scroll_y(), 0);

    app.jump_to_prev_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(0));
    assert_eq!(app.current_timeline_scroll_y(), 0);

    // Next steps cleanly forward to turn 1 (50) and turn 2 (100), then stays on turn 2.
    app.jump_to_next_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(1));
    assert_eq!(app.current_timeline_scroll_y(), 50);

    app.jump_to_next_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(2));
    assert_eq!(app.current_timeline_scroll_y(), 100);

    app.jump_to_next_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(2));
    assert_eq!(app.current_timeline_scroll_y(), 100);

    // Manual scroll into the middle of turn 1 (scroll_y = 70) with stale focused_turn:
    // prev goes to turn 1 (50) and next from 70 goes to turn 2 (100).
    app.focused_turn = Some(0);
    app.scroll_offset = 120 - 70;
    app.follow_tail = false;
    app.jump_to_prev_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(1));
    assert_eq!(app.current_timeline_scroll_y(), 50);

    app.focused_turn = Some(0);
    app.scroll_offset = 120 - 70;
    app.jump_to_next_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(2));
    assert_eq!(app.current_timeline_scroll_y(), 100);
}

#[test]
fn prompt_navigation_handles_bottom_clamped_and_banner_offsets() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    for i in 0..4 {
        app.turns
            .push(TurnState::new(format!("t{i}"), format!("prompt {i}")));
    }
    // max_scroll = 120 - 30 = 90; turns 2 (line 100) and 3 (line 110) cannot reach row 0.
    app.timeline_total_lines = 120;
    app.timeline_viewport_height = 30;
    app.follow_tail = false;
    app.scroll_offset = 90 - 50; // scroll_y = 50 (turn 1 at top)
    app.focused_turn = Some(1);
    let prompts = [2usize, 50, 100, 110];

    // Next jumps to turn 2 and clamps scroll_y to max_scroll (90).
    app.jump_to_next_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(2));
    assert_eq!(app.current_timeline_scroll_y(), 90);
    assert!(!app.follow_tail);

    // Next again advances focus to turn 3 at the bottom and restores follow_tail.
    app.jump_to_next_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(3));
    assert_eq!(app.current_timeline_scroll_y(), 90);
    assert!(app.follow_tail);

    // Prev from bottom jumps directly up to turn 1 at row 0 (line 50).
    app.jump_to_prev_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(1));
    assert_eq!(app.current_timeline_scroll_y(), 50);

    // Prev from turn 1 places turn 0 at row 0 (line 2), and another prev doesn't scroll down.
    app.jump_to_prev_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(0));
    assert_eq!(app.current_timeline_scroll_y(), 2);

    app.scroll_offset = 90; // scroll_y = 0 (viewing hidden-turns banner above turn 0)
    app.jump_to_prev_prompt(&prompts);
    assert_eq!(app.focused_turn, Some(0));
    assert_eq!(app.current_timeline_scroll_y(), 0);
}
