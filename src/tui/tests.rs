use super::*;

#[test]
fn find_accepts_n_and_mcp_accepts_d_as_filter_text() {
    let client = BridgeClient::new(PathBuf::from("/tmp/nonexistent-eixo-test.sock"));
    let (tx, _rx) = mpsc::unbounded_channel();
    let proto = TerminalProto::new(None, false);
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    let mut t = TurnState::new("1".into(), "neon node".into());
    t.set_assistant_final("a1", "Nice answer");
    app.turns.push(t);

    app.overlay = Overlay::Find;
    app.overlay_query.clear();
    let n_key = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE);
    let cap_n = KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT);
    handle_overlay_key(n_key, &mut app, &client, &tx, &proto, &None);
    handle_overlay_key(cap_n, &mut app, &client, &tx, &proto, &None);
    assert_eq!(app.overlay_query, "nN");

    app.overlay = Overlay::Mcp;
    app.overlay_query.clear();
    let d_key = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
    handle_overlay_key(d_key, &mut app, &client, &tx, &proto, &None);
    assert_eq!(app.overlay_query, "d");
    assert!(is_immediate_local_slash("/help", &PluginBoard::default()));
    assert!(is_immediate_local_slash("/mcp", &PluginBoard::default()));
    assert!(is_immediate_local_slash("/reload", &PluginBoard::default()));
    assert!(!is_immediate_local_slash(
        "/compact",
        &PluginBoard::default()
    ));
    assert!(is_local_slash("/new", &PluginBoard::default()));
    assert!(is_local_slash("/clear", &PluginBoard::default()));
}

#[test]
fn help_menu_filters_and_model_drag_steps_clamped() {
    let client = BridgeClient::new(PathBuf::from("/tmp/nonexistent-eixo-test.sock"));
    let (tx, _rx) = mpsc::unbounded_channel();
    let proto = TerminalProto::new(None, false);
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());

    app.overlay = Overlay::Help;
    app.overlay_query.clear();
    app.overlay_selected = 0;
    assert!(overlay_item_count(&app).unwrap() >= 15);
    for c in "model, eff".chars() {
        handle_overlay_key(
            KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            &mut app,
            &client,
            &tx,
            &proto,
            &None,
        );
    }
    assert_eq!(app.overlay_query, "model, eff");
    assert_eq!(overlay_item_count(&app), Some(1));
    handle_overlay_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.overlay, Overlay::Picker(PickerTab::Model));

    // ModelPicker drag stepping clamps cleanly within bounds
    app.models = (0..5)
        .map(|i| crate::bridge::protocol::ModelInfo {
            slug: format!("m-{i}"),
            name: format!("Model {i}"),
            short_name: None,
            is_default: i == 0,
            option_descriptors: Vec::new(),
        })
        .collect();
    app.overlay_selected = 1;
    let len = overlay_item_count(&app).unwrap();
    assert_eq!(len, 5);
    assert_eq!(step_index(app.overlay_selected, len, 2), 3);
    assert_eq!(step_index(app.overlay_selected, len, 99), 4);
    assert_eq!(step_index(app.overlay_selected, len, -99), 0);
    assert_eq!(step_index(0, 0, 3), 0);
}

#[test]
fn model_picker_arrows_cycle_effort_per_model_and_sync_on_selection() {
    use crate::bridge::protocol::{ModelInfo, ModelOptionChoice, OptionDescriptor};

    let client = BridgeClient::new(PathBuf::from("/tmp/nonexistent-eixo-test.sock"));
    let (tx, _rx) = mpsc::unbounded_channel();
    let proto = TerminalProto::new(None, false);
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.session_state = SessionState::Live;
    app.model = "sol".into();
    app.effort = Some("low".into());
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
                current_value: Some(json!("low")),
                options: vec![
                    ModelOptionChoice {
                        id: "low".into(),
                        label: "Low".into(),
                        is_default: true,
                    },
                    ModelOptionChoice {
                        id: "xhigh".into(),
                        label: "XHigh".into(),
                        is_default: false,
                    },
                ],
            }],
        },
        ModelInfo {
            slug: "mini".into(),
            name: "Mini".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![OptionDescriptor {
                id: "reasoning_effort".into(),
                label: "Effort".into(),
                kind: "select".into(),
                role: Some("reasoning".into()),
                current_value: Some(json!("medium")),
                options: vec![
                    ModelOptionChoice {
                        id: "minimal".into(),
                        label: "Minimal".into(),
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
            }],
        },
        ModelInfo {
            slug: "fast-only".into(),
            name: "Fast Only".into(),
            short_name: None,
            is_default: false,
            option_descriptors: Vec::new(),
        },
    ];

    open_model_picker(&mut app);
    assert_eq!(app.overlay_selected, 0);
    assert_eq!(app.picker_effort.as_deref(), Some("low"));

    handle_overlay_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.picker_effort.as_deref(), Some("xhigh"));
    handle_overlay_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.picker_effort.as_deref(), Some("low"));

    // Moving to "mini" syncs to mini's valid default effort ("medium"), and Right cycles mini's levels.
    handle_overlay_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.overlay_selected, 1);
    assert_eq!(app.picker_effort.as_deref(), Some("medium"));
    handle_overlay_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.picker_effort.as_deref(), Some("high"));

    // Moving to a model with no effort options clears picker_effort and Right leaves it so.
    handle_overlay_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.overlay_selected, 2);
    assert_eq!(app.picker_effort, None);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.picker_effort, None);

    // Cycling effort from footer updates effort in place without setting a blocking toast.
    app.overlay = Overlay::None;
    cycle_effort(&mut app, &client, &tx);
    assert_eq!(app.effort.as_deref(), Some("xhigh"));
    assert!(app.active_toast().is_none());
    let bar = crate::ui::bar::bar_layout(&app, 80, false);
    let hits = bar.hits;
    let text: String = bar
        .lines
        .iter()
        .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
        .collect();
    assert!(text.contains("◐ xhigh"));
    assert!(hits.iter().any(|(_, _, _, h)| *h == UiHit::CycleEffort));

    // Clicking a model row keeps ModelPicker open; changes are detected for click-outside commit.
    open_model_picker(&mut app);
    assert!(!model_picker_has_changes(&app));
    let proto = TerminalProto::new(None, false);
    activate_overlay_item(1, &mut app, &client, &tx, &proto, &None);
    assert_eq!(app.overlay, Overlay::Picker(PickerTab::Model));
    assert_eq!(app.overlay_selected, 1);
    assert!(model_picker_has_changes(&app));
    apply_model_picker_selection(&mut app, &client, &tx);
    assert_eq!(app.overlay, Overlay::None);

    // First effort click on an unprobed Antigravity model (effort=None, default=high) advances to next level.
    let mut agy = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    agy.model = "gemini-helium".into();
    agy.session_state = SessionState::Live;
    agy.effort = None;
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
                current_value: Some(json!("high")),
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
    cycle_effort(&mut agy, &client, &tx);
    assert_eq!(agy.effort.as_deref(), Some("xhigh"));

    // model_picker_has_changes normalizes effort=None vs default, speed off/normal/None, and unmatched query.
    agy.effort = None;
    agy.speed = None;
    open_model_picker(&mut agy);
    assert!(!model_picker_has_changes(&agy));
    agy.picker_speed = Some("off".into());
    assert!(!model_picker_has_changes(&agy));
    agy.option_descriptors = serde_json::from_value(json!([
        {"id":"fastMode","label":"Fast","type":"boolean"}
    ]))
    .unwrap();
    agy.picker_speed = Some("fast".into());
    assert!(model_picker_has_changes(&agy));
    agy.picker_speed = None;
    agy.overlay_query = "nonexistent-custom-slug".into();
    assert!(!model_picker_has_changes(&agy));
}

#[test]
fn composer_vertical_nav_history_fallback_and_crlf_paste() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.prompt_history = vec!["first prompt".into(), "second prompt".into()];
    app.insert_str("hello\r\nworld\rline3");
    assert_eq!(app.composer_text, "hello\nworld\nline3");
    assert_eq!(app.composer_cursor, app.composer_text.len());
    assert!(app.composer_follow_cursor);

    // Moving up/down inside multi-line text moves visually instead of jumping to history.
    app.composer_follow_cursor = false;
    handle_composer_vertical_key(&mut app, 20, true, false);
    assert_eq!(app.history_idx, None);
    assert_eq!(&app.composer_text[..app.composer_cursor], "hello\nworld");
    assert!(app.composer_follow_cursor);
    handle_composer_vertical_key(&mut app, 20, true, false);
    assert_eq!(app.history_idx, None);
    assert_eq!(&app.composer_text[..app.composer_cursor], "hello");
    // Pressing Up on top visual line with explicit newlines stays in draft.
    handle_composer_vertical_key(&mut app, 20, true, false);
    assert_eq!(app.history_idx, None);
    handle_composer_vertical_key(&mut app, 20, false, false);
    assert_eq!(&app.composer_text[..app.composer_cursor], "hello\nworld");

    // Delete forward removes the newline between "world" and "line3".
    app.delete_forward();
    assert_eq!(app.composer_text, "hello\nworldline3");

    // Single-line soft-wrapped draft ("alpha beta " | "gamma delta") moves directly from
    // row 1 to row 0 on the FIRST Up press, then recalls history on the second Up press.
    app.clear_composer();
    app.insert_str("alpha beta gamma delta");
    app.composer_scroll = 3;
    handle_composer_vertical_key(&mut app, 11, true, false);
    assert_eq!(app.history_idx, None);
    let vis = crate::ui::composer::layout_composer_visual_lines(
        &app.composer_text,
        app.composer_cursor,
        11,
    );
    assert_eq!(vis.cursor_row, 0);
    // Click in empty space past the end of soft-wrapped row 0 stays on row 0.
    let click_pos = crate::ui::composer::cursor_byte_at_visual_pos(&app.composer_text, 11, 0, 50);
    let click_vis =
        crate::ui::composer::layout_composer_visual_lines(&app.composer_text, click_pos, 11);
    assert_eq!(click_vis.cursor_row, 0);
    // Down from a long line onto a shorter soft-wrapped line lands on the shorter line, not below it.
    app.set_composer_text("01234567890123456789\nhi there friend");
    app.composer_cursor = 20; // row 1 col 10 (wider than row 2 "hi there ")
    handle_composer_vertical_key(&mut app, 10, false, false);
    let down_vis = crate::ui::composer::layout_composer_visual_lines(
        &app.composer_text,
        app.composer_cursor,
        10,
    );
    assert_eq!(down_vis.cursor_row, 2); // row 2 = "hi there ", NOT row 3 ("friend")

    // Restoring/setting text normalizes CRLF and resets scroll + follow_cursor.
    app.composer_scroll = 5;
    app.composer_follow_cursor = false;
    app.set_composer_text("alpha beta gamma delta");
    assert_eq!(app.composer_scroll, 0);
    assert!(app.composer_follow_cursor);
    handle_composer_vertical_key(&mut app, 11, true, false);
    assert_eq!(
        crate::ui::composer::layout_composer_visual_lines(
            &app.composer_text,
            app.composer_cursor,
            11
        )
        .cursor_row,
        0
    );
    // At row 0 without explicit '\n', Up recalls history and resets scroll.
    handle_composer_vertical_key(&mut app, 11, true, false);
    assert_eq!(app.history_idx, Some(1));
    assert_eq!(app.composer_text, "second prompt");
    assert_eq!(app.composer_scroll, 0);
    assert!(app.composer_follow_cursor);

    // Down goes back to the draft, and from there to an empty composer.
    handle_composer_vertical_key(&mut app, 40, false, false);
    assert_eq!(app.composer_text, "alpha beta gamma delta");
    handle_composer_vertical_key(&mut app, 40, false, false);
    assert_eq!(app.history_idx, None);
    assert!(app.composer_text.is_empty());

    // clamped_cursor safely backs up off mid-UTF-8 byte offsets.
    app.set_composer_text("é");
    app.composer_cursor = 1;
    assert_eq!(app.clamped_cursor(), 0);
    assert_eq!(app.current_at_query(), None);
    app.composer_cursor = 99;
    assert_eq!(app.clamped_cursor(), app.composer_text.len());
}

#[test]
fn a_chosen_file_replaces_the_whole_mention() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.insert_str("see @node_modules/@ty");
    app.at_popup = vec![PopupItem {
        label: String::new(),
        value: "node_modules/@types/a.ts".into(),
        description: None,
        badge: None,
    }];
    apply_popup_item(0, &mut app);
    assert_eq!(app.composer_text, "see @node_modules/@types/a.ts ");
    assert_eq!(app.composer_cursor, app.composer_text.len());
}

#[test]
fn smart_paste_collapses_expands_attaches_and_stash_preserves() {
    let dir = std::env::temp_dir().join(format!("eixo_smart_paste_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let data_dir = dir.join("data");
    std::env::set_var("EIXO_DATA_DIR", &data_dir);
    let doc = dir.join("notes.pdf");
    std::fs::write(&doc, b"%PDF-1.4\nhello").unwrap();

    let mut app = AppState::new(
        dir.to_string_lossy().to_string(),
        "codex".into(),
        "codex".into(),
    );

    // 1) Explicit pasted file path attaches instead of inserting path text.
    handle_smart_text_paste(&mut app, doc.to_str().unwrap());
    assert!(app.composer_text.is_empty());
    assert_eq!(app.attachments.len(), 1);
    assert_eq!(app.attachments[0].name, "notes.pdf");

    // 2) Medium/long paste (>= 6 lines) collapses into a clickable chip and expands once.
    let snippet = (1..=10)
        .map(|i| format!("row {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    handle_smart_text_paste(&mut app, &snippet);
    assert_eq!(app.pasted_blocks.len(), 1);
    assert!(app.composer_text.contains("[Pasted #1 · 10 lines]"));
    assert_eq!(app.resolve_composer_text_for_send(), snippet);

    // 3) Stash preserves text, pasted blocks, and attachments across stash/restore.
    stash_or_restore_draft(&mut app);
    assert!(app.composer_text.is_empty());
    assert!(app.pasted_blocks.is_empty());
    assert!(app.attachments.is_empty());
    assert!(app.stashed_draft.is_some());
    stash_or_restore_draft(&mut app);
    assert_eq!(app.pasted_blocks.len(), 1);
    assert_eq!(app.attachments.len(), 1);
    assert_eq!(app.resolve_composer_text_for_send(), snippet);

    // One-time expand replaces chip with full text.
    assert_eq!(app.expand_pasted_block(1), Some((1, 10)));
    assert_eq!(app.composer_text, snippet);
    assert!(app.pasted_blocks.is_empty());

    // 4) Huge paste (>= 32 KiB) becomes a pasted-text.txt attachment.
    app.clear_composer();
    let huge = "a".repeat(PASTED_TEXT_ATTACHMENT_THRESHOLD_BYTES + 128);
    handle_smart_text_paste(&mut app, &huge);
    assert!(app.composer_text.is_empty());
    assert_eq!(app.attachments.len(), 2);
    assert!(app.attachments[1].is_pasted_text);
    assert_eq!(app.attachments[1].name, "pasted-text.txt");

    for a in app.attachments.drain(..) {
        cleanup_unsent_attachment(&a);
    }
    std::env::remove_var("EIXO_DATA_DIR");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn high_value_slash_helpers_copy_export_rewind_and_classification() {
    // Immediate vs local slash classification
    for cmd in [
        "/rename",
        "/rename New Name",
        "/copy",
        "/copy code",
        "/export",
        "/status",
        "/context",
        "/settings",
    ] {
        assert!(
            is_immediate_local_slash(cmd, &PluginBoard::default()),
            "expected immediate local: {cmd}"
        );
        assert!(
            is_local_slash(cmd, &PluginBoard::default()),
            "expected local: {cmd}"
        );
    }
    for cmd in ["/rewind", "/rewind 2", "/undo"] {
        assert!(
            !is_immediate_local_slash(cmd, &PluginBoard::default()),
            "rewind should not be immediate: {cmd}"
        );
        assert!(
            is_local_slash(cmd, &PluginBoard::default()),
            "expected local: {cmd}"
        );
    }

    // Code block extraction picks the last fenced block
    let md = "Intro\n```rust\nfn first() {}\n```\nMiddle\n```ts\nconst x = 1;\nconsole.log(x);\n```\nOutro";
    assert_eq!(
        extract_last_code_block(md).as_deref(),
        Some("const x = 1;\nconsole.log(x);")
    );
    assert_eq!(extract_last_code_block("no fences here"), None);

    // Rewind count parsing
    assert_eq!(parse_rewind_count(""), Ok(1));
    assert_eq!(parse_rewind_count("3"), Ok(3));
    assert!(parse_rewind_count("0").is_err());
    assert!(parse_rewind_count("abc").is_err());

    // Default export filename + markdown export formatting
    assert_eq!(
        default_export_filename("Eixo Session Naming!", "s-123"),
        "eixo-session-naming.md"
    );
    assert_eq!(default_export_filename("eixo", "s-123"), "s-123.md");

    let dir = std::env::temp_dir().join(format!("eixo_export_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = AppState::new(
        dir.to_string_lossy().to_string(),
        "antigravity".into(),
        "antigravity".into(),
    );
    app.session_id = "s-demo".into();
    app.title = "Session Naming".into();
    app.model = "gemini-4-neon".into();
    let mut t1 = TurnState::new("t-1".into(), "How does naming work?".into());
    t1.set_assistant_final("a-1", "Via `session_info_update`.\n```rs\nfn ok() {}\n```");
    app.turns.push(t1);

    handle_export_command("", &mut app);
    let exported_path = dir.join("session-naming.md");
    assert!(exported_path.exists());
    let content = std::fs::read_to_string(&exported_path).unwrap();
    assert!(content.contains("# Session Naming"));
    assert!(content.contains("How does naming work?"));
    assert!(content.contains("Via `session_info_update`."));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn settings_command_opens_modal_and_lists_compact_thoughts() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    assert!(
        !app.settings.compact_thoughts,
        "compact_thoughts should default to false"
    );

    let client = BridgeClient::new("/tmp/eixo_nonexistent_test.sock".into());
    handle_settings_command("", &mut app, &client);
    assert_eq!(app.overlay, Overlay::Settings);
    assert_eq!(app.settings_tab, SettingsTab::General);
    assert_eq!(
        overlay_item_count(&app),
        Some(crate::ui::overlays::SETTINGS_ITEMS.len())
    );
    assert!(build_slash_popup_items(
        "",
        &PluginBoard::default(),
        &cached_remote_slash_items(&app)
    )
    .iter()
    .any(|it| it.value == "/settings"));

    // Every TUI builtin in BUILTIN_SLASH_SPECS is automatically included in autocomplete
    // even when merging against an older bridge response that omits it (or sends stale tui items).
    let remote = vec![
        PopupItem {
            label: "/help".into(),
            value: "/help".into(),
            description: Some("Old bridge help".into()),
            badge: Some("tui".into()),
        },
        PopupItem {
            label: "/review".into(),
            value: "/review".into(),
            description: Some("Provider review".into()),
            badge: Some("codex".into()),
        },
        PopupItem {
            label: "/skill:setup".into(),
            value: "/skill:setup".into(),
            description: Some("Setup skill".into()),
            badge: Some("skill".into()),
        },
    ];
    let all = build_slash_popup_items("", &PluginBoard::default(), &remote);
    for spec in BUILTIN_SLASH_SPECS {
        assert!(
            all.iter().any(|it| it.value == format!("/{}", spec.name)),
            "builtin /{} missing from autocomplete",
            spec.name
        );
        assert!(is_local_slash(
            &format!("/{}", spec.name),
            &PluginBoard::default()
        ));
        for alias in spec.aliases {
            assert!(is_local_slash(
                &format!("/{alias}"),
                &PluginBoard::default()
            ));
        }
    }
    assert!(all.iter().any(|it| it.value == "/review"));
    assert!(all.iter().any(|it| it.value == "/skill:setup"));
    assert_eq!(all.iter().filter(|it| it.value == "/help").count(), 1);

    // Prefix query "set" ranks /settings ahead of /skill:setup.
    let filtered = build_slash_popup_items("set", &PluginBoard::default(), &remote);
    assert_eq!(
        filtered.first().map(|i| i.value.as_str()),
        Some("/settings")
    );
    assert!(filtered.iter().any(|i| i.value == "/skill:setup"));
}

#[test]
fn orchestrator_presets_select_directly_with_fixed_effort() {
    use crate::bridge::protocol::{ModelInfo, ModelOptionChoice, OptionDescriptor};

    let client = BridgeClient::new(PathBuf::from("/tmp/nonexistent-eixo-orch-test.sock"));
    let (tx, _rx) = mpsc::unbounded_channel();
    let proto = TerminalProto::new(None, false);
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.session_state = SessionState::Live;
    app.model = "gemini-4-neon".into();
    app.effort = Some("high".into());
    let neon_desc = OptionDescriptor {
        id: "thought_level".into(),
        label: "Thinking Level".into(),
        kind: "select".into(),
        role: Some("reasoning".into()),
        current_value: Some(json!("high")),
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
    };
    app.models = vec![
        ModelInfo {
            slug: "gemini-4-neon".into(),
            name: "Gemini Neon".into(),
            short_name: None,
            is_default: true,
            option_descriptors: vec![neon_desc],
        },
        ModelInfo {
            slug: "gemini-4-carbon".into(),
            name: "Gemini Carbon".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![],
        },
        ModelInfo {
            slug: "gemini-helium".into(),
            name: "Gemini Helium".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![],
        },
        ModelInfo {
            slug: "gemini-4-hydrogen".into(),
            name: "Gemini Hydrogen".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![],
        },
        ModelInfo {
            slug: "gemini-pro-orchestrator-neon".into(),
            name: "Orchestrator (Neon)".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![],
        },
        ModelInfo {
            slug: "gemini-pro-orchestrator".into(),
            name: "Orchestrator (Carbon)".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![],
        },
        ModelInfo {
            slug: "claude-opus-5-5".into(),
            name: "Claude Opus 5.5".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![],
        },
        ModelInfo {
            slug: "claude-sonnet-5-5".into(),
            name: "Claude Sonnet 5.5".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![],
        },
    ];

    // Orchestrator presets report no standalone effort levels.
    assert!(app
        .effort_levels_for_model(Some("gemini-pro-orchestrator-neon"))
        .is_empty());
    assert!(app
        .effort_levels_for_model(Some("gemini-pro-orchestrator"))
        .is_empty());
    // Carbon lacks xhigh; Neon has xhigh.
    assert_eq!(
        app.effort_levels_for_model(Some("gemini-4-carbon")),
        vec!["low", "medium", "high"]
    );

    open_model_picker(&mut app);
    assert_eq!(app.overlay_selected, 0);

    // Move down to Orchestrator (Neon) preset row (idx 4).
    for _ in 0..4 {
        handle_overlay_key(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            &mut app,
            &client,
            &tx,
            &proto,
            &None,
        );
    }
    assert_eq!(
        selected_picker_model_slug(&app).as_deref(),
        Some("gemini-pro-orchestrator-neon")
    );
    assert_eq!(app.picker_effort, None);

    // Move down to Orchestrator (Carbon) preset row (idx 5).
    handle_overlay_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(
        selected_picker_model_slug(&app).as_deref(),
        Some("gemini-pro-orchestrator")
    );

    // Right / Alt+E on a preset leaves effort unset (fixed effort).
    handle_overlay_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(run_picker_shortcut(
        &mut app,
        Some(Action::CycleEffort),
        &client,
        &tx
    ));
    assert_eq!(app.picker_effort, None);

    let target = resolve_picker_target(&app).expect("a model");
    assert_eq!(target.model, "gemini-pro-orchestrator");
    assert_eq!(target.effort, None);

    // Pressing Enter commits Orchestrator (Carbon) and closes picker.
    handle_overlay_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.overlay, Overlay::None);

    // Simulate applied Orchestrator (Carbon) in footer: shows Orchestrator (Carbon) with no standalone effort pill.
    app.model = "gemini-pro-orchestrator".into();
    let bar = crate::ui::bar::bar_layout(&app, 100, false);
    let hits = bar.hits;
    let text: String = bar
        .lines
        .iter()
        .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
        .collect();
    assert!(
        text.contains("Orchestrator (Carbon)"),
        "footer text was: {text}"
    );
    assert!(!hits.iter().any(|(_, _, _, h)| *h == UiHit::CycleEffort));

    // Cycling effort outside picker explains fixed effort and points to /team.
    cycle_effort(&mut app, &client, &tx);
    let toast = app.active_toast().unwrap_or("");
    assert!(
        toast.contains("fixed effort") && toast.contains("/team"),
        "unexpected effort toast: {toast}"
    );

    // Re-opening ModelPicker while on Orchestrator (Carbon) focuses idx 5 with no pending changes.
    open_model_picker(&mut app);
    assert_eq!(app.overlay_selected, 5);
    assert_eq!(
        selected_picker_model_slug(&app).as_deref(),
        Some("gemini-pro-orchestrator")
    );
    assert!(!model_picker_has_changes(&app));

    // Team picker still allows Orchestrator presets for Orchestrator role, never for Executor role.
    let orch_choices = team_model_choices(&app, TeamRole::Orchestrator, "");
    assert!(orch_choices
        .iter()
        .any(|c| c.slug.as_deref() == Some("gemini-pro-orchestrator-neon")));
    assert!(orch_choices
        .iter()
        .any(|c| c.slug.as_deref() == Some("gemini-pro-orchestrator")));
    let exec_choices = team_model_choices(&app, TeamRole::Executor, "");
    assert!(exec_choices
        .iter()
        .all(|c| !is_orchestrator_slug(c.slug.as_deref().unwrap_or(""))));
}

#[test]
fn model_picker_default_button_and_startup_precedence() {
    use crate::bridge::protocol::{ModelInfo, ModelOptionChoice, OptionDescriptor};

    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.session_state = SessionState::Live;
    app.display_name = "Antigravity".into();
    app.model = "gemini-4-neon".into();
    app.effort = Some("medium".into());
    let reasoning = OptionDescriptor {
        id: "thought_level".into(),
        label: "Thinking Level".into(),
        kind: "select".into(),
        role: Some("reasoning".into()),
        current_value: Some(json!("medium")),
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
            ModelOptionChoice {
                id: "xhigh".into(),
                label: "Extra".into(),
                is_default: false,
            },
        ],
    };
    app.models = vec![
        ModelInfo {
            slug: "gemini-4-neon".into(),
            name: "Gemini Neon".into(),
            short_name: None,
            is_default: true,
            option_descriptors: vec![reasoning.clone()],
        },
        ModelInfo {
            slug: "gemini-4-carbon".into(),
            name: "Gemini Carbon".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![reasoning],
        },
    ];

    let (tx, _rx) = mpsc::unbounded_channel();
    let client = BridgeClient::new("/tmp/nonexistent-eixo-default-model.sock".into());
    let proto = TerminalProto::new(None, false);

    // Open ModelPicker, move to Gemini Carbon, cycle effort to high, press Alt+D (Default).
    open_model_picker(&mut app);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    handle_overlay_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::ALT),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );

    assert_eq!(app.overlay, Overlay::None);
    let saved = app
        .settings
        .default_model_for("antigravity", None)
        .expect("saved default for antigravity");
    assert_eq!(saved.model, "gemini-4-carbon");
    assert_eq!(saved.effort.as_deref(), Some("high"));
    assert!(app
        .active_toast()
        .unwrap_or("")
        .contains("Default for Antigravity → Gemini Carbon · high"));

    // Fresh startup uses saved default model & reasoning.
    let empty_opts = CliOptions::default();
    let (m, e, s) =
        resolve_startup_model_selection(&empty_opts, None, &app.settings, "antigravity");
    assert_eq!(m.as_deref(), Some("gemini-4-carbon"));
    assert_eq!(e.as_deref(), Some("high"));
    assert_eq!(s, None);

    // CLI effort flag overrides saved effort while keeping saved default model.
    let eff_opts = CliOptions {
        effort: Some("low".into()),
        ..CliOptions::default()
    };
    let (m, e, _) = resolve_startup_model_selection(&eff_opts, None, &app.settings, "antigravity");
    assert_eq!(m.as_deref(), Some("gemini-4-carbon"));
    assert_eq!(e.as_deref(), Some("low"));

    // Explicit CLI --model overrides saved default and does not leak saved effort.
    let model_opts = CliOptions {
        model: Some("helium".into()),
        ..CliOptions::default()
    };
    let (m, e, _) =
        resolve_startup_model_selection(&model_opts, None, &app.settings, "antigravity");
    assert_eq!(m.as_deref(), Some("helium"));
    assert_eq!(e, None);

    // Resumed session keeps its own model/effort instead of saved harness default.
    let resumed = SessionIndexEntry {
        session_id: "s-resumed".into(),
        title: "Resumed".into(),
        cwd: "/tmp".into(),
        harness: "antigravity".into(),
        model: "gemini-4-neon".into(),
        effort: Some("xhigh".into()),
        updated_at: 1,
        turn_count: 1,
        ..Default::default()
    };
    let (m, e, _) =
        resolve_startup_model_selection(&empty_opts, Some(&resumed), &app.settings, "antigravity");
    assert_eq!(m.as_deref(), Some("gemini-4-neon"));
    assert_eq!(e.as_deref(), Some("xhigh"));

    // Different harness without a saved default falls back to None (provider default).
    let (m, e, _) = resolve_startup_model_selection(&empty_opts, None, &app.settings, "codex");
    assert_eq!(m, None);
    assert_eq!(e, None);

    // /settings default_model clear removes the saved default.
    handle_settings_command("default_model clear", &mut app, &client);
    assert!(app
        .settings
        .default_model_for("antigravity", None)
        .is_none());
}

#[test]
fn message_actions_modal_opens_on_click_and_handles_navigation_and_guards() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    let mut t1 = TurnState::new("t1".into(), "First prompt".into());
    t1.set_assistant_final("a1", "First reply");
    t1.completed = true;
    let mut t2 = TurnState::new("t2".into(), "Second prompt".into());
    t2.set_assistant_final("a2", "Second reply");
    t2.completed = true;
    app.turns.push(t1);
    app.turns.push(t2);

    let (tx, _rx) = mpsc::unbounded_channel();
    let client = BridgeClient::new("/tmp/nonexistent-eixo-msg-actions.sock".into());
    let proto = TerminalProto::new(None, false);
    let mut kitty = KittyMediaManager::new(false);

    // Clicking a user message opens Overlay::MessageActions targeting that turn/role.
    execute_timeline_hit(
        TimelineHit::Message {
            turn_idx: 1,
            role: MessageRole::User,
        },
        &mut app,
        &client,
        &tx,
        &mut kitty,
        &proto,
    );
    assert_eq!(app.overlay, Overlay::MessageActions);
    assert_eq!(
        app.message_action_target,
        Some(MessageActionTarget {
            turn_idx: 1,
            role: MessageRole::User,
        })
    );
    assert_eq!(overlay_item_count(&app), Some(3));
    assert_eq!(app.overlay_selected, 0);

    // Keyboard navigation steps through Fork (0), Return (1), Rollback (2); Esc dismisses cleanly.
    handle_overlay_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.overlay_selected, 1);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.overlay_selected, 2);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.overlay_selected, 0);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(app.message_action_target, None);

    // Latest assistant message cannot return (0 dropped turns) and keeps modal open with toast.
    open_message_actions(&mut app, 1, MessageRole::Assistant);
    let target = app.message_action_target.unwrap();
    assert_eq!(target.kept_turns(), 2);
    assert_eq!(target.dropped_turns(app.turns.len()), 0);
    assert!(!target.can_return(app.turns.len()));
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.overlay, Overlay::MessageActions);
    assert!(app
        .active_toast()
        .unwrap_or("")
        .contains("Already at the latest message"));

    // Earlier assistant message has 1 dropped turn and does not restore user prompt.
    let earlier = MessageActionTarget {
        turn_idx: 0,
        role: MessageRole::Assistant,
    };
    assert_eq!(earlier.kept_turns(), 1);
    assert_eq!(earlier.dropped_turns(2), 1);
    assert!(!earlier.restores_prompt());

    // First user message keeps 0 turns, drops all 2 turns, and restores prompt.
    let first_user = MessageActionTarget {
        turn_idx: 0,
        role: MessageRole::User,
    };
    assert_eq!(first_user.kept_turns(), 0);
    assert_eq!(first_user.dropped_turns(2), 2);
    assert!(first_user.restores_prompt());

    // Reseed fallback params drop native_thread_id and carry bounded handoff context.
    app.session_id = "s-123".into();
    app.native_thread_id = Some("native-old".into());
    app.model = "gemini-4-neon".into();
    app.effort = Some("high".into());
    app.title = "My Thread".into();
    let reseed = reseed_params(
        &app,
        Some("User: First prompt\nAssistant: First reply".into()),
    );
    assert_eq!(reseed.session_id.as_deref(), Some("s-123"));
    assert_eq!(reseed.native_thread_id, None);
    assert_eq!(reseed.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(reseed.effort.as_deref(), Some("high"));
    assert_eq!(reseed.title.as_deref(), Some("My Thread"));
    assert!(reseed
        .handoff_context
        .as_deref()
        .unwrap()
        .contains("First reply"));
}

#[test]
fn open_link_hit_opens_local_text_file_in_doc_viewer_at_line_anchor() {
    let dir = std::env::temp_dir().join(format!("eixo_open_link_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("sample.rs");
    let content: String = (1..=30).map(|i| format!("let x_{i} = {i};\n")).collect();
    std::fs::write(&file, &content).unwrap();

    let mut app = AppState::new(
        dir.to_string_lossy().to_string(),
        "antigravity".into(),
        "model".into(),
    );
    let (tx, _rx) = mpsc::unbounded_channel();
    let client = BridgeClient::new("/tmp/nonexistent-eixo-open-link.sock".into());
    let proto = TerminalProto::new(None, false);
    let mut kitty = KittyMediaManager::new(false);

    let target = format!("file://{}#L15-L20", file.to_string_lossy());
    execute_timeline_hit(
        TimelineHit::OpenLink(target),
        &mut app,
        &client,
        &tx,
        &mut kitty,
        &proto,
    );
    assert_eq!(app.overlay, Overlay::DocDiff);
    assert_eq!(
        app.doc_path.as_deref(),
        Some(file.to_string_lossy().as_ref())
    );
    assert_eq!(app.doc_title, "sample.rs:L15");
    assert_eq!(app.doc_scroll, 12);
    assert!(app.doc_content.contains("let x_15 = 15;"));

    // Nonexistent local file shows toast instead of opening overlay.
    app.overlay = Overlay::None;
    execute_timeline_hit(
        TimelineHit::OpenLink("file:///tmp/definitely-missing-eixo-file.rs".into()),
        &mut app,
        &client,
        &tx,
        &mut kitty,
        &proto,
    );
    assert_eq!(app.overlay, Overlay::None);
    assert!(app.active_toast().unwrap_or("").contains("File not found"));

    // Unified remote SSH open router tests (zero host xdg-open):
    let pdf = dir.join("deck.pdf");
    let html = dir.join("demo.html");
    std::fs::write(&pdf, b"%PDF-1.4\n").unwrap();
    std::fs::write(&html, "<html><body>ok</body></html>").unwrap();

    // 1) Remote SSH without a hook falls back to TUI modal for PDF, HTML, and URL.
    let pdf_req = OpenRequest::from_local_path(&pdf, None, false).unwrap();
    assert_eq!(
        dispatch_open_request_with_remote(pdf_req.clone(), &mut app, &proto, &tx, true),
        OpenOutcome::TuiModal
    );
    assert!(matches!(app.doc_mode, DocViewerMode::Media { ref kind, .. } if kind == "pdf"));

    let html_req = OpenRequest::from_local_path(&html, None, false).unwrap();
    assert_eq!(
        dispatch_open_request_with_remote(html_req, &mut app, &proto, &tx, true),
        OpenOutcome::TuiModal
    );
    assert!(matches!(app.doc_mode, DocViewerMode::Media { ref kind, .. } if kind == "html"));
    assert!(app.doc_content.contains("<html>"));

    let url_req =
        OpenRequest::from_link("https://example.com", dir.to_str().unwrap(), false).unwrap();
    assert_eq!(
        dispatch_open_request_with_remote(url_req.clone(), &mut app, &proto, &tx, true),
        OpenOutcome::TuiModal
    );
    assert!(
        matches!(app.doc_mode, DocViewerMode::Url { ref url, .. } if url == "https://example.com")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn single_esc_within_15s_arms_quick_return_and_restores_message_with_attachments() {
    use crate::state::app::AttachmentKind;

    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.session_id = "s-quick".into();
    let mut t1 = TurnState::new("t-1".into(), "Keep me".into());
    t1.completed = true;
    let mut t2 = TurnState::new("t-2".into(), "Fix typo in prompt".into());
    t2.attachments.push(Attachment {
        id: "att-1".into(),
        kind: AttachmentKind::Image,
        name: "shot.png".into(),
        mime_type: "image/png".into(),
        size_bytes: 1234,
        stored_path: "/tmp/shot.png".into(),
        is_pasted_text: false,
        dimensions: Some((100, 100)),
        line_count: None,
    });
    app.turns.push(t1);
    app.turns.push(t2);
    app.is_running = true;

    // Elapsed >= 15s: normal interrupt only, does NOT arm quick-return.
    let stale = std::time::Instant::now()
        - std::time::Duration::from_secs(crate::state::app::QUICK_RETURN_WINDOW_SECS + 1);
    app.turn_started_at = Some(stale);
    app.quick_return_turn = Some(("t-2".into(), stale));
    assert!(!app.can_quick_return_active_turn());
    let client = BridgeClient::new("/tmp/eixo_nonexistent_test.sock".into());
    arm_or_interrupt_active_turn(&mut app, &client);
    assert_eq!(app.pending_quick_return, None);
    assert!(app
        .active_toast()
        .unwrap_or("")
        .contains("Interrupting turn"));

    // Elapsed < 15s: single Esc arms quick-return for the active turn.
    let recent = std::time::Instant::now() - std::time::Duration::from_secs(4);
    app.turn_started_at = Some(recent);
    app.quick_return_turn = Some(("t-2".into(), recent));
    assert!(app.can_quick_return_active_turn());
    arm_or_interrupt_active_turn(&mut app, &client);
    assert_eq!(
        app.pending_quick_return,
        Some(PendingQuickReturn {
            session_id: "s-quick".into(),
            turn_id: "t-2".into(),
        })
    );
    assert!(app
        .active_toast()
        .unwrap_or("")
        .contains("Interrupting & returning message to composer"));

    // Second Esc while armed upgrades to force stop while keeping quick-return armed.
    arm_or_interrupt_active_turn(&mut app, &client);
    assert!(app.pending_quick_return.is_some());
    assert!(app
        .active_toast()
        .unwrap_or("")
        .contains("Force stopping & returning message to composer"));

    // When turn.completed arrives with abortedBeforeStart=true, it drops t-2 and restores
    // both text and attachments to the composer immediately.
    let mut proto = TerminalProto::new(None, false);
    let (tx, _rx) = mpsc::unbounded_channel();
    apply_bridge_event(
        BridgeEvent {
            event: "turn.completed".into(),
            session_id: Some("s-quick".into()),
            payload: json!({
                "status": "interrupted",
                "abortedBeforeStart": true,
                "retainedAssistantIds": [],
            }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(!app.is_running);
    assert_eq!(app.pending_quick_return, None);
    assert_eq!(app.turns.len(), 1);
    assert_eq!(app.turns[0].id, "t-1");
    assert_eq!(app.composer_text, "Fix typo in prompt");
    assert_eq!(app.attachments.len(), 1);
    assert_eq!(app.attachments[0].name, "shot.png");
    assert!(app
        .active_toast()
        .unwrap_or("")
        .contains("message & attachments restored to composer"));
}

#[tokio::test]
async fn continuation_continue_and_reconnect_never_arm_quick_return() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.session_id = "s-long".into();
    app.session_state = SessionState::Live;
    let mut t1 = TurnState::new("t-1".into(), "Long running task".into());
    t1.completed = true;
    app.turns.push(t1);

    let client = BridgeClient::new("/tmp/eixo_nonexistent_test.sock".into());
    let mut proto = TerminalProto::new(None, false);
    let (tx, _rx) = mpsc::unbounded_channel();

    // 1. Continuation (e.g. background task wake or auto-resume) must NOT arm quick-return.
    apply_bridge_event(
        BridgeEvent {
            event: "turn.started".into(),
            session_id: Some("s-long".into()),
            payload: json!({ "isContinuation": true, "summary": "Continuing..." }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(app.is_running);
    assert!(app.turn_started_at.is_some());
    assert!(!app.can_quick_return_active_turn());
    arm_or_interrupt_active_turn(&mut app, &client);
    assert_eq!(app.pending_quick_return, None);

    // 2. Manual /continue on an existing turn must NOT arm quick-return.
    app.is_running = false;
    app.turn_started_at = None;
    trigger_continue_turn(&mut app, &mut proto, &client, &tx);
    assert!(app.is_running);
    assert!(app.turn_started_at.is_some());
    assert!(!app.can_quick_return_active_turn());
    arm_or_interrupt_active_turn(&mut app, &client);
    assert_eq!(app.pending_quick_return, None);

    // 3. Reconnecting / hot-reloading mid-turn (only turn_started_at set, no quick_return_turn)
    // must NOT arm quick-return.
    app.quick_return_turn = None;
    app.turn_started_at = Some(std::time::Instant::now());
    assert!(!app.can_quick_return_active_turn());
    arm_or_interrupt_active_turn(&mut app, &client);
    assert_eq!(app.pending_quick_return, None);
}

#[test]
fn apply_rewind_success_restores_attachments_only_turn_without_clobbering_draft() {
    use crate::state::app::AttachmentKind;

    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.session_id = "s-att-only".into();
    let mut t1 = TurnState::new("t-1".into(), String::new());
    t1.attachments.push(Attachment {
        id: "att-2".into(),
        kind: AttachmentKind::File,
        name: "spec.pdf".into(),
        mime_type: "application/pdf".into(),
        size_bytes: 512,
        stored_path: "/tmp/spec.pdf".into(),
        is_pasted_text: false,
        dimensions: None,
        line_count: None,
    });
    app.turns.push(t1);

    apply_rewind_success(&mut app, 1, true, Some(None), true, false);
    assert!(app.turns.is_empty());
    assert!(app.composer_text.is_empty());
    assert_eq!(app.attachments.len(), 1);
    assert_eq!(app.attachments[0].name, "spec.pdf");
    assert!(app
        .active_toast()
        .unwrap_or("")
        .contains("attachments restored to composer"));
}

#[test]
fn settings_tabs_capture_slash_shortcut_and_update_help_menu_dynamically() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.slash_commands.push(SlashCommandInfo {
        name: "review".into(),
        description: Some("Review current changes".into()),
        hint: None,
        offered: true,
        tier: 3,
        source: Some("provider".into()),
        badge: Some("codex".into()),
    });
    let client = BridgeClient::new("/tmp/eixo_nonexistent_test.sock".into());
    let (tx, _rx) = mpsc::unbounded_channel();
    let proto = TerminalProto::new(None, false);

    // Open /settings shortcuts directly.
    handle_settings_command("shortcuts", &mut app, &client);
    assert_eq!(app.overlay, Overlay::Settings);
    assert_eq!(app.settings_tab, SettingsTab::Shortcuts);

    // Shift+Tab switches to General, Tab back to Shortcuts.
    handle_overlay_key(
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.settings_tab, SettingsTab::General);
    // Step Quick-return Esc window down from 15s -> 10s.
    let quick_return = SETTINGS_ITEMS
        .iter()
        .position(|i| i.key == "quick_return_secs");
    app.overlay_selected = quick_return.unwrap();
    handle_overlay_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.settings.quick_return_secs, 10);

    // Switch back to Shortcuts tab and filter to /compact.
    handle_overlay_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.settings_tab, SettingsTab::Shortcuts);
    app.overlay_query = "/compact".into();
    app.overlay_selected = 0;

    // Enter starts capture mode for /compact.
    handle_overlay_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.settings_capturing_shortcut.as_deref(), Some("/compact"));

    // Plain Esc cancels capture WITHOUT closing Settings.
    handle_overlay_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.settings_capturing_shortcut, None);
    assert_eq!(app.overlay, Overlay::Settings);

    // Click (activate_overlay_item) starts capture, then pressing Alt+C binds /compact!
    activate_overlay_item(0, &mut app, &client, &tx, &proto, &None);
    assert_eq!(app.settings_capturing_shortcut.as_deref(), Some("/compact"));
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::ALT),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.settings_capturing_shortcut, None);
    assert_eq!(
        app.settings.shortcuts.get("/compact").map(String::as_str),
        Some("Alt+C")
    );

    // Help menu automatically reflects Alt+C for compact!
    let help_compact = filtered_help_items_for_app(&app, "compact");
    assert!(
        help_compact
            .iter()
            .any(|e| e.id == "compact" && e.key == "Alt+C"),
        "Help menu did not auto-update for /compact: {help_compact:?}"
    );

    // Bind provider slash command /review to F3 and verify it appears in Help menu & Keybindings!
    app.overlay_query = "/review".into();
    app.overlay_selected = 0;
    handle_overlay_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.settings_capturing_shortcut.as_deref(), Some("/review"));
    handle_overlay_key(
        KeyEvent::new(KeyCode::F(3), KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(
        app.settings.shortcuts.get("/review").map(String::as_str),
        Some("F3")
    );

    let kb = Keybindings::empty();
    assert_eq!(
        kb.match_action(
            KeyEvent::new(KeyCode::F(3), KeyModifiers::NONE),
            &app.settings.shortcuts,
            &[]
        ),
        Some(Action::SlashCommand("/review".into()))
    );
    let help_review = filtered_help_items_for_app(&app, "/review");
    assert!(
        help_review
            .iter()
            .any(|e| e.id == "/review" && e.key == "F3"),
        "Custom-bound provider /command missing from Help menu: {help_review:?}"
    );
}

#[test]
fn skills_overlay_handles_filter_sort_delete_dedup_confirm_and_layered_esc() {
    let mut app = AppState::new(
        "/tmp/eixo".into(),
        "antigravity".into(),
        "antigravity".into(),
    );
    let client = BridgeClient::new("/tmp/eixo_nonexistent_test.sock".into());
    let (tx, _rx) = mpsc::unbounded_channel();
    let proto = TerminalProto::new(None, false);

    app.overlay = Overlay::Skills;
    app.overlay_data = json!({
        "homeDir": "/home/u",
        "skills": [
            {
                "id": "global:ponytail",
                "name": "ponytail",
                "origin": "agents",
                "scope": "global",
                "usageCount": 400,
                "canDelete": true,
                "canDedup": false,
                "updateKind": "none"
            },
            {
                "id": "local:proj-skill",
                "name": "proj-skill",
                "origin": "project:claude",
                "scope": "local",
                "usageCount": 5,
                "canDelete": true,
                "canDedup": true,
                "dedupTarget": "/tmp/eixo/.agents/skills/proj-skill",
                "updateKind": "none"
            }
        ]
    });

    // 1) 's' cycles sort mode
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(
        app.skills_sort,
        crate::state::app::SkillSortMode::RecentDesc
    );
    app.skills_sort = crate::state::app::SkillSortMode::UsesDesc;

    // 2) 'd' opens Delete confirm with safe default ok_focused = false; Tab toggles; Esc closes confirm only!
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(matches!(
        app.skills_confirm,
        Some(SkillConfirmState {
            kind: SkillConfirmKind::Delete,
            ok_focused: false,
            ..
        })
    ));
    handle_overlay_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(app.skills_confirm.as_ref().unwrap().ok_focused);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(app.skills_confirm.is_none());
    assert_eq!(app.overlay, Overlay::Skills);

    // 3) Clicking unselected row 1 selects it (does NOT close modal); 'm' opens Dedup confirm; 't' toggles target!
    activate_overlay_item(1, &mut app, &client, &tx, &proto, &None);
    assert_eq!(app.overlay_selected, 1);
    assert_eq!(app.overlay, Overlay::Skills);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(matches!(
        app.skills_confirm,
        Some(SkillConfirmState {
            kind: SkillConfirmKind::Dedup {
                target_global: false
            },
            ok_focused: true,
            ..
        })
    ));
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(matches!(
        app.skills_confirm,
        Some(SkillConfirmState {
            kind: SkillConfirmKind::Dedup {
                target_global: true
            },
            ..
        })
    ));
    // 'n' cancels confirm cleanly
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(app.skills_confirm.is_none());

    // 4) '/' enters filter mode -> typing 'd' appends to query instead of triggering delete!
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(app.skills_filter_mode);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(app.skills_confirm.is_none());
    assert_eq!(app.overlay_query, "d");

    // 5) Layered Esc: 1st exits filter mode, 2nd clears query, 3rd closes overlay
    handle_overlay_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(!app.skills_filter_mode);
    assert_eq!(app.overlay_query, "d");
    assert_eq!(app.overlay, Overlay::Skills);

    handle_overlay_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(app.overlay_query.is_empty());
    assert_eq!(app.overlay, Overlay::Skills);

    handle_overlay_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.overlay, Overlay::None);

    // 6) 'h' toggles hidden harness-internal skills, 'M' opens DedupAll confirm, and /settings auto_dedup_skills toggles!
    app.overlay = Overlay::Skills;
    assert!(!app.skills_show_other_harness_internal);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(app.skills_show_other_harness_internal);
    // The bridge moves them all, so all count, also those the filter hides.
    app.overlay_query = "ponytail".into();
    handle_overlay_key(
        KeyEvent::new(KeyCode::Char('M'), KeyModifiers::SHIFT),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(matches!(
        app.skills_confirm,
        Some(SkillConfirmState {
            kind: SkillConfirmKind::DedupAll,
            ok_focused: true,
            ..
        })
    ));
    handle_overlay_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert!(app.skills_confirm.is_none());
    app.overlay_query.clear();

    assert!(app.settings.auto_dedup_skills);
    handle_settings_command("auto_dedup_skills false", &mut app, &client);
    assert!(!app.settings.auto_dedup_skills);
    handle_settings_command("auto_dedup_skills true", &mut app, &client);
    assert!(app.settings.auto_dedup_skills);

    // 7) Left/Right arrows cycle scope tabs: all -> project -> native -> global -> all (and reverse)
    app.overlay = Overlay::Skills;
    app.skills_scope_tab = SkillScopeTab::All;
    app.overlay_selected = 1;
    handle_overlay_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.skills_scope_tab, SkillScopeTab::Project);
    assert_eq!(app.overlay_selected, 0);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.skills_scope_tab, SkillScopeTab::Native);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.skills_scope_tab, SkillScopeTab::Global);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.skills_scope_tab, SkillScopeTab::All);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.skills_scope_tab, SkillScopeTab::Global);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.skills_scope_tab, SkillScopeTab::Native);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.skills_scope_tab, SkillScopeTab::Project);
    handle_overlay_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        &mut app,
        &client,
        &tx,
        &proto,
        &None,
    );
    assert_eq!(app.skills_scope_tab, SkillScopeTab::All);
}

#[test]
fn background_history_window_prepends_seamlessly_and_evicts_only_when_distant() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.session_id = "s-mem".into();
    app.settings.resume_window_turns = 12;
    app.timeline_viewport_height = 20;

    // Start with 12 loaded turns and 10 earlier turns on disk.
    for i in 10..22 {
        let mut t = TurnState::new(format!("t-{i}"), format!("prompt {i}"));
        t.completed = true;
        app.turns.push(t);
    }
    app.hidden_earlier_turns = 10;
    app.focused_turn = Some(1);
    app.scroll_offset = 45;
    app.follow_tail = false;

    // Prepending 6 background-loaded earlier turns adjusts focused_turn and hidden count
    // WITHOUT modifying scroll_offset (keeps viewport visually anchored).
    let chunk: Vec<TurnState> = (4..10)
        .map(|i| {
            let mut t = TurnState::new(format!("t-{i}"), format!("prompt {i}"));
            t.completed = true;
            t
        })
        .collect();
    apply_earlier_turns_loaded(&mut app, "s-mem", 4..10, chunk);
    assert_eq!(app.turns.len(), 18);
    assert_eq!(app.turns[0].id, "t-4");
    assert_eq!(app.hidden_earlier_turns, 4);
    assert_eq!(app.focused_turn, Some(7));
    assert_eq!(app.scroll_offset, 45);

    // A late answer, for turns that are no longer the hidden ones, is ignored.
    apply_earlier_turns_loaded(
        &mut app,
        "s-mem",
        4..10,
        vec![TurnState::new("stale".into(), "stale".into())],
    );
    assert_eq!(app.turns.len(), 18);

    // Push up to 25 turns (> keep_window 12 + spill margin 8 = 20).
    for i in 22..29 {
        let mut t = TurnState::new(format!("t-{i}"), format!("prompt {i}"));
        t.completed = true;
        app.turns.push(t);
    }
    assert_eq!(app.turns.len(), 25);

    // When scrolled near the top (not follow_tail and no safe cut_line), eviction refuses!
    assert_eq!(evict_distant_turns_if_safe(&mut app, &None, false), 0);
    assert_eq!(app.turns.len(), 25);

    // When back at tail (follow_tail = true), eviction still refuses until turns are durable.
    app.follow_tail = true;
    app.focused_turn = Some(20);
    assert_eq!(evict_distant_turns_if_safe(&mut app, &None, false), 0);
    assert_eq!(app.turns.len(), 25);

    // Once the turns are confirmed durable on disk under the owner lease, oldest turns spill out cleanly.
    let lease = history::try_acquire_session_owner("s-mem").unwrap();
    lease.note_durable_turns(29);
    app.session_owner = Some(lease);
    let evicted = evict_distant_turns_if_safe(&mut app, &None, false);
    assert_eq!(evicted, 13); // 25 -> 12
    assert_eq!(app.turns.len(), 12);
    assert_eq!(app.turns[0].id, "t-17");
    assert_eq!(app.hidden_earlier_turns, 4 + 13);
    assert_eq!(app.focused_turn, Some(7));
}

#[test]
fn hook_placeholders_stay_literal_text_in_every_kind_of_quotes() {
    let values = [
        ("log_file", "/tmp/bg logs/a.log".to_string()),
        ("label", "$(rm -rf /) `id` it's {action} \"\\".to_string()),
        ("action", "open".to_string()),
    ];
    let expand = |template: &str| expand_hook(template, &values);
    assert_eq!(
        expand("run {action} ${HOME} {other}"),
        "run open ${HOME} {other}"
    );
    assert_eq!(expand("x \\\"{action}"), "x \\\"open");
    // Quoted twice, for the shell that tmux starts too.
    assert_eq!(
        expand("tmux split-window \"tail -f {log_file}\""),
        "tmux split-window \"tail -f '/tmp/bg logs/a.log'\""
    );

    let run = |script: &str| {
        let out = std::process::Command::new("sh")
            .args(["-c", script])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let label = values[1].1.replace("rm -rf /", "echo ran");
    let values = [
        ("label", label.clone()),
        ("path", "/tmp/my file.txt".to_string()),
        ("empty", String::new()),
    ];
    // Single-level quoted tokens must expand directly without spurious `'...'` wrappers.
    assert_eq!(
        run(&expand_hook("printf %s \"{path}\"", &values)),
        "/tmp/my file.txt"
    );
    assert_eq!(
        run(&expand_hook("printf %s '{path}'", &values)),
        "/tmp/my file.txt"
    );
    assert_eq!(run(&expand_hook("printf %s \"{empty}\"", &values)), "");
    assert_eq!(run(&expand_hook("printf %s \"{label}\"", &values)), label);
    assert_eq!(run(&expand_hook("printf %s '{label}'", &values)), label);
    // Unquoted, nested quotes in both directions, escaped double quotes, and comment with stray quote.
    for script in [
        "printf %s {label}",
        "sh -c \"printf %s {label}\"",
        "sh -c 'printf %s {label}'",
        "sh -c \"printf %s '{label}'\"",
        "sh -c 'printf %s \"{label}\"'",
        "sh -c \"printf %s \\\"{label}\\\"\"",
        "# \"comment with stray quote\nprintf %s \"{label}\"",
    ] {
        assert_eq!(run(&expand_hook(script, &values)), label, "{script}");
    }
}

#[test]
fn a_hook_reports_why_it_failed_and_a_viewer_that_stays_open_does_not() {
    let run = |command: &str, ms| {
        Hook::new(
            command,
            "EIXO_BG_",
            &[("label", "dev server".into())],
            "/tmp",
        )
        .run(Duration::from_millis(ms))
    };
    assert_eq!(run("test \"$EIXO_BG_LABEL\" = 'dev server'", 5000), Ok(()));
    let error = run("echo no display >&2; exit 3", 5000).unwrap_err();
    assert!(
        error.contains("no display") && error.contains('3'),
        "{error}"
    );
    assert_eq!(run("sleep 1; exit 1", 50), Ok(()));
}

#[tokio::test]
async fn subagent_hook_lifecycle_fires_ended_even_when_activity_arrives_first() {
    let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
    app.session_id = "s-hook-race".into();
    let tmp = std::env::temp_dir().join(format!(
        "eixo-hook-race-{}-{}",
        std::process::id(),
        now_ms()
    ));
    app.settings.subagent_hook = format!("printf '%s\\n' {{action}} >> {}", tmp.display());
    app.settings.subagent_hook_auto = true;

    let (tx, _rx) = mpsc::unbounded_channel();
    let client = BridgeClient::new(PathBuf::from("/tmp/nonexistent-eixo-test.sock"));
    let mut proto = TerminalProto::new(None, false);

    // 1. Subagent starts.
    apply_bridge_event(
        BridgeEvent {
            event: "subagent.updated".into(),
            session_id: Some("s-hook-race".into()),
            payload: json!({
                "subagent": {
                    "id": "sa-race-1",
                    "title": "Race Test",
                    "status": "running"
                }
            }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(app.active_subagent_hooks.contains("sa-race-1"));

    // 2. Inline fallback viewer does not interfere with hook lifecycle.
    open_subagent_action("sa-race-1", &mut app, &tx, false);
    assert_eq!(app.open_subagent_id.as_deref(), Some("sa-race-1"));

    // 3. subagent.activity arrives with status="idle" BEFORE subagent.updated.
    apply_bridge_event(
        BridgeEvent {
            event: "subagent.activity".into(),
            session_id: Some("s-hook-race".into()),
            payload: json!({
                "subagentId": "sa-race-1",
                "status": "idle",
                "activity": null
            }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(!app.active_subagent_hooks.contains("sa-race-1"));

    // 4. Subsequent subagent.updated with status="idle" must NOT double-fire ended.
    apply_bridge_event(
        BridgeEvent {
            event: "subagent.updated".into(),
            session_id: Some("s-hook-race".into()),
            payload: json!({
                "subagent": {
                    "id": "sa-race-1",
                    "title": "Race Test",
                    "status": "idle"
                }
            }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(!app.active_subagent_hooks.contains("sa-race-1"));

    // Wait briefly for the spawned hook shell calls to append to temp file.
    for _ in 0..30 {
        if let Ok(content) = std::fs::read_to_string(&tmp) {
            if content.lines().count() >= 2 {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let logged = std::fs::read_to_string(&tmp).unwrap_or_default();
    let _ = std::fs::remove_file(&tmp);
    let actions: Vec<&str> = logged.lines().collect();
    assert_eq!(actions, vec!["started", "ended"]);
}

#[tokio::test]
async fn subagents_clear_on_empty_snapshot_reconcile_and_bridge_disconnect() {
    let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
    app.session_id = "s-reconcile".into();
    let tmp = std::env::temp_dir().join(format!(
        "eixo-sa-reconcile-{}-{}",
        std::process::id(),
        now_ms()
    ));
    app.settings.subagent_hook = format!(
        "printf '%s:%s\\n' {{subagent_id}} {{action}} >> {}",
        tmp.display()
    );
    app.settings.subagent_hook_auto = true;

    let (tx, _rx) = mpsc::unbounded_channel();
    let client = BridgeClient::new(PathBuf::from("/tmp/nonexistent-eixo-test.sock"));
    let mut proto = TerminalProto::new(None, false);

    // Simulate stale subagent carried over from hot-reload snapshot.
    let stale = SubagentState {
        id: "hc:t2jj".into(),
        child_thread_id: None,
        native_task_id: None,
        title: "bg-before-count-find-loca-759b8e".into(),
        prompt: String::new(),
        model: None,
        status: "running".into(),
        summary: None,
        activity: Some("eixo · working".into()),
        step_count: 0,
        started_at: None,
        started_at_ms: 1000,
        log_path: None,
        external: false,
        command: None,
        entries: vec![],
        transcript: String::new(),
        osc_app: None,
        worker: false,
    };
    app.subagents.push(stale.clone());
    app.active_subagent_hooks.insert(stale.id.clone());
    app.open_subagent_id = Some(stale.id.clone());

    // 1. Reconciling against an empty daemon snapshot (reset_transient=false) must clear it and fire `ended`.
    sync_subagents_from_snapshot(&mut app, Vec::new(), &mut proto, &tx, false);
    assert!(
        app.subagents.is_empty(),
        "empty daemon snapshot must clear stale subagents"
    );
    assert!(
        app.open_subagent_id.is_none(),
        "open_subagent_id must clear when subagent is gone"
    );
    assert!(
        app.active_subagent_hooks.is_empty(),
        "active hook tracking must clear"
    );

    // 2. bridge.disconnected must also clear app.subagents and open_subagent_id immediately.
    app.subagents.push(SubagentState {
        id: "sa-live-2".into(),
        ..stale
    });
    app.active_subagent_hooks.insert("sa-live-2".into());
    app.open_subagent_id = Some("sa-live-2".into());
    app.reconnecting_bridge = true; // prevent spawning real reconnect task in test
    apply_bridge_event(
        BridgeEvent {
            event: "bridge.disconnected".into(),
            session_id: None,
            payload: json!({}),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(
        app.subagents.is_empty(),
        "bridge.disconnected must clear subagents"
    );
    assert!(
        app.open_subagent_id.is_none(),
        "bridge.disconnected must clear open_subagent_id"
    );
    assert!(app.active_subagent_hooks.is_empty());

    app.hook_runner.flush(Duration::from_secs(2));
    let logged = std::fs::read_to_string(&tmp).unwrap_or_default();
    let _ = std::fs::remove_file(&tmp);
    let lines: Vec<&str> = logged.lines().collect();
    assert_eq!(lines, vec!["hc:t2jj:ended", "sa-live-2:ended"]);
}

#[tokio::test]
async fn bg_task_hook_runner_preserves_strict_fifo_order_under_rapid_start_end_bursts() {
    let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
    app.session_id = "s-bg-fifo".into();
    let tmp =
        std::env::temp_dir().join(format!("eixo-bg-fifo-{}-{}", std::process::id(), now_ms()));
    // Deliberately slow down `started` so concurrent execution would let `ended` overtake it.
    app.settings.background_task_hook = format!(
        "if [ {{action}} = started ]; then sleep 0.05; fi; printf '%s:%s\\n' \"$EIXO_HOOK_SEQ\" {{action}} >> {}",
        tmp.display()
    );
    app.settings.background_task_hook_auto = true;

    let (tx, _rx) = mpsc::unbounded_channel();
    let client = BridgeClient::new(PathBuf::from("/tmp/nonexistent-eixo-test.sock"));
    let task = BackgroundTaskItem {
        task_id: "call_rapid".into(),
        kind: "command".into(),
        item_id: Some("item_1".into()),
        native_item_id: None,
        command: Some("grep foo".into()),
        description: None,
        label: "grep foo".into(),
        awaited: false,
        needs_user_action: false,
        started_at_ms: 1,
        log_path: None,
    };

    // Rapid burst: started -> ended -> started -> ended (the exact race that orphaned t2fw).
    sync_background_tasks(&mut app, vec![task.clone()], &client, &tx);
    sync_background_tasks(&mut app, vec![], &client, &tx);
    sync_background_tasks(&mut app, vec![task], &client, &tx);
    sync_background_tasks(&mut app, vec![], &client, &tx);

    assert!(app.hook_runner.flush(Duration::from_secs(5)));
    let logged = std::fs::read_to_string(&tmp).unwrap_or_default();
    let _ = std::fs::remove_file(&tmp);
    let lines: Vec<(u64, &str)> = logged
        .lines()
        .filter_map(|l| l.split_once(':'))
        .map(|(seq, action)| (seq.parse().unwrap(), action))
        .collect();
    assert!(lines.windows(2).all(|w| w[0].0 < w[1].0), "{lines:?}");
    let actions: Vec<&str> = lines.iter().map(|(_, action)| *action).collect();
    assert_eq!(
        actions,
        vec!["started", "ended", "started", "ended"],
        "bg hooks must execute strictly FIFO so ended never overtakes started"
    );
}

#[tokio::test]
async fn bg_task_hooks_fire_ended_for_orphaned_active_ids_without_task_entries() {
    let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
    app.session_id = "s-bg-orphan".into();
    let tmp = std::env::temp_dir().join(format!(
        "eixo-bg-orphan-{}-{}",
        std::process::id(),
        now_ms()
    ));
    app.settings.background_task_hook = format!(
        "printf '%s:%s\\n' \"$EIXO_BG_TASK_ID\" {{action}} >> {}",
        tmp.display()
    );
    app.settings.background_task_hook_auto = true;

    let (tx, _rx) = mpsc::unbounded_channel();
    let client = BridgeClient::new(PathBuf::from("/tmp/nonexistent-eixo-test.sock"));

    // Orphaned ID left in active_bg_hooks when background_tasks is empty (e.g. older hot-reload).
    app.active_bg_hooks.insert("call_orphan_sync".into());
    sync_background_tasks(&mut app, vec![], &client, &tx);
    assert!(app.active_bg_hooks.is_empty());

    // Orphaned ID left in active_bg_hooks during cleanup_active_hooks.
    app.active_bg_hooks.insert("call_orphan_cleanup".into());
    cleanup_active_hooks(&mut app, &tx);
    assert!(app.active_bg_hooks.is_empty());

    assert!(app.hook_runner.flush(Duration::from_secs(5)));
    let logged = std::fs::read_to_string(&tmp).unwrap_or_default();
    let _ = std::fs::remove_file(&tmp);
    let lines: Vec<&str> = logged.lines().collect();
    assert_eq!(
        lines,
        vec!["call_orphan_sync:ended", "call_orphan_cleanup:ended"]
    );
}

#[test]
fn settings_overlay_renders_hook_text_editor_wide_and_narrow() {
    use ratatui::backend::TestBackend;
    let mut app = AppState::new("/repo".into(), "claudeAgent".into(), "claude".into());
    app.overlay = Overlay::Settings;
    app.settings_editing_text = Some((
        "background_task_hook".into(),
        "herdr-core pane --readonly -- tail -f {log_file}".into(),
    ));
    for (w, h) in [(160u16, 50u16), (40u16, 24u16)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            let _ = crate::ui::overlays::render_overlay_with_kitty(f, f.area(), &app, false);
        })
        .unwrap();
        let screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            screen.contains("✎"),
            "expected text editor indicator at {w}x{h}"
        );
    }
}

/// A background task ends after the turn, and the answer to that comes last.
#[tokio::test]
async fn what_a_continued_turn_says_comes_last() {
    let mut app = AppState::new("/repo".into(), "claudeAgent".into(), "claude".into());
    app.session_id = "s-continued".into();
    app.turns.push(TurnState::new("t-1".into(), "Go".into()));
    let mut proto = TerminalProto::new(None, false);
    let (tx, _rx) = mpsc::unbounded_channel();
    let client = BridgeClient::new(PathBuf::from("/tmp/eixo_test_continued.sock"));
    for (event, payload) in [
        (
            "assistant.completed",
            json!({ "itemId": "a", "text": "one", "seq": 1 }),
        ),
        (
            "assistant.completed",
            json!({ "itemId": "b", "text": "two", "seq": 2 }),
        ),
        ("turn.completed", json!({ "status": "completed" })),
        ("turn.started", json!({ "isContinuation": true })),
        (
            "assistant.completed",
            json!({ "itemId": "c", "text": "three", "seq": 1 }),
        ),
    ] {
        let event = BridgeEvent {
            event: event.into(),
            session_id: Some("s-continued".into()),
            payload,
        };
        apply_bridge_event(event, &mut app, &mut proto, &client, &tx);
    }
    let order: Vec<_> = app.turns[0]
        .work_timeline
        .iter()
        .map(|entry| match entry {
            crate::state::app::WorkTimelineEntry::Assistant { item_id, .. } => item_id.as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(order, ["a", "b", "c"]);
}

#[test]
fn steer_events_update_chat_timeline_requeue_on_cancel_and_clear_continuation_error() {
    let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
    app.session_id = "s-steer".into();
    app.is_running = true;
    let mut turn = TurnState::new("t-1".into(), "Initial question".into());
    turn.error = Some("Provider turn failed.".into());
    turn.completed = true;
    app.turns.push(turn);

    let mut proto = TerminalProto::new(None, false);
    let (tx, _rx) = mpsc::unbounded_channel();
    let client = BridgeClient::new(PathBuf::from("/tmp/eixo_test_steer.sock"));

    // Continuation turn clears stale error on the active turn.
    apply_bridge_event(
        BridgeEvent {
            event: "turn.started".into(),
            session_id: Some("s-steer".into()),
            payload: json!({ "isContinuation": true }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(app.turns[0].error.is_none());
    assert!(!app.turns[0].completed);
    assert_eq!(app.turns[0].status, "running");

    // Record an optimistic steer and walk through pending -> completed.
    app.turns[0].record_steer(
        "steer:1".into(),
        "It should appear on the chat".into(),
        Vec::new(),
        "sending",
    );
    app.active_steers.push((
        "steer:1".into(),
        QueuedPrompt {
            text: "It should appear on the chat".into(),
            raw_text: "It should appear on the chat".into(),
            pasted_blocks: Vec::new(),
            attachments: Vec::new(),
        },
    ));
    apply_bridge_event(
        BridgeEvent {
            event: "steer.updated".into(),
            session_id: Some("s-steer".into()),
            payload: json!({ "messageId": "steer:1", "status": "pending" }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(matches!(
        app.turns[0].work_timeline.last(),
        Some(crate::state::app::WorkTimelineEntry::Steer { status, .. }) if status == "pending"
    ));

    apply_bridge_event(
        BridgeEvent {
            event: "steer.updated".into(),
            session_id: Some("s-steer".into()),
            payload: json!({ "messageId": "steer:1", "status": "completed" }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(matches!(
        app.turns[0].work_timeline.last(),
        Some(crate::state::app::WorkTimelineEntry::Steer { status, .. }) if status == "completed"
    ));
    assert!(app.active_steers.is_empty());

    // Second steer cancelled unread while running -> removed from turn and re-queued!
    app.turns[0].record_steer(
        "steer:2".into(),
        "Unread steer".into(),
        Vec::new(),
        "pending",
    );
    app.active_steers.push((
        "steer:2".into(),
        QueuedPrompt {
            text: "Unread steer".into(),
            raw_text: "Unread steer".into(),
            pasted_blocks: Vec::new(),
            attachments: Vec::new(),
        },
    ));
    apply_bridge_event(
        BridgeEvent {
            event: "steer.updated".into(),
            session_id: Some("s-steer".into()),
            payload: json!({ "messageId": "steer:2", "status": "cancelled" }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert_eq!(app.turns[0].steer_messages().len(), 1);
    assert_eq!(app.queued_prompts.len(), 1);
    assert_eq!(app.queued_prompts[0].text, "Unread steer");

    // Handoff and markdown export include delivered steers.
    let handoff = build_transcript_handoff(&app.turns, 2_000).unwrap();
    assert!(handoff.contains("User (steer): It should appear on the chat"));
    let md = format_conversation_markdown(&app, &app.turns);
    assert!(md.contains("### User (steer)"));
    assert!(md.contains("It should appear on the chat"));
}

#[test]
fn a_handoff_tells_what_was_done_in_order() {
    let tool = |id: &str, command: &str, exit_code, output: &str| ToolItemState {
        id: id.into(),
        status: "completed".into(),
        label: "Shell".into(),
        command: Some(command.into()),
        exit_code: Some(exit_code),
        expanded_output: Some(output.into()),
        ..Default::default()
    };
    let mut turn = TurnState::new("t-1".into(), "Fix the build".into());
    let work = |turn: &mut TurnState, tool: ToolItemState| {
        turn.record_tool_in_timeline(&tool.id, None);
        turn.tools.push(tool);
    };
    turn.append_assistant_delta("a-1", "I look first.");
    turn.work_timeline
        .push(crate::state::app::WorkTimelineEntry::Thought {
            id: "th-1".into(),
            text: "a secret thought".into(),
            summary: String::new(),
            completed: true,
            seq: None,
        });
    let long = format!("start{}end", "x".repeat(300));
    work(&mut turn, tool("x-1", "make", 2, &long));
    turn.record_steer(
        "steer:1".into(),
        "only the tests".into(),
        vec![],
        "completed",
    );
    work(&mut turn, tool("x-2", "make test", 0, "ok"));
    turn.append_assistant_delta("a-2", "Done.");
    turn.proposed_plan = Some("1. ship it".into());
    turn.status = "interrupted".into();

    let text = build_transcript_handoff(std::slice::from_ref(&turn), 90).unwrap();
    let order = [
        "## Turn 1",
        "User: Fix the build",
        "Assistant: I look first.",
        "Tool: make → exit code 2",
        "start",
        "[… 218 characters left out …]",
        "end\n</output>",
        "User (steer): only the tests",
        "Tool: make test\n<output>\nok\n</output>",
        "Assistant: Done.",
        "Plan: 1. ship it",
        "the user stopped this turn",
    ];
    let mut rest = text.as_str();
    for part in order {
        let at = rest.find(part);
        rest = &rest[at.unwrap_or_else(|| panic!("{part:?} is not next in\n{text}"))..];
    }
    assert!(!text.contains("secret thought"));

    let text = build_transcript_handoff(&[turn], 0).unwrap();
    assert!(text.contains("make → exit code 2") && !text.contains("<output>"));
    assert_eq!(build_transcript_handoff(&[], 90), None);
}

#[test]
fn bridge_seq_orders_coalesced_assistant_messages_and_steers_chronologically() {
    let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
    app.session_id = "s-seq".into();
    app.is_running = true;
    app.turns
        .push(TurnState::new("t-1".into(), "Run verification".into()));
    let mut proto = TerminalProto::new(None, false);
    let client = BridgeClient::new(PathBuf::from("/tmp/eixo_test_seq.sock"));
    let (tx, _rx) = mpsc::unbounded_channel();

    // Tool 1 arrives with seq 1
    apply_bridge_event(
        BridgeEvent {
            event: "tool.updated".into(),
            session_id: Some("s-seq".into()),
            payload: json!({
                "seq": 1,
                "summary": {
                    "id": "tool-1",
                    "itemType": "command_execution",
                    "status": "completed",
                    "label": "cargo test",
                    "actionKind": "command",
                    "command": "cargo test"
                }
            }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );

    // User steers optimistically before coalesced interim message (seq 2) flushes
    app.turns[0].record_steer(
        "steer:1".into(),
        "Also verify reboot".into(),
        Vec::new(),
        "sending",
    );

    // Tool 2 arrives with seq 4 before coalesced interim message (seq 2) or steer ack (seq 3)
    apply_bridge_event(
        BridgeEvent {
            event: "tool.updated".into(),
            session_id: Some("s-seq".into()),
            payload: json!({
                "seq": 4,
                "summary": {
                    "id": "tool-2",
                    "itemType": "command_execution",
                    "status": "completed",
                    "label": "bash verify.sh",
                    "actionKind": "command",
                    "command": "bash verify.sh"
                }
            }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );

    // Coalesced interim assistant message arrives with seq 2
    apply_bridge_event(
        BridgeEvent {
            event: "assistant.completed".into(),
            session_id: Some("s-seq".into()),
            payload: json!({
                "itemId": "a-1",
                "text": "cargo test passed (138/138).",
                "seq": 2
            }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );

    // Bridge confirms steer with seq 3 -> repositions steer between a-1 (2) and tool-2 (4)
    apply_bridge_event(
        BridgeEvent {
            event: "steer.updated".into(),
            session_id: Some("s-seq".into()),
            payload: json!({
                "messageId": "steer:1",
                "status": "completed",
                "seq": 3
            }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );

    let kinds: Vec<&str> = app.turns[0]
        .work_timeline
        .iter()
        .map(|e| match e {
            crate::state::app::WorkTimelineEntry::Tool { tool_id, .. } => tool_id.as_str(),
            crate::state::app::WorkTimelineEntry::Assistant { item_id, .. } => item_id.as_str(),
            crate::state::app::WorkTimelineEntry::Steer { id, .. } => id.as_str(),
            crate::state::app::WorkTimelineEntry::Thought { id, .. } => id.as_str(),
        })
        .collect();
    assert_eq!(kinds, vec!["tool-1", "a-1", "steer:1", "tool-2"]);
    assert_eq!(app.turns[0].batch_tools(0, true).len(), 1);
    assert_eq!(app.turns[0].batch_tools(0, true)[0].id, "tool-1");
    assert_eq!(app.turns[0].batch_tools(1, true).len(), 1);
    assert_eq!(app.turns[0].batch_tools(1, true)[0].id, "tool-2");
}

#[test]
fn subagent_osc_state_maps_idle_and_completed_cleanly() {
    assert_eq!(subagent_osc_state("idle", true), OscState::Done);
    assert_eq!(subagent_osc_state("idle", false), OscState::Clear);
    assert_eq!(subagent_osc_state("completed", true), OscState::Done);
    assert_eq!(subagent_osc_state("completed", false), OscState::Clear);
    assert_eq!(subagent_osc_state("failed", true), OscState::Error);
    assert_eq!(subagent_osc_state("failed", false), OscState::Error);
    assert_eq!(subagent_osc_state("cancelled", true), OscState::Clear);
    assert_eq!(subagent_osc_state("interrupted", false), OscState::Clear);
    assert_eq!(subagent_osc_state("running", true), OscState::Working);
    assert_eq!(subagent_osc_state("pending", false), OscState::Working);
}

#[test]
fn turn_recovery_events_and_settings_wire_cleanly() {
    let mut app = AppState::new("/repo".into(), "cursor".into(), "cursor".into());
    app.session_id = "s-rec".into();
    app.conn_status = "Error".into();
    let mut turn = TurnState::new("t-1".into(), "Fix the build".into());
    turn.completed = true;
    turn.status = "failed".into();
    turn.error = Some("fetch failed: ECONNRESET".into());
    app.turns.push(turn);

    let mut proto = TerminalProto::new(None, false);
    let (tx, _rx) = mpsc::unbounded_channel();
    let client = BridgeClient::new(PathBuf::from("/tmp/eixo_test_rec.sock"));

    let retry_at_ms = (now_ms() as u64) + 5_000;
    apply_bridge_event(
        BridgeEvent {
            event: "turn.recovery_scheduled".into(),
            session_id: Some("s-rec".into()),
            payload: json!({
                "kind": "transient_network",
                "reason": "transient_network",
                "attempt": 1,
                "maxAttempts": 3,
                "retryAtMs": retry_at_ms,
                "resetAt": null,
                "message": "fetch failed: ECONNRESET"
            }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(app.pending_recovery.is_some());
    assert_eq!(app.effective_activity(), ActivityState::Waiting);

    // Resuming via continuation clears recovery & reopens turn in-place without adding a new turn.
    apply_bridge_event(
        BridgeEvent {
            event: "turn.started".into(),
            session_id: Some("s-rec".into()),
            payload: json!({
                "isContinuation": true,
                "isResume": true,
                "summary": "Auto-retrying turn (1/3)..."
            }),
        },
        &mut app,
        &mut proto,
        &client,
        &tx,
    );
    assert!(app.pending_recovery.is_none());
    assert!(app.is_running);
    assert_eq!(app.turns.len(), 1);
    assert!(!app.turns[0].completed);
    assert!(app.turns[0].error.is_none());

    // Settings CLI updates recovery toggles and clamps retries.
    handle_settings_command("auto_resume_on_error false", &mut app, &client);
    assert!(!app.settings.auto_resume_on_error);
    handle_settings_command("auto_resume_max_retries 999", &mut app, &client);
    assert_eq!(
        app.settings.auto_resume_max_retries,
        crate::state::settings::MAX_AUTO_RESUME_MAX_RETRIES
    );
    handle_settings_command("auto_resume_on_usage_limit false", &mut app, &client);
    assert!(!app.settings.auto_resume_on_usage_limit);
}

#[test]
fn exit_resume_hint_formats_command_and_optional_socket() {
    assert_eq!(format_exit_resume_hint("", None), None);
    assert_eq!(format_exit_resume_hint("   ", None), None);
    assert_eq!(
        format_exit_resume_hint("s-c4651460", None).as_deref(),
        Some("To resume this session, run: eixo --resume s-c4651460")
    );
    assert_eq!(
        format_exit_resume_hint("s-c4651460", Some("/tmp/my sock.sock")).as_deref(),
        Some("To resume this session, run: eixo --resume s-c4651460 --socket '/tmp/my sock.sock'")
    );
}

#[test]
fn herdr_resume_argv_uses_launch_flags_until_turns_exist_then_resume_id() {
    let mut app = AppState::new("/tmp/proj".into(), "claudeAgent".into(), "claude".into());
    app.session_id = "s-live1234".into();
    app.model = "claude-opus-4-6".into();
    app.effort = Some("high".into());
    app.speed = Some("fast".into());
    app.interaction_mode = "plan".into();
    app.runtime_mode = "approval-required".into();

    // At 0 turns (not yet persisted to index.json), register launch flags so a reboot
    // restores the exact harness/model/modes instead of failing a missing --resume lookup.
    assert_eq!(
        build_herdr_resume_argv("/usr/local/bin/eixo", &app),
        vec![
            "/usr/local/bin/eixo",
            "--claude",
            "-m",
            "claude-opus-4-6",
            "--high",
            "--fast",
            "--plan",
            "--ask",
        ]
    );

    // ACP harness carries its agent id at 0 turns.
    app.driver = "acpRegistry".into();
    app.acp_agent_id = Some("goose".into());
    app.model = "default".into();
    app.effort = None;
    app.speed = None;
    app.interaction_mode = "default".into();
    app.runtime_mode = "full-access".into();
    assert_eq!(
        build_herdr_resume_argv("/usr/local/bin/eixo", &app),
        vec!["/usr/local/bin/eixo", "--acp", "goose", "--bypass"]
    );

    // Once a turn exists, switch OSC 7577 to `--resume <session_id>`.
    app.turns.push(TurnState::new("t-1".into(), "hello".into()));
    assert_eq!(
        build_herdr_resume_argv("/usr/local/bin/eixo", &app),
        vec!["/usr/local/bin/eixo", "--resume", "s-live1234"]
    );

    // Custom --socket is preserved in both modes.
    app.cli_socket = Some("/tmp/custom.sock".into());
    assert_eq!(
        build_herdr_resume_argv("/usr/local/bin/eixo", &app),
        vec![
            "/usr/local/bin/eixo",
            "--resume",
            "s-live1234",
            "--socket",
            "/tmp/custom.sock",
        ]
    );

    // Windowed sessions with hidden earlier turns also keep `--resume <session_id>`.
    app.turns.clear();
    app.hidden_earlier_turns = 5;
    assert_eq!(
        build_herdr_resume_argv("/usr/local/bin/eixo", &app),
        vec![
            "/usr/local/bin/eixo",
            "--resume",
            "s-live1234",
            "--socket",
            "/tmp/custom.sock",
        ]
    );
}

#[test]
fn a_shown_picture_outlives_its_slot_in_the_media_folder() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.session_id = "s-media-original".into();
    let turn = TurnState::new("t-1".into(), "show it".into());
    app.turns.push(turn);
    let picture =
        |name: &str| format!("{}/assets/harness-icons/{name}", env!("CARGO_MANIFEST_DIR"));
    let original = picture("antigravity.png");
    let slot_file = crate::ui::kitty_media::native_media_slot_path(77);
    let put_slot = |source: &str| {
        let slot = json!({ "slot_id": 77, "kind": "image", "png": source, "source": source });
        std::fs::create_dir_all(slot_file.parent().unwrap()).unwrap();
        std::fs::write(&slot_file, slot.to_string()).unwrap();
    };
    put_slot(&original);
    apply_bridge_event(
        BridgeEvent {
            event: "assistant.completed".into(),
            session_id: Some(app.session_id.clone()),
            payload: json!({ "itemId": "a-1", "text": "Here:\n\n⟦media:77⟧\n" }),
        },
        &mut app,
        &mut TerminalProto::new(None, false),
        &BridgeClient::new(PathBuf::from("/tmp/eixo_test_media.sock")),
        &mpsc::unbounded_channel().0,
    );
    let meta = SessionIndexEntry {
        session_id: app.session_id.clone(),
        unlisted: true,
        ..Default::default()
    };
    history::save_turns_preserving_hidden(&meta, &app.turns, 0).unwrap();
    app.turns = history::load_hidden_prefix(&app.session_id, 1);

    // First the folder was emptied, then another picture got the same number.
    std::fs::remove_file(&slot_file).unwrap();
    for _ in 0..2 {
        let mut kitty = KittyMediaManager::new(true);
        crate::ui::timeline::clear_turn_render_cache();
        let (_, _, hits, media) = crate::ui::timeline::build_timeline_lines(&app, 100, &mut kitty);
        assert_eq!(media.len(), 1);
        assert!(hits
            .iter()
            .any(|(_, _, hit)| *hit == TimelineHit::OpenAttachment(original.clone())));
        put_slot(&picture("codex-dark.png"));
    }
}

#[test]
fn model_picker_hides_default_and_highlights_actual_model() {
    use crate::bridge::protocol::ModelInfo;

    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.session_state = SessionState::Live;
    app.model = "default".into();
    app.model_name = Some("[Default]".into());
    app.models = vec![
        ModelInfo {
            slug: "default".into(),
            name: "[Default]".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![],
        },
        ModelInfo {
            slug: "gpt-6-sol".into(),
            name: "GPT-6 Sol".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![],
        },
        ModelInfo {
            slug: "gpt-6-luna".into(),
            name: "GPT-6 Luna".into(),
            short_name: None,
            is_default: true,
            option_descriptors: vec![],
        },
    ];

    let rows = model_picker_rows(&app);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.slug() != "default"));

    // No saved default -> highlights catalog's is_default actual model.
    open_model_picker(&mut app);
    assert_eq!(
        selected_picker_model_slug(&app).as_deref(),
        Some("gpt-6-luna")
    );

    // Saved default -> highlights that actual model instead.
    app.settings.set_default_model(
        "codex",
        None,
        HarnessDefaultModel {
            model: "gpt-6-sol".into(),
            effort: None,
            speed: None,
        },
    );
    open_model_picker(&mut app);
    assert_eq!(
        selected_picker_model_slug(&app).as_deref(),
        Some("gpt-6-sol")
    );

    // Team picker model choices never include a synthetic "Default model" row.
    let choices = team_model_choices(&app, TeamRole::Executor, "");
    assert_eq!(choices.len(), 2);
    assert!(choices.iter().all(|c| c.slug.is_some()));
    assert!(choices
        .iter()
        .all(|c| !c.name.to_ascii_lowercase().contains("default")));

    // Team executor label resolves to concrete model name, never "default model".
    let label = crate::ui::overlays::team_executor_label(&app, None);
    assert_eq!(label, "Same harness · GPT-6 Sol");
    let codex_exec = TeamExecutor {
        driver: "codex".into(),
        model: None,
        effort: None,
    };
    let exec_label = crate::ui::overlays::team_executor_label(&app, Some(&codex_exec));
    assert!(!exec_label.to_ascii_lowercase().contains("default"));
    assert!(exec_label.contains("GPT-6 Sol"), "{exec_label}");
}

#[test]
fn last_config_restore_overrides_fallback_and_explicit_harness() {
    let saved = LastConfig {
        driver: "codex".into(),
        acp_agent_id: None,
        model: Some("gpt-6-luna".into()),
        effort: Some("high".into()),
        speed: Some("fast".into()),
        team_on: true,
    };
    let settings = Settings::default();
    let empty_opts = CliOptions::default();

    // Bare launch restores last-used driver, model, effort, speed, and team_on.
    let (driver, acp, active_last) = resolve_startup_config(
        &empty_opts,
        None,
        false,
        None,
        Some(&saved),
        |_| true,
        || "claudeAgent".into(),
    );
    assert_eq!(driver, "codex");
    assert_eq!(acp, None);
    assert_eq!(active_last, Some(&saved));
    let (m, e, s) = resolve_startup_model_selection_with_last(
        &empty_opts,
        None,
        &settings,
        &driver,
        active_last,
    );
    assert_eq!(m.as_deref(), Some("gpt-6-luna"));
    assert_eq!(e.as_deref(), Some("high"));
    assert_eq!(s.as_deref(), Some("fast"));

    // CLI --effort / --speed override only those traits while preserving last model.
    let trait_opts = CliOptions {
        effort: Some("low".into()),
        speed: Some("ultrafast".into()),
        ..CliOptions::default()
    };
    let (m, e, s) = resolve_startup_model_selection_with_last(
        &trait_opts,
        None,
        &settings,
        &driver,
        active_last,
    );
    assert_eq!(m.as_deref(), Some("gpt-6-luna"));
    assert_eq!(e.as_deref(), Some("low"));
    assert_eq!(s.as_deref(), Some("ultrafast"));

    // CLI --model overrides saved model and does not leak saved effort or speed.
    let model_opts = CliOptions {
        model: Some("gpt-6-sol".into()),
        ..CliOptions::default()
    };
    let (m, e, s) = resolve_startup_model_selection_with_last(
        &model_opts,
        None,
        &settings,
        &driver,
        active_last,
    );
    assert_eq!(m.as_deref(), Some("gpt-6-sol"));
    assert_eq!(e, None);
    assert_eq!(s, None);

    // Unavailable saved harness falls back cleanly to first available harness.
    let (driver, _, active_last) = resolve_startup_config(
        &empty_opts,
        None,
        false,
        None,
        Some(&saved),
        |_| false,
        || "claudeAgent".into(),
    );
    assert_eq!(driver, "claudeAgent");
    assert_eq!(active_last, None);

    // Explicit harness does NOT restore last_config.
    let explicit = CliOptions {
        harness: Some("antigravity".into()),
        ..CliOptions::default()
    };
    let (driver, _, active_last) = resolve_startup_config(
        &explicit,
        None,
        false,
        None,
        Some(&saved),
        |_| true,
        || "claudeAgent".into(),
    );
    assert_eq!(driver, "antigravity");
    assert_eq!(active_last, None);

    // --continue, --resume, --view, and hot-reload do NOT restore last_config.
    for opts in [
        CliOptions {
            continue_last: true,
            ..CliOptions::default()
        },
        CliOptions {
            resume_id: Some(None),
            ..CliOptions::default()
        },
        CliOptions {
            view: Some("s-1".into()),
            ..CliOptions::default()
        },
    ] {
        let (_, _, active_last) = resolve_startup_config(
            &opts,
            None,
            false,
            None,
            Some(&saved),
            |_| true,
            || "claudeAgent".into(),
        );
        assert_eq!(active_last, None);
    }
    let (driver, _, active_last) = resolve_startup_config(
        &empty_opts,
        None,
        true,
        Some("claudeAgent"),
        Some(&saved),
        |_| true,
        || "antigravity".into(),
    );
    assert_eq!(driver, "claudeAgent");
    assert_eq!(active_last, None);

    // Driver availability checks ACP agent id and installed programs.
    let acp_saved = LastConfig {
        driver: "acpRegistry".into(),
        acp_agent_id: Some("goose".into()),
        ..Default::default()
    };
    assert!(last_config_driver_available(&acp_saved, |_| false, false));
    let acp_no_agent = LastConfig {
        driver: "acpRegistry".into(),
        acp_agent_id: None,
        ..Default::default()
    };
    assert!(!last_config_driver_available(&acp_no_agent, |_| true, true));
    let unknown = LastConfig {
        driver: "nonexistent".into(),
        ..Default::default()
    };
    assert!(!last_config_driver_available(&unknown, |_| true, true));
}
