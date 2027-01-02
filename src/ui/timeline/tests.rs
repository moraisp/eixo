use super::*;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

#[test]
fn prewrapping_keeps_prompt_and_media_anchor_rows_exact() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    let mut t1 = TurnState::new("wrap-t1".into(), "hello".into());
    t1.set_assistant_final("a1", &"word ".repeat(30));
    t1.completed = true;
    let t2 = TurnState::new("wrap-t2".into(), "second".into());
    app.turns.push(t1);
    app.turns.push(t2);
    let mut kitty = KittyMediaManager::new(false);
    let (lines, prompts, _, _) = build_timeline_lines(&app, 20, &mut kitty);
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0], 0);
    // Wrapped reply at width 20 MUST push turn 2 past line 6.
    assert!(
        prompts[1] > 6,
        "expected wrapped prompt row > 6, got {}",
        prompts[1]
    );
    assert!(lines.len() > prompts[1]);
}

#[test]
fn wrap_line_prefers_word_boundaries() {
    let line = Line::from("Open the six-second orbital animation");
    let wrapped = wrap_line(line, 24);
    let texts: Vec<String> = wrapped
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(texts.len() >= 2);
    assert!(
        texts.iter().any(|t| t.contains("orbital")),
        "word 'orbital' was split: {texts:?}"
    );
    for t in &texts {
        assert!(t.width() <= 24, "wrapped line exceeded 24: {t:?}");
    }
}

#[test]
fn long_user_prompt_folds_with_toggle_and_attachments_emit_open_hits() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    let long_prompt = (1..=12)
        .map(|i| format!("Prompt line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut t = TurnState::new("fold-p".into(), long_prompt);
    t.attachments.push(crate::state::app::Attachment {
        id: "att-1".into(),
        kind: AttachmentKind::File,
        name: "spec.pdf".into(),
        mime_type: "application/pdf".into(),
        size_bytes: 2048,
        stored_path: "/tmp/spec.pdf".into(),
        is_pasted_text: false,
        dimensions: None,
        line_count: None,
    });
    app.turns.push(t);

    let mut kitty = KittyMediaManager::new(false);
    let (collapsed_lines, _, collapsed_hits, _) = build_timeline_lines(&app, 60, &mut kitty);
    let collapsed_txt: String = collapsed_lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(collapsed_txt.contains("Prompt line 5"));
    assert!(!collapsed_txt.contains("Prompt line 12"));
    assert!(collapsed_txt.contains("Show full message (+7 lines)"));
    assert!(collapsed_hits
        .iter()
        .any(|(_, _, h)| *h == TimelineHit::UserPromptToggle(0)));
    assert!(collapsed_hits
        .iter()
        .any(|(_, _, h)| *h == TimelineHit::OpenAttachment("/tmp/spec.pdf".into())));

    app.turns[0].user_prompt_expanded = true;
    let (expanded_lines, _, expanded_hits, _) = build_timeline_lines(&app, 60, &mut kitty);
    let expanded_txt: String = expanded_lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(expanded_txt.contains("Prompt line 12"));
    assert!(expanded_txt.contains("Show less"));
    assert!(expanded_hits
        .iter()
        .any(|(_, _, h)| *h == TimelineHit::UserPromptToggle(0)));
}

#[test]
fn timeline_selection_handles_unicode_multiline_and_word_ranges() {
    let plain = TimelinePlainLines {
        total_lines: 3,
        start_row: 0,
        lines: ["Hello 世界 world", "", "third_line here"]
            .map(String::from)
            .to_vec(),
    };
    // "世界" occupies display cols 6..10 in "Hello 世界 world".
    let mid = plain.extract_selection(((0, 6), (0, 10)));
    assert_eq!(mid, "世界");
    // Multi-line reversed selection normalizes cleanly.
    let multi = plain.extract_selection(((2, 5), (0, 11)));
    assert_eq!(multi, "world\n\nthird");
    assert_eq!(word_range_at_col("alpha foo_bar beta", 7), Some((6, 13)));

    let sel_style = Style::default()
        .bg(ratatui::style::Color::Blue)
        .fg(ratatui::style::Color::White);
    let styled = apply_selection_to_line(Line::from("Hello 世界!"), 6, 10, sel_style);
    assert_eq!(line_plain_text(&styled), "Hello 世界!");
    assert!(styled
        .spans
        .iter()
        .any(|s| s.content == "世界" && s.style.bg == Some(ratatui::style::Color::Blue)));
    let empty = apply_selection_to_line(Line::from(""), 0, usize::MAX, sel_style);
    assert_eq!(line_plain_text(&empty), " ");
    assert_eq!(empty.spans[0].style.bg, Some(ratatui::style::Color::Blue));
}

#[test]
fn live_collapsing_work_log_shows_last_5_and_folds_earlier_steps_on_top() {
    let mk_tool = |id: &str, kind: &str, status: &str, label: &str| ToolItemState {
        id: id.into(),
        item_type: "dynamic_tool".into(),
        status: status.into(),
        label: label.into(),
        action_kind: kind.into(),
        file_path: (kind == "read" || kind == "edit").then(|| format!("/repo/src/{label}")),
        command: (kind == "command").then(|| label.into()),
        exit_code: (status == "failed").then_some(1),
        viewed_image_path: None,
        viewed_image_size: None,
        has_detail: false,
        detail_preview: None,
        expanded_input: None,
        expanded_output: None,
        expanded_diff: None,
        live_output: if status == "running" {
            (1..=10)
                .map(|i| format!("line {i}"))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            String::new()
        },
        live_running: status == "running",
        truncated: false,
    };

    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.settings.compact_thoughts = true;
    let mut t = TurnState::new("live-1".into(), "do work".into());
    // 8 chronological items in compact mode:
    // [r1, t1(a.rs), t2(b.rs failed), r2, t3(c.rs), t4(d.rs), t5(e.rs failed), t6(cargo test running)]
    // Earlier 3 ([r1, t1, t2]) fold into the top header; last 5 ([r2, t3, t4, t5, t6]) stay visible.
    t.record_reasoning(
        "r1",
        "",
        Some("First thinking step\nMore details"),
        "",
        true,
        Some(1),
    );
    t.tools.push(mk_tool("t1", "read", "completed", "a.rs"));
    t.record_tool_in_timeline("t1", Some(2));
    t.tools.push(mk_tool("t2", "edit", "failed", "b.rs"));
    t.record_tool_in_timeline("t2", Some(3));
    t.record_reasoning(
        "r2",
        "",
        Some("Second thinking step\nExtra line"),
        "",
        true,
        Some(4),
    );
    t.tools.push(mk_tool("t3", "read", "completed", "c.rs"));
    t.record_tool_in_timeline("t3", Some(5));
    t.tools.push(mk_tool("t4", "read", "completed", "d.rs"));
    t.record_tool_in_timeline("t4", Some(6));
    t.tools.push(mk_tool("t5", "edit", "failed", "e.rs"));
    t.record_tool_in_timeline("t5", Some(7));
    t.tools
        .push(mk_tool("t6", "command", "running", "cargo test"));
    t.record_tool_in_timeline("t6", Some(8));
    app.turns.push(t);

    let mut kitty = KittyMediaManager::new(false);
    let (lines, _, hits, _) = build_timeline_lines(&app, 90, &mut kitty);
    let txt: String = lines
        .iter()
        .map(line_plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        txt.contains("… 3 earlier steps"),
        "missing earlier steps header: {txt}"
    );
    assert!(txt.contains("Read 1"), "missing hidden Read count: {txt}");
    assert!(
        txt.contains("Edited 1"),
        "missing hidden Edited count: {txt}"
    );
    assert!(
        txt.contains("1 thought"),
        "missing hidden thought count: {txt}"
    );
    assert!(
        txt.contains("1 failed"),
        "missing hidden failed count: {txt}"
    );
    assert!(
        txt.contains("(click to expand)"),
        "missing click-to-expand hint: {txt}"
    );
    assert!(
        !txt.contains("First thinking step"),
        "earlier thought r1 should be folded: {txt}"
    );
    assert!(
        !txt.contains("a.rs"),
        "earlier tool a.rs should be folded: {txt}"
    );
    assert!(
        !txt.contains("b.rs"),
        "earlier failed tool b.rs should be folded into header: {txt}"
    );
    // Last 5 stay visible (including compacted 1-line thought r2).
    assert!(
        txt.contains("Thought: Second thinking step"),
        "thought r2 in last 5 should render compactly: {txt}"
    );
    assert!(
        !txt.contains("Extra line"),
        "compacted thought should stay single-line when folded: {txt}"
    );
    assert!(
        txt.contains("c.rs") && txt.contains("d.rs"),
        "completed tools in last 5 must stay visible: {txt}"
    );
    assert!(
        txt.contains("e.rs"),
        "failed tool in last 5 must stay visible: {txt}"
    );
    assert!(
        txt.contains("Running cargo test"),
        "running tool must stay visible: {txt}"
    );
    assert!(
        txt.contains("line 10"),
        "tail line of live output missing: {txt}"
    );
    assert!(
        !txt.contains("line 1\n"),
        "live output should be capped to 6 tail lines: {txt}"
    );
    assert!(hits.iter().any(|(_, _, h)| *h == TimelineHit::ToolGroup(0)));
    assert!(hits.iter().any(|(_, _, h)| *h == TimelineHit::Thought(0)));
    assert!(hits
        .iter()
        .any(|(_, _, h)| matches!(h, TimelineHit::Tool { tool_id, .. } if tool_id == "t6")));

    // Explicit expand shows the full tree with ├─/└─ connectors including earlier thoughts + tools.
    app.turns[0].expanded_override = Some(true);
    let (exp_lines, _, _, _) = build_timeline_lines(&app, 90, &mut kitty);
    let exp_txt: String = exp_lines
        .iter()
        .map(line_plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        exp_txt.contains("Working · "),
        "expected expanded Working header: {exp_txt}"
    );
    assert!(
        exp_txt.contains("First thinking step"),
        "expanded work group should include r1: {exp_txt}"
    );
    assert!(
        exp_txt.contains("Extra line"),
        "expanded work group should show full multi-line thought: {exp_txt}"
    );
    assert!(
        exp_txt.contains("a.rs") && exp_txt.contains("b.rs"),
        "missing expanded earlier children: {exp_txt}"
    );
    assert!(
        exp_txt.contains("├─") && exp_txt.contains("└─"),
        "missing tree rails: {exp_txt}"
    );
}

#[test]
fn compact_tool_group_shows_last_5_interleaved_and_expands_chronologically() {
    let mk_tool = |id: &str, kind: &str, label: &str| ToolItemState {
        id: id.into(),
        item_type: "dynamic_tool".into(),
        status: "completed".into(),
        label: label.into(),
        action_kind: kind.into(),
        file_path: Some(format!("/repo/src/{label}")),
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
    };

    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.settings.compact_thoughts = true;
    let mut t = TurnState::new("interleave-1".into(), "refactor status bar".into());
    // Simulate out-of-order delivery resolved cleanly via bridge `seq` numbers:
    // seq 1: thought r0, seq 2: tool t0, seq 3: thought r1, seq 4: tool t1,
    // seq 5: thought r2, seq 6: tool t2, seq 7: thought r3 (7 items total)
    t.tools.push(mk_tool("t1", "read", "timeline.rs"));
    t.record_tool_in_timeline("t1", Some(4));
    t.record_reasoning(
        "r0",
        "",
        Some("Initial scan"),
        "Initial scan",
        true,
        Some(1),
    );
    t.tools.push(mk_tool("t0", "read", "main.rs"));
    t.record_tool_in_timeline("t0", Some(2));
    t.record_reasoning(
        "r1",
        "",
        Some("Check timeline first"),
        "Check timeline first",
        true,
        Some(3),
    );
    t.record_reasoning(
        "r2",
        "",
        Some("Now inspect composer status bar"),
        "Now inspect composer status bar",
        true,
        Some(5),
    );
    t.tools.push(mk_tool("t2", "edit", "composer.rs"));
    t.record_tool_in_timeline("t2", Some(6));
    t.record_reasoning(
        "r3",
        "",
        Some("All edits complete"),
        "All edits complete",
        true,
        Some(7),
    );
    t.completed = true;
    t.set_assistant_final("a1", "Done!");
    app.turns.push(t);

    let mut kitty = KittyMediaManager::new(false);
    // Collapsed view: top header folds the first 2 items (r0, t0); last 5 (r1..r3) appear in order.
    let (col_lines, _, col_hits, _) = build_timeline_lines(&app, 96, &mut kitty);
    let col_txt: String = col_lines
        .iter()
        .map(line_plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        col_txt.contains("… 2 earlier steps"),
        "missing earlier steps header: {col_txt}"
    );
    assert!(
        col_txt.contains("(click to expand)"),
        "missing click-to-expand hint: {col_txt}"
    );
    assert!(
        col_txt.contains("Done!"),
        "missing assistant reply: {col_txt}"
    );
    assert!(
        !col_txt.contains("Initial scan"),
        "r0 should be folded: {col_txt}"
    );
    assert!(
        !col_txt.contains("main.rs"),
        "t0 should be folded: {col_txt}"
    );
    assert!(col_hits
        .iter()
        .any(|(_, _, h)| *h == TimelineHit::ToolGroup(0)));
    let c_r1 = col_txt
        .find("Check timeline first")
        .expect("missing r1 in last 5");
    let c_t1 = col_txt.find("timeline.rs").expect("missing t1 in last 5");
    let c_r2 = col_txt
        .find("Now inspect composer status bar")
        .expect("missing r2 in last 5");
    let c_t2 = col_txt.find("composer.rs").expect("missing t2 in last 5");
    let c_r3 = col_txt
        .find("All edits complete")
        .expect("missing r3 in last 5");
    assert!(
        c_r1 < c_t1 && c_t1 < c_r2 && c_r2 < c_t2 && c_t2 < c_r3,
        "expected last 5 chronological order r1 < t1 < r2 < t2 < r3, got:\n{col_txt}"
    );

    // Expanded view: all 7 items appear in exact chronological order.
    app.turns[0].expanded_override = Some(true);
    let (exp_lines, _, _, _) = build_timeline_lines(&app, 96, &mut kitty);
    let exp_txt: String = exp_lines
        .iter()
        .map(line_plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    let p_r0 = exp_txt.find("Initial scan").expect("missing r0");
    let p_t0 = exp_txt.find("main.rs").expect("missing t0");
    let p_r1 = exp_txt.find("Check timeline first").expect("missing r1");
    let p_t1 = exp_txt.find("timeline.rs").expect("missing t1");
    let p_r2 = exp_txt
        .find("Now inspect composer status bar")
        .expect("missing r2");
    let p_t2 = exp_txt.find("composer.rs").expect("missing t2");
    let p_r3 = exp_txt.find("All edits complete").expect("missing r3");
    assert!(
        p_r0 < p_t0 && p_t0 < p_r1 && p_r1 < p_t1 && p_t1 < p_r2 && p_r2 < p_t2 && p_t2 < p_r3,
        "expected full chronological order r0 < t0 < r1 < t1 < r2 < t2 < r3, got:\n{exp_txt}"
    );
}

#[test]
fn default_inline_thoughts_divide_batches_showing_last_5_and_folding_older() {
    let mk_tool = |id: &str, kind: &str, status: &str, label: &str| ToolItemState {
        id: id.into(),
        item_type: "dynamic_tool".into(),
        status: status.into(),
        label: label.into(),
        action_kind: kind.into(),
        file_path: Some(format!("/repo/src/{label}")),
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
    };

    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    assert!(
        !app.settings.compact_thoughts,
        "compact_thoughts must default to false"
    );

    let mut t = TurnState::new("inline-1".into(), "inspect and edit".into());
    // Chronological:
    // thought r1 -> batch 0 with 7 tools (f1..f7: 2 hidden, 5 visible)
    // -> thought r2 -> batch 1 with 2 tools (g1, g2: <=5, all visible, no fold header)
    // -> thought r3 -> reply
    t.record_reasoning("r1", "", Some("Inspect files first"), "", true, Some(1));
    for i in 1..=7 {
        let id = format!("t{i}");
        let label = format!("f{i}.rs");
        t.tools.push(mk_tool(&id, "read", "completed", &label));
        t.record_tool_in_timeline(&id, Some(1 + i as u64));
    }
    t.record_reasoning("r2", "", Some("Now edit composer"), "", true, Some(20));
    t.tools
        .push(mk_tool("g1", "edit", "completed", "composer.rs"));
    t.record_tool_in_timeline("g1", Some(21));
    t.tools
        .push(mk_tool("g2", "edit", "completed", "layout.rs"));
    t.record_tool_in_timeline("g2", Some(22));
    t.record_reasoning("r3", "", Some("All edits complete"), "", true, Some(30));
    t.completed = true;
    t.set_assistant_final("a1", "Done!");
    app.turns.push(t);

    let mut kitty = KittyMediaManager::new(false);
    let (lines, _, hits, _) = build_timeline_lines(&app, 96, &mut kitty);
    let txt: String = lines
        .iter()
        .map(line_plain_text)
        .collect::<Vec<_>>()
        .join("\n");

    // All three thoughts appear inline in chronological order with batches between them.
    let p_r1 = txt.find("Inspect files first").expect("missing inline r1");
    let p_b0 = txt
        .find("… 2 earlier steps")
        .expect("missing batch 0 fold header");
    let p_f3 = txt.find("f3.rs").expect("missing f3 in batch 0 last 5");
    let p_r2 = txt.find("Now edit composer").expect("missing inline r2");
    let p_g1 = txt.find("composer.rs").expect("missing g1 in batch 1");
    let p_r3 = txt.find("All edits complete").expect("missing inline r3");
    let p_reply = txt.find("Done!").expect("missing reply");
    assert!(
        p_r1 < p_b0 && p_b0 < p_f3 && p_f3 < p_r2 && p_r2 < p_g1 && p_g1 < p_r3 && p_r3 < p_reply,
        "expected chronological order r1 < batch0_fold < f3 < r2 < g1 < r3 < reply, got:\n{txt}"
    );
    // Batch 0 hides f1, f2 behind the top fold header and shows f3..f7.
    assert!(
        !txt.contains("f1.rs") && !txt.contains("f2.rs"),
        "older tools in batch 0 should fold: {txt}"
    );
    for i in 3..=7 {
        assert!(
            txt.contains(&format!("f{i}.rs")),
            "last 5 tool f{i}.rs should be visible: {txt}"
        );
    }
    assert!(
        txt.contains("(click to expand)"),
        "batch 0 header should show click-to-expand: {txt}"
    );
    // Batch 1 (2 tools <= 5) shows all its tools directly with no fold header.
    assert!(
        txt.contains("composer.rs") && txt.contains("layout.rs"),
        "small batch 1 tools should be visible: {txt}"
    );
    assert_eq!(
        txt.matches("earlier step").count(),
        1,
        "only batch 0 (>5) should have an earlier-steps header: {txt}"
    );
    assert!(hits.iter().any(|(_, _, h)| *h
        == TimelineHit::ToolBatch {
            turn_idx: 0,
            batch_idx: 0
        }));

    // Expanding batch 0 reveals f1.rs and f2.rs.
    app.turns[0].expanded_batches.insert(0, true);
    let (exp0_lines, _, _, _) = build_timeline_lines(&app, 96, &mut kitty);
    let exp0_txt: String = exp0_lines
        .iter()
        .map(line_plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        exp0_txt.contains("f1.rs") && exp0_txt.contains("f2.rs"),
        "batch 0 should expand all tools: {exp0_txt}"
    );
    assert!(
        exp0_txt.contains("Worked · Read 7"),
        "expanded batch 0 header should summarize all 7 tools: {exp0_txt}"
    );
    // Thoughts are not duplicated inside the expanded tool batch tree.
    assert_eq!(exp0_txt.matches("Inspect files first").count(), 1);
}

#[test]
fn inline_thoughts_handles_live_turn_and_thought_only_turn() {
    let mk_tool = |id: &str, kind: &str, status: &str, label: &str| ToolItemState {
        id: id.into(),
        item_type: "dynamic_tool".into(),
        status: status.into(),
        label: label.into(),
        action_kind: kind.into(),
        file_path: (kind == "read").then(|| format!("/repo/src/{label}")),
        command: (kind == "command").then(|| label.into()),
        exit_code: None,
        viewed_image_path: None,
        viewed_image_size: None,
        has_detail: false,
        detail_preview: None,
        expanded_input: None,
        expanded_output: None,
        expanded_diff: None,
        live_output: String::new(),
        live_running: status == "running",
        truncated: false,
    };

    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    let mut t0 = TurnState::new("thought-only".into(), "explain briefly".into());
    t0.record_reasoning("r0", "", Some("No tools needed here"), "", true, Some(1));
    t0.completed = true;
    t0.set_assistant_final("a0", "Here is the answer.");
    app.turns.push(t0);

    let mut t1 = TurnState::new("live-split".into(), "run checks".into());
    t1.record_reasoning("r1", "", Some("Reading file first"), "", true, Some(1));
    t1.tools.push(mk_tool("t1", "read", "completed", "lib.rs"));
    t1.record_tool_in_timeline("t1", Some(2));
    t1.record_reasoning("r2", "", Some("Running test suite"), "", true, Some(3));
    t1.tools
        .push(mk_tool("t2", "command", "running", "cargo test"));
    t1.record_tool_in_timeline("t2", Some(4));
    app.turns.push(t1);

    let mut kitty = KittyMediaManager::new(false);
    let (lines, _, _, _) = build_timeline_lines(&app, 96, &mut kitty);
    let txt: String = lines
        .iter()
        .map(line_plain_text)
        .collect::<Vec<_>>()
        .join("\n");

    // Thought-only turn renders its thought inline even when global_collapsed = true.
    assert!(
        txt.contains("No tools needed here"),
        "thought-only turn should show inline thought: {txt}"
    );
    // Earlier completed batch (1 tool <= 5) stays visible directly, and active running tool stays visible.
    assert!(
        txt.contains("lib.rs"),
        "completed tool within last 5 should stay visible: {txt}"
    );
    assert!(
        !txt.contains("earlier step"),
        "batches with <=5 tools should not emit a fold header: {txt}"
    );
    assert!(
        txt.contains("Running cargo test"),
        "active running tool must stay visible: {txt}"
    );
}

#[test]
fn user_and_assistant_messages_emit_clickable_message_hits_without_shadowing_toggles() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    let long_prompt = (1..=10)
        .map(|i| format!("User line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut t0 = TurnState::new("m0".into(), long_prompt);
    t0.set_assistant_final("a0", "Assistant reply line 1\n\nAssistant reply line 2");
    t0.completed = true;
    let mut t1 = TurnState::new("m1".into(), "Short follow-up".into());
    t1.set_assistant_final("a1", "Follow-up answer");
    t1.completed = true;
    app.turns.push(t0);
    app.turns.push(t1);

    let mut kitty = KittyMediaManager::new(false);
    let (lines, _, hits, _) = build_timeline_lines(&app, 80, &mut kitty);

    let row_of = |needle: &str| {
        lines
            .iter()
            .position(|l| line_plain_text(l).contains(needle))
            .unwrap_or_else(|| panic!("missing line containing {needle}"))
    };
    let hit_at = |row: usize, col: u16| {
        hits.iter()
            .find(|(ln, rng, _)| *ln == row && rng.is_none_or(|(s, e)| col >= s && col < e))
            .map(|(_, _, h)| h.clone())
    };

    assert_eq!(
        hit_at(row_of("User line 1"), 2),
        Some(TimelineHit::Message {
            turn_idx: 0,
            role: MessageRole::User,
        })
    );
    // Empty margin past the end of a short user message does NOT trigger MessageActions.
    assert_eq!(hit_at(row_of("Short follow-up"), 70), None);
    assert_eq!(
        hit_at(row_of("Show full message"), 4),
        Some(TimelineHit::UserPromptToggle(0))
    );
    // Assistant reply text does NOT trigger MessageActions.
    assert_eq!(hit_at(row_of("Assistant reply line 1"), 4), None);
    assert_eq!(
        hit_at(row_of("Short follow-up"), 2),
        Some(TimelineHit::Message {
            turn_idx: 1,
            role: MessageRole::User,
        })
    );
    assert_eq!(hit_at(row_of("Follow-up answer"), 4), None);
}

#[test]
fn clickable_links_work_in_assistant_and_user_messages_without_message_actions_takeover() {
    let mut app = AppState::new("/tmp/proj".into(), "antigravity".into(), "model".into());
    let mut t0 = TurnState::new("m0".into(), "Check https://example.com/docs please".into());
    t0.set_assistant_final(
        "a0",
        "Read [notes.md](file:///tmp/notes.md#L10) and https://rust-lang.org today.",
    );
    t0.completed = true;
    app.turns.push(t0);

    let mut kitty = KittyMediaManager::new(false);
    let (lines, _, hits, _) = build_timeline_lines(&app, 100, &mut kitty);

    let hit_at = |row: usize, col: u16| {
        hits.iter()
            .find(|(ln, rng, _)| *ln == row && rng.is_none_or(|(s, e)| col >= s && col < e))
            .map(|(_, _, h)| h.clone())
    };

    // User message: clicking the URL opens the link; clicking other text opens MessageActions.
    let user_row = lines
        .iter()
        .position(|l| line_plain_text(l).contains("https://example.com/docs"))
        .expect("user row");
    let user_text = line_plain_text(&lines[user_row]);
    let url_col = user_text.find("https://example.com/docs").unwrap() as u16;
    assert_eq!(
        hit_at(user_row, url_col + 2),
        Some(TimelineHit::OpenLink("https://example.com/docs".into()))
    );
    assert_eq!(
        hit_at(user_row, 3),
        Some(TimelineHit::Message {
            turn_idx: 0,
            role: MessageRole::User,
        })
    );

    // Assistant message: clicking markdown link or bare URL opens link; clicking prose does nothing.
    let asst_row = lines
        .iter()
        .position(|l| line_plain_text(l).contains("notes.md"))
        .expect("assistant row");
    let asst_text = line_plain_text(&lines[asst_row]);
    let md_col = asst_text.find("notes.md").unwrap() as u16;
    let bare_col = asst_text.find("https://rust-lang.org").unwrap() as u16;
    assert_eq!(
        hit_at(asst_row, md_col + 1),
        Some(TimelineHit::OpenLink("file:///tmp/notes.md#L10".into()))
    );
    assert_eq!(
        hit_at(asst_row, bare_col + 1),
        Some(TimelineHit::OpenLink("https://rust-lang.org".into()))
    );
    assert_eq!(hit_at(asst_row, 2), None);
}

#[test]
fn sticky_prompts_track_scroll_and_handoff_naturally_at_top_and_bottom() {
    // Turn 0 at lines 0..1, Turn 1 (2-line prompt) at 50..52, Turn 2 at 100..101, Turn 3 at 150..151.
    let ranges = vec![(0, 1), (50, 52), (100, 101), (150, 151)];
    let h = 20;

    // Not scrolled up (following tail): no sticky bars.
    assert_eq!(
        compute_sticky_prompts(&ranges, 110, h, false),
        StickyPrompts {
            top: None,
            bottom: None
        }
    );
    // Tiny viewport: suppressed.
    assert_eq!(
        compute_sticky_prompts(&ranges, 60, 3, true),
        StickyPrompts {
            top: None,
            bottom: None
        }
    );

    // Middle of Turn 2's reply (vp = [105, 125)): Turn 2 pinned at top, Turn 3 pinned at bottom.
    assert_eq!(
        compute_sticky_prompts(&ranges, 105, h, true),
        StickyPrompts {
            top: Some(2),
            bottom: Some(3)
        }
    );

    // Reach Turn 2 at row 0 (vp = [100, 120)): top sticky yields to natural Turn 2; Turn 3 stays bottom.
    assert_eq!(
        compute_sticky_prompts(&ranges, 100, h, true),
        StickyPrompts {
            top: None,
            bottom: Some(3)
        }
    );

    // One line higher (vp = [99, 119)): Natural Turn 2 moves to row 1, Turn 1 sticks at top.
    assert_eq!(
        compute_sticky_prompts(&ranges, 99, h, true),
        StickyPrompts {
            top: Some(1),
            bottom: Some(3)
        }
    );

    // Turn 2 approaching bottom row:
    // vp = [82, 102) -> last_vis = 101 (Turn 2 is at row 18), bottom still shows Turn 3.
    assert_eq!(
        compute_sticky_prompts(&ranges, 82, h, true),
        StickyPrompts {
            top: Some(1),
            bottom: Some(3)
        }
    );
    // vp = [81, 101) -> last_vis = 100 (Turn 2 sits naturally on row 19), bottom yields!
    assert_eq!(
        compute_sticky_prompts(&ranges, 81, h, true),
        StickyPrompts {
            top: Some(1),
            bottom: None
        }
    );
    // vp = [80, 100) -> last_vis = 99 (Turn 2 just left bottom), Turn 2 sticks at bottom!
    assert_eq!(
        compute_sticky_prompts(&ranges, 80, h, true),
        StickyPrompts {
            top: Some(1),
            bottom: Some(2)
        }
    );

    // Multi-line Turn 1 (50..52) leaving bottom: yields on BOTH lines 51 and 50, then sticks at 49.
    assert_eq!(
        compute_sticky_prompts(&ranges, 33, h, true), // last_vis = 52
        StickyPrompts {
            top: Some(0),
            bottom: Some(2)
        }
    );
    assert_eq!(
        compute_sticky_prompts(&ranges, 32, h, true), // last_vis = 51 (line 2 of Turn 1)
        StickyPrompts {
            top: Some(0),
            bottom: None
        }
    );
    assert_eq!(
        compute_sticky_prompts(&ranges, 31, h, true), // last_vis = 50 (line 1 of Turn 1)
        StickyPrompts {
            top: Some(0),
            bottom: None
        }
    );
    assert_eq!(
        compute_sticky_prompts(&ranges, 30, h, true), // last_vis = 49
        StickyPrompts {
            top: Some(0),
            bottom: Some(1)
        }
    );

    // Multi-line Turn 1 (50..52) reaching top: stays sticky at 51, yields naturally at 50.
    assert_eq!(
        compute_sticky_prompts(&ranges, 51, h, true),
        StickyPrompts {
            top: Some(1),
            bottom: Some(2)
        }
    );
    assert_eq!(
        compute_sticky_prompts(&ranges, 50, h, true),
        StickyPrompts {
            top: None,
            bottom: Some(2)
        }
    );

    // Very top of conversation (vp = [0, 20)): Turn 0 naturally at row 0, Turn 1 sticks at bottom.
    assert_eq!(
        compute_sticky_prompts(&ranges, 0, h, true),
        StickyPrompts {
            top: None,
            bottom: Some(1)
        }
    );

    // Past the last prompt (vp = [155, 175)): Turn 3 at top, no next prompt at bottom.
    assert_eq!(
        compute_sticky_prompts(&ranges, 155, h, true),
        StickyPrompts {
            top: Some(3),
            bottom: None
        }
    );
}

#[test]
fn render_timeline_draws_clickable_sticky_prompt_bars_when_scrolled_up() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    let mk_turn = |id: &str, prompt: &str, body_lines: usize| {
        let mut t = TurnState::new(id.into(), prompt.into());
        let body = (1..=body_lines)
            .map(|i| format!("{id} response paragraph {i}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        t.set_assistant_final(&format!("a-{id}"), &body);
        t.completed = true;
        t
    };
    app.turns.push(mk_turn("t0", "First prompt question", 10));
    app.turns
        .push(mk_turn("t1", "Second prompt\nwith second line", 10));
    app.turns.push(mk_turn("t2", "Third prompt question", 10));

    let mut kitty = KittyMediaManager::new(false);
    let area = Rect::new(0, 0, 60, 12);

    let render_once = |app: &mut AppState, kitty: &mut KittyMediaManager| {
        let backend = ratatui::backend::TestBackend::new(area.width, area.height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut out_prompts = Vec::new();
        let mut out_hits = Vec::new();
        let mut out_scroll_y = 0usize;
        terminal
            .draw(|f| {
                let (prompts, scroll_y, _, _, _, _, sticky_hits) =
                    render_timeline(f, area, app, kitty);
                out_prompts = prompts;
                out_scroll_y = scroll_y;
                out_hits = sticky_hits;
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let row_text = |y: u16| -> String {
            (0..area.width.saturating_sub(1))
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        (
            out_prompts,
            out_scroll_y,
            out_hits,
            row_text(0),
            row_text(area.height - 1),
        )
    };

    // 1. At tail (follow_tail = true): no sticky bars.
    app.follow_tail = true;
    let (prompts, _, tail_hits, top0, bot0) = render_once(&mut app, &mut kitty);
    assert!(
        tail_hits.is_empty(),
        "expected no sticky hits at tail: {tail_hits:?}"
    );
    assert!(!top0.starts_with("↑ "));
    assert!(!bot0.starts_with("↓ "));

    // 2. Scroll into the middle of Turn 1's reply: Turn 1 sticks at top, Turn 2 sticks at bottom.
    let max_scroll = app.max_timeline_scroll();
    let mid_t1 = prompts[1] + 4;
    assert!(mid_t1 + (area.height as usize) <= prompts[2]);
    app.follow_tail = false;
    app.scroll_offset = max_scroll.saturating_sub(mid_t1);

    let (_, scroll_y, mid_hits, top_mid, bot_mid) = render_once(&mut app, &mut kitty);
    assert_eq!(scroll_y, mid_t1);
    assert!(
        top_mid.starts_with("↑ Second prompt with second line"),
        "unexpected top sticky: {top_mid:?}"
    );
    assert!(
        top_mid.contains("2/3"),
        "missing turn counter in top sticky: {top_mid:?}"
    );
    assert!(
        bot_mid.starts_with("↓ Third prompt question"),
        "unexpected bottom sticky: {bot_mid:?}"
    );
    assert!(
        bot_mid.contains("3/3"),
        "missing turn counter in bottom sticky: {bot_mid:?}"
    );
    assert_eq!(mid_hits.len(), 2);
    assert_eq!(mid_hits[0].hit, UiHit::JumpToTurn(1));
    assert_eq!(mid_hits[0].area, Rect::new(0, 0, area.width - 2, 1));
    assert_eq!(mid_hits[1].hit, UiHit::JumpToTurn(2));
    assert_eq!(
        mid_hits[1].area,
        Rect::new(0, area.height - 1, area.width - 2, 1)
    );

    // 3. Scroll up right onto Turn 1's natural prompt line: top sticky hands off to natural prompt!
    app.scroll_offset = max_scroll.saturating_sub(prompts[1]);
    let (_, _, exact_hits, top_exact, bot_exact) = render_once(&mut app, &mut kitty);
    assert!(
        top_exact.starts_with("› Second prompt"),
        "expected natural prompt at row 0: {top_exact:?}"
    );
    assert!(
        bot_exact.starts_with("↓ Third prompt question"),
        "expected bottom sticky for Turn 2: {bot_exact:?}"
    );
    assert_eq!(exact_hits.len(), 1);
    assert_eq!(exact_hits[0].hit, UiHit::JumpToTurn(2));
}

#[test]
fn render_timeline_slices_plain_lines_to_viewport_margin_and_extracts_selection() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    for i in 0..30 {
        let mut t = TurnState::new(format!("v-{i}"), format!("Prompt number {i}"));
        let body = (0..12)
            .map(|j| format!("Turn {i} line {j} payload"))
            .collect::<Vec<_>>()
            .join("\n");
        t.assistant_items.push((format!("a-{i}"), body));
        t.completed = true;
        app.turns.push(t);
    }
    app.follow_tail = true;
    let mut kitty = KittyMediaManager::new(false);
    let mut term = Terminal::new(TestBackend::new(72, 16)).unwrap();
    let mut out_plain = TimelinePlainLines::default();
    let mut out_total = 0usize;
    let mut out_scroll_y = 0usize;
    term.draw(|f| {
        let (_, scroll_y, total, _, _, plain, _) =
            render_timeline(f, f.area(), &mut app, &mut kitty);
        out_scroll_y = scroll_y;
        out_total = total;
        out_plain = plain;
    })
    .unwrap();

    assert!(
        out_total > 350,
        "expected > 350 total lines, got {out_total}"
    );
    assert_eq!(out_plain.len(), out_total);
    // Only visible +/- margin lines are materialized in memory (not all 350+ lines).
    assert!(
        out_plain.lines.len() < out_total / 2,
        "expected viewport-sliced plain lines, got {} of {}",
        out_plain.lines.len(),
        out_total
    );
    // Lines inside viewport are accessible at their document indices.
    assert!(out_plain.get(out_scroll_y).is_some());
    assert!(out_plain.get(0).is_none());
    let sample = out_plain.extract_selection(((out_scroll_y, 0), (out_scroll_y + 4, 24)));
    assert!(
        !sample.trim().is_empty(),
        "expected non-empty extracted selection, got {sample:?}"
    );
}

#[test]
fn steering_messages_render_chronologically_in_both_inline_and_compact_modes() {
    let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
    app.global_collapsed = true;
    let mut turn = TurnState::new("t-1".into(), "Initial prompt".into());
    for i in 1..=6 {
        let id = format!("tool-before-{i}");
        turn.tools.push(ToolItemState {
            id: id.clone(),
            item_type: "file_read".into(),
            status: "completed".into(),
            label: format!("Read before_{i}.rs"),
            action_kind: "read".into(),
            file_path: Some(format!("before_{i}.rs")),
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
        turn.record_tool_in_timeline(&id, Some(i as u64));
    }
    turn.record_steer(
        "steer:1".into(),
        "It should appear on the chat".into(),
        Vec::new(),
        "pending",
    );
    turn.tools.push(ToolItemState {
        id: "tool-after-1".into(),
        item_type: "file_edit".into(),
        status: "completed".into(),
        label: "Edited after.rs".into(),
        action_kind: "edit".into(),
        file_path: Some("after.rs".into()),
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
    turn.record_tool_in_timeline("tool-after-1", Some(7));
    turn.set_assistant_final("a-1", "Done!");
    app.turns.push(turn);

    let mut kitty = KittyMediaManager::new(false);

    // 1) Inline thoughts mode (default)
    app.settings.compact_thoughts = false;
    let (lines, _, _, _) = build_timeline_lines(&app, 100, &mut kitty);
    let plain: Vec<String> = lines.iter().map(line_plain_text).collect();
    let before_pos = plain
        .iter()
        .position(|l| l.contains("before_6.rs"))
        .expect("before tool");
    let steer_pos = plain
        .iter()
        .position(|l| l.contains("It should appear on the chat") && l.contains("steered · queued"))
        .expect("steer line");
    let after_pos = plain
        .iter()
        .position(|l| l.contains("after.rs"))
        .expect("after tool");
    let reply_pos = plain
        .iter()
        .position(|l| l.contains("Done!"))
        .expect("reply");
    assert!(before_pos < steer_pos && steer_pos < after_pos && after_pos < reply_pos);

    // 2) Compact thoughts mode (folded): steer is NEVER hidden inside earlier-steps fold!
    app.settings.compact_thoughts = true;
    app.turns[0].update_steer_status("steer:1", "completed");
    let (lines_c, _, _, _) = build_timeline_lines(&app, 100, &mut kitty);
    let plain_c: Vec<String> = lines_c.iter().map(line_plain_text).collect();
    let steer_c = plain_c
        .iter()
        .position(|l| l.contains("It should appear on the chat") && l.contains("steered"))
        .expect("compact steer line");
    assert!(!plain_c[steer_c].contains("queued"));
    let after_c = plain_c
        .iter()
        .position(|l| l.contains("after.rs"))
        .expect("compact after tool");
    assert!(steer_c < after_c);
}

#[test]
fn partially_scrolled_images_stay_visible_and_crop_to_viewport_margin() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.settings.sticky_prompts = true;
    app.settings.media_min_visible_rows = 1;

    let mut t1 = TurnState::new("t1".into(), "Show me Santa".into());
    t1.completed = true;
    let img_path = format!(
        "{}/assets/harness-icons/antigravity.png",
        env!("CARGO_MANIFEST_DIR")
    );
    t1.media_sizes.insert(img_path.clone(), (640, 640));
    let mut reply = format!("Here is the image:\n\n![santa]({img_path})\n\n");
    for i in 0..30 {
        reply.push_str(&format!("Trailing explanation line {i}\n"));
    }
    t1.set_assistant_final("a1", &reply);
    app.turns.push(t1);

    let mut kitty = KittyMediaManager::new(true);
    let backend = TestBackend::new(80, 20);
    let mut term = Terminal::new(backend).unwrap();

    // Scroll so the image is partially clipped off the top of the 20-row viewport (under sticky prompt).
    app.follow_tail = false;
    app.scroll_offset = 24;
    let mut slots = Vec::new();
    term.draw(|f| {
        let (_, _, _, _, media, _, _) = render_timeline(f, f.area(), &mut app, &mut kitty);
        slots = media;
    })
    .unwrap();

    assert_eq!(
        slots.len(),
        1,
        "partially visible image must remain visible instead of hiding"
    );
    let slot = &slots[0];
    assert!(
        slot.rows < slot.total_rows,
        "expected partial crop: {slot:?}"
    );
    assert!(slot.crop_top_rows > 0, "expected top crop offset: {slot:?}");
    assert!(
        slot.screen_row >= 1,
        "must not overlap row-0 sticky prompt header: {slot:?}"
    );
}

#[test]
fn timeline_omits_legacy_trailing_subagents_strip() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.subagents = vec![
        crate::state::app::SubagentState {
            id: "sa-1".into(),
            child_thread_id: Some("thread:c1".into()),
            native_task_id: None,
            title: "UI Layout Auditor".into(),
            prompt: "Audit UI".into(),
            model: None,
            status: "idle".into(),
            summary: Some("Done".into()),
            activity: None,
            step_count: 2,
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
        crate::state::app::SubagentState {
            id: "sa-2".into(),
            child_thread_id: Some("thread:c2".into()),
            native_task_id: None,
            title: "Bridge Event Auditor".into(),
            prompt: "Audit bridge".into(),
            model: None,
            status: "completed".into(),
            summary: Some("Done".into()),
            activity: None,
            step_count: 2,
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
    let mut t1 = TurnState::new("t1".into(), "Run demo".into());
    t1.completed = true;
    t1.set_assistant_final("a1", "Done.");
    app.turns.push(t1);

    let mut kitty = KittyMediaManager::new(false);
    let (lines, ..) = build_timeline_lines(&app, 80, &mut kitty);
    let plain: String = lines
        .iter()
        .map(line_plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !plain.contains("Subagents ("),
        "build_timeline_lines emitted legacy strip: {plain}"
    );

    let mut term = Terminal::new(TestBackend::new(80, 15)).unwrap();
    term.draw(|f| {
        let _ = render_timeline(f, f.area(), &mut app, &mut kitty);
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
        !screen.contains("Subagents ("),
        "render_timeline emitted legacy strip: {screen}"
    );
}

#[test]
fn markdown_and_media_slots_always_auto_render_size_and_open_original_without_model_ctrl_line() {
    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    let img_path = format!(
        "{}/assets/harness-icons/antigravity.png",
        env!("CARGO_MANIFEST_DIR")
    );

    let mut t1 = TurnState::new("t-auto-open".into(), "show images".into());
    t1.completed = true;
    t1.media_sizes.insert(img_path.clone(), (864, 1152));
    t1.set_assistant_final(
            "a1",
            &format!(
                "Direct embed:\n\n![Santa]({img_path})\n\nSlot without ctrl:\n⟦media:901:00⟧\n⟦media:901:01⟧\n\nSlot with ctrl:\n⟦media:902:00⟧\n⟦media:902:01⟧\n⟦media:ctrl:902⟧\n"
            ),
        );
    app.turns.push(t1);

    let mut kitty = KittyMediaManager::new(true);
    kitty.syw_cache.insert(
        901,
        crate::ui::kitty_media::SywSlotMeta {
            slot_id: 901,
            kind: "image".into(),
            cols: 20,
            rows: 4,
            png: Some(img_path.clone()),
            frames_dir: None,
            fps: None,
            duration: None,
            views: Vec::new(),
            pages: Vec::new(),
            page_idx: None,
            page_count: None,
            text_lines: Vec::new(),
            styled_lines: Vec::new(),
            diagram_kind: None,
            title: Some("NoCtrl".into()),
            source: Some(img_path.clone()),
            before: None,
            orig_width: None,
            orig_height: None,
            hq: false,
        },
    );
    kitty.syw_cache.insert(
        902,
        crate::ui::kitty_media::SywSlotMeta {
            slot_id: 902,
            kind: "image".into(),
            cols: 20,
            rows: 4,
            png: Some(img_path.clone()),
            frames_dir: None,
            fps: None,
            duration: None,
            views: Vec::new(),
            pages: Vec::new(),
            page_idx: None,
            page_count: None,
            text_lines: Vec::new(),
            styled_lines: Vec::new(),
            diagram_kind: None,
            title: Some("WithCtrl".into()),
            source: Some(img_path.clone()),
            before: None,
            orig_width: Some(1920),
            orig_height: Some(1080),
            hq: false,
        },
    );

    let (wide_lines, _, wide_hits, _) = build_timeline_lines(&app, 100, &mut kitty);
    let wide_plain: Vec<String> = wide_lines.iter().map(line_plain_text).collect();
    let wide_joined = wide_plain.join("\n");
    assert!(
        wide_joined.contains("864×1152 · [Open original]"),
        "direct Markdown image must auto-append size + [Open original]:\n{wide_joined}"
    );
    assert!(
        wide_joined.contains("64×64 · [Open original]"),
        "slot without ctrl or orig_width must auto-resolve dims + [Open original]:\n{wide_joined}"
    );
    let count_902 = wide_plain
        .iter()
        .filter(|l| l.contains("1920×1080 · [Open original]"))
        .count();
    assert_eq!(
        count_902, 1,
        "slot with explicit ctrl must not duplicate control bar:\n{wide_joined}"
    );
    assert!(wide_hits.iter().any(|(_, cols, h)| {
        cols.is_some() && *h == TimelineHit::OpenAttachment(img_path.clone())
    }));

    // Narrow mobile viewport (< 60 cols) uses compact `[↗ Open]` badge with dimensions.
    let (mob_lines, _, _, _) = build_timeline_lines(&app, 44, &mut kitty);
    let mob_joined = mob_lines
        .iter()
        .map(line_plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        mob_joined.contains("864×1152 · [↗ Open]"),
        "mobile compact open bar missing:\n{mob_joined}"
    );
    assert!(
        mob_joined.contains("64×64 · [↗ Open]"),
        "mobile slot open bar missing:\n{mob_joined}"
    );
}

#[test]
fn the_buttons_of_media_are_where_they_can_be_clicked_at_any_width() {
    let mut kitty = KittyMediaManager::new(true);
    let source = Some("/tmp/demo.bin".to_string());
    for (slot_id, kind) in [(1, "video"), (2, "audio"), (3, "pdf"), (4, "compare")] {
        let meta = crate::ui::kitty_media::SywSlotMeta {
            slot_id,
            kind: kind.into(),
            cols: 20,
            rows: 4,
            png: None,
            frames_dir: None,
            fps: None,
            duration: Some(123.4),
            views: vec!["/tmp/a.png".into(); 3],
            pages: vec!["/tmp/p1.png".into(); 12],
            page_idx: Some(0),
            page_count: Some(12),
            text_lines: Vec::new(),
            styled_lines: Vec::new(),
            diagram_kind: None,
            title: None,
            source: source.clone(),
            before: source.clone(),
            orig_width: Some(1920),
            orig_height: Some(1080),
            hq: false,
        };
        kitty.syw_cache.insert(slot_id, meta);
    }
    let app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    let theme = app.theme;
    for width in 14..120 {
        for slot_id in 1..=4 {
            let (mut lines, mut hits) = (vec![Line::from("above")], Vec::new());
            push_syw_ctrl(&mut lines, &mut hits, slot_id, width, &theme, &mut kitty);
            assert!(hits.len() >= 3);
            for (row, cols, hit) in &hits {
                let text = line_plain_text(&lines[*row]);
                let (start, end) = cols.unwrap();
                // The column where each character starts.
                let at = |col: u16| {
                    let mut x = 0;
                    let found = text.char_indices().find(|(_, c)| {
                        let here = x == usize::from(col);
                        x += c.width().unwrap_or(0);
                        here
                    });
                    found.map_or(text.len(), |(i, _)| i)
                };
                let label = &text[at(start)..at(end)];
                let is_button = label.starts_with('[') && label.ends_with(']')
                    || ["Side", "Side-by-Side", "Before", "After"].contains(&label.trim());
                assert!(is_button, "{width}: {hit:?} is on {label:?} in {text:?}");
                assert!(width < 22 || end <= width, "{width}: {text:?}");
            }
        }
    }
}

#[test]
fn completed_media_turn_hits_render_cache_and_invalidates_on_media_state_change() {
    clear_turn_render_cache();
    let mut app = AppState::new("antigravity".into(), "/tmp".into(), "gemini-4-neon".into());
    let mut turn = TurnState::new("t-media-cache".into(), "Show PDF".into());
    turn.set_assistant_final("a-1", "⟦media:915⟧");
    turn.completed = true;
    turn.status = "completed".into();
    app.turns.push(turn);

    let mut kitty = KittyMediaManager::new(true);
    kitty.syw_cache.insert(
        915,
        crate::ui::kitty_media::SywSlotMeta {
            slot_id: 915,
            kind: "pdf".into(),
            cols: 20,
            rows: 4,
            png: None,
            frames_dir: None,
            fps: None,
            duration: None,
            views: Vec::new(),
            pages: vec!["/tmp/p1.png".into(), "/tmp/p2.png".into()],
            page_idx: Some(0),
            page_count: Some(2),
            text_lines: Vec::new(),
            styled_lines: Vec::new(),
            diagram_kind: None,
            title: Some("Doc.pdf".into()),
            source: Some("/tmp/doc.pdf".into()),
            before: None,
            orig_width: Some(800),
            orig_height: Some(600),
            hq: false,
        },
    );

    let b1 = render_turn_cached(0, &app.turns[0], &app, false, 100, &mut kitty);
    let b2 = render_turn_cached(0, &app.turns[0], &app, false, 100, &mut kitty);
    assert!(
        Arc::ptr_eq(&b1, &b2),
        "second render of unchanged completed media turn must hit cache"
    );

    // Changing active PDF page must invalidate the cached render immediately.
    kitty.pdf_pages.insert(915, 1);
    let b3 = render_turn_cached(0, &app.turns[0], &app, false, 100, &mut kitty);
    assert!(
        !Arc::ptr_eq(&b2, &b3),
        "changing PDF page must invalidate media render cache"
    );
    let p3: Vec<String> = b3.lines.iter().map(line_plain_text).collect();
    let p3 = p3.join("\n");
    assert!(
        p3.contains("Page 2 / 2"),
        "re-rendered PDF control bar should reflect Page 2 / 2:\n{p3}"
    );
}

#[test]
fn interim_assistant_messages_and_steers_split_tools_chronologically_in_both_modes() {
    let mk_tool = |id: &str, kind: &str, label: &str| ToolItemState {
        id: id.into(),
        item_type: "dynamic_tool".into(),
        status: "completed".into(),
        label: label.into(),
        action_kind: kind.into(),
        file_path: Some(format!("/repo/src/{label}")),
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
    };

    let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
    app.global_collapsed = true;
    let mut turn = TurnState::new("t-split".into(), "Verify herdr resume".into());

    // Batch 0: 6 tools (seq 1..6) -> 1 folded, 5 visible
    for i in 1..=6 {
        let id = format!("b0_{i}");
        turn.tools.push(mk_tool(&id, "read", &format!("b0_{i}.rs")));
        turn.record_tool_in_timeline(&id, Some(i as u64));
    }
    // Interim assistant message 1 (seq 7)
    turn.set_assistant_final_with_seq("a1", "cargo test passed (138/138).", Some(7));

    // Thought + Batch 1: 6 tools (seq 8..14)
    turn.record_reasoning("r1", "", Some("Checking live scenarios"), "", true, Some(8));
    for i in 1..=6 {
        let id = format!("b1_{i}");
        turn.tools.push(mk_tool(&id, "edit", &format!("b1_{i}.rs")));
        turn.record_tool_in_timeline(&id, Some(8 + i as u64));
    }

    // User steer (seq 15)
    turn.record_steer(
        "steer:1".into(),
        "Also check reboot".into(),
        Vec::new(),
        "completed",
    );
    turn.update_steer_seq("steer:1", 15);

    // Batch 2: 6 tools (seq 16..21)
    for i in 1..=6 {
        let id = format!("b2_{i}");
        turn.tools.push(mk_tool(&id, "read", &format!("b2_{i}.rs")));
        turn.record_tool_in_timeline(&id, Some(15 + i as u64));
    }
    // Interim assistant message 2 (seq 22)
    turn.set_assistant_final_with_seq("a2", "Reboot scenario passed.", Some(22));

    // Batch 3: 1 tool (seq 23) + final reply (seq 24)
    turn.tools.push(mk_tool("b3_1", "read", "b3_1.rs"));
    turn.record_tool_in_timeline("b3_1", Some(23));
    turn.set_assistant_final_with_seq("a3", "All 5 live scenarios passed!", Some(24));
    app.turns.push(turn);

    let mut kitty = KittyMediaManager::new(false);

    for completed in [false, true] {
        app.turns[0].completed = completed;
        app.turns[0].expanded_batches.clear();
        for compact in [false, true] {
            app.settings.compact_thoughts = compact;
            let (lines, _, hits, _) = build_timeline_lines(&app, 100, &mut kitty);
            let txt: String = lines
                .iter()
                .map(line_plain_text)
                .collect::<Vec<_>>()
                .join("\n");

            let p_b0 = txt.find("b0_6.rs").expect("batch 0 visible tail");
            let p_a1 = txt
                .find("cargo test passed (138/138).")
                .expect("interim msg 1");
            let p_b1 = txt.find("b1_6.rs").expect("batch 1 visible tail");
            let p_steer = txt.find("Also check reboot").expect("steer message");
            let p_b2 = txt.find("b2_6.rs").expect("batch 2 visible tail");
            let p_a2 = txt.find("Reboot scenario passed.").expect("interim msg 2");
            let p_b3 = txt.find("b3_1.rs").expect("batch 3 tool");
            let p_a3 = txt
                .find("All 5 live scenarios passed!")
                .expect("final reply");

            assert!(
                    p_b0 < p_a1
                        && p_a1 < p_b1
                        && p_b1 < p_steer
                        && p_steer < p_b2
                        && p_b2 < p_a2
                        && p_a2 < p_b3
                        && p_b3 < p_a3,
                    "expected strict chronological order (compact={compact}, completed={completed}), got:\n{txt}"
                );
            // Earlier tools in each >5 batch are folded independently.
            assert!(
                !txt.contains("b0_1.rs"),
                "b0_1 should fold (compact={compact}):\n{txt}"
            );
            assert!(
                !txt.contains("b1_1.rs"),
                "b1_1 should fold (compact={compact}):\n{txt}"
            );
            assert!(
                !txt.contains("b2_1.rs"),
                "b2_1 should fold (compact={compact}):\n{txt}"
            );
            assert!(hits.iter().any(|(_, _, h)| *h
                == TimelineHit::ToolBatch {
                    turn_idx: 0,
                    batch_idx: 0
                }));
            assert!(hits.iter().any(|(_, _, h)| *h
                == TimelineHit::ToolBatch {
                    turn_idx: 0,
                    batch_idx: 1
                }));
            assert!(hits.iter().any(|(_, _, h)| *h
                == TimelineHit::ToolBatch {
                    turn_idx: 0,
                    batch_idx: 2
                }));

            // Expanding batch 0 reveals b0_1 without expanding batch 1 or batch 2.
            app.turns[0].expanded_batches.insert(0, true);
            let (exp_lines, _, _, _) = build_timeline_lines(&app, 100, &mut kitty);
            let exp_txt: String = exp_lines
                .iter()
                .map(line_plain_text)
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                exp_txt.contains("b0_1.rs"),
                "expanding batch 0 must show b0_1 (compact={compact}):\n{exp_txt}"
            );
            assert!(!exp_txt.contains("b1_1.rs"), "batch 1 must stay folded when only batch 0 expanded (compact={compact}):\n{exp_txt}");
            assert!(!exp_txt.contains("b2_1.rs"), "batch 2 must stay folded when only batch 0 expanded (compact={compact}):\n{exp_txt}");
            app.turns[0].expanded_batches.clear();
        }
    }
}

#[test]
fn legacy_turns_without_assistant_timeline_entries_render_replies_at_end() {
    let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
    let mut turn = TurnState::new("legacy-1".into(), "Old saved prompt".into());
    turn.record_reasoning("r1", "", Some("Old thought"), "", true, Some(1));
    turn.tools.push(ToolItemState {
        id: "t1".into(),
        item_type: "dynamic_tool".into(),
        status: "completed".into(),
        label: "Read old.rs".into(),
        action_kind: "read".into(),
        file_path: Some("/repo/old.rs".into()),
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
    turn.record_tool_in_timeline("t1", Some(2));
    // Simulate old JSONL turn where assistant_items was persisted without a work_timeline entry.
    turn.assistant_items
        .push(("a1".into(), "Legacy final answer".into()));
    turn.completed = true;
    app.turns.push(turn);

    let mut kitty = KittyMediaManager::new(false);
    for compact in [false, true] {
        app.settings.compact_thoughts = compact;
        let (lines, _, _, _) = build_timeline_lines(&app, 90, &mut kitty);
        let txt: String = lines
            .iter()
            .map(line_plain_text)
            .collect::<Vec<_>>()
            .join("\n");
        let p_tool = txt.find("old.rs").expect("legacy tool");
        let p_reply = txt.find("Legacy final answer").expect("legacy reply");
        assert!(
            p_tool < p_reply,
            "expected tool before legacy reply (compact={compact}):\n{txt}"
        );
    }
}

#[test]
fn a_long_session_is_drawn_once_and_scrolls_past_65535_lines() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    for i in 0..100 {
        let mut turn = TurnState::new(format!("t-{i}"), format!("prompt {i}"));
        let lines = if i == 50 { 70_000 } else { 3 };
        let reply: String = (0..lines).map(|n| format!("line {n} of {i}\n")).collect();
        turn.set_assistant_final("a", &reply);
        turn.completed = true;
        app.turns.push(turn);
    }
    let mut kitty = KittyMediaManager::new(false);
    let first = layout_timeline(&app, 79, &mut kitty);
    let again = layout_timeline(&app, 79, &mut kitty);
    for (a, b) in first.segments.iter().zip(&again.segments) {
        assert!(
            Arc::ptr_eq(&a.block, &b.block),
            "line {} drawn again",
            a.start
        );
    }

    let mut screen = |app: &mut AppState| {
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal
            .draw(|f| {
                render_timeline(f, f.area(), app, &mut kitty);
            })
            .unwrap();
        format!("{}", terminal.backend())
    };
    assert!(screen(&mut app).contains("line 2 of 99"));
    app.jump_to_turn_at_line(51, Some(first.prompt_ranges[51].0));
    let text = screen(&mut app);
    assert!(
        text.contains("prompt 51") && !text.contains("of 50"),
        "{text}"
    );
    app.jump_to_turn_at_line(0, Some(0));
    assert!(screen(&mut app).contains("line 2 of 0"));
}

#[test]
fn a_finished_turn_is_drawn_again_when_any_part_of_it_changes() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    let mut turn = TurnState::new("t".into(), "prompt".into());
    turn.completed = true;
    turn.tools.push(ToolItemState::default());
    turn.media_sizes.insert("a".into(), (1, 1));
    app.turns.push(turn);
    let kitty = KittyMediaManager::new(false);
    let mut seen = std::collections::HashSet::new();
    let changes: [fn(&mut TurnState); 6] = [
        |_| (),
        |t| t.tools[0].command = Some("ls".into()),
        |t| t.tools[0].viewed_image_size = Some((2, 2)),
        |t| t.tools[0].live_running = true,
        |t| t.tools[0].live_output = "abc".into(),
        |t| t.media_sizes.extend([("a".to_string(), (3, 3))]),
    ];
    for change in changes {
        change(&mut app.turns[0]);
        let print = turn_render_fingerprint(0, &app.turns[0], &app, false, 80, &kitty, false);
        assert!(seen.insert(print));
    }
}

#[test]
fn compaction_verb_target_never_duplicates_compacting_prefix() {
    let mut tool = ToolItemState {
        action_kind: "compaction".into(),
        status: "running".into(),
        label: "Compacting context".into(),
        ..ToolItemState::default()
    };
    assert_eq!(
        format_tool_verb_target(&tool),
        ("Compacting", "context".into())
    );

    tool.status = "completed".into();
    tool.label = "Context compacted".into();
    assert_eq!(
        format_tool_verb_target(&tool),
        ("Compacted", "context".into())
    );

    tool.label = "Context compacted: older tool output did not fit this model".into();
    assert_eq!(
        format_tool_verb_target(&tool),
        (
            "Compacted",
            "older tool output did not fit this model".into()
        )
    );
}

#[test]
fn what_is_read_stays_in_place_while_the_rest_changes() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.settings.sticky_prompts = false;
    for i in 0..6 {
        let mut turn = TurnState::new(format!("t{i}"), format!("prompt {i}"));
        let text: Vec<_> = (0..20).map(|l| format!("turn {i} line {l}\n")).collect();
        turn.set_assistant_final("a", &text.join("\n"));
        turn.completed = i < 5;
        app.turns.push(turn);
    }
    let mut kitty = KittyMediaManager::new(false);
    let mut top = |app: &mut AppState, width: u16, height: u16| {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let draw = terminal.draw(|f| {
            render_timeline(f, f.area(), app, &mut kitty);
        });
        draw.unwrap();
        let screen = terminal.backend().to_string();
        let line = screen.lines().find(|l| l.contains("line")).unwrap_or("");
        line.trim_matches(['"', ' ', '│', '┃', '●']).to_string()
    };
    top(&mut app, 40, 10);
    app.follow_tail = false;
    app.scroll_offset += 100;
    let read = top(&mut app, 40, 10);
    assert!(read.starts_with("turn 3"), "{read}");

    app.turns[5].append_assistant_delta("a", &"more\n\n".repeat(30));
    assert_eq!(top(&mut app, 40, 10), read, "an answer grows");
    assert_eq!(top(&mut app, 40, 7), read, "the composer grows");
    // Two wheel ticks and new text in the same frame.
    app.scroll_offset += 6;
    app.turns[5].append_assistant_delta("a", "more\n\nmore\n\n");
    let above = top(&mut app, 40, 7);
    app.scroll_offset -= 6;
    assert_ne!(above, read);
    assert_eq!(top(&mut app, 40, 7), read);

    let mut earlier = app.turns[0].clone();
    earlier.id = "t-1".into();
    app.turns.insert(0, earlier);
    assert_eq!(top(&mut app, 40, 7), read, "an earlier turn is loaded");
    app.turns.drain(..2);
    assert_eq!(top(&mut app, 40, 7), read, "earlier turns are dropped");
    app.follow_tail = true;
    top(&mut app, 40, 7);
    assert_eq!(app.scroll_offset, 0);
}

/// Search opens the turn that it goes to, so more lines are above the old place on screen.
#[test]
fn a_jump_to_a_turn_that_opens_shows_its_start() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.settings.sticky_prompts = false;
    for i in 0..6 {
        let mut turn = TurnState::new(format!("t{i}"), format!("prompt {i}"));
        turn.set_assistant_final("a", &"text\n\n".repeat(20));
        app.turns.push(turn);
    }
    let mut kitty = KittyMediaManager::new(false);
    let mut terminal = Terminal::new(TestBackend::new(40, 10)).unwrap();
    let mut starts = Vec::new();
    for target in [None, Some(2), Some(4), Some(1)] {
        if let Some(target) = target {
            app.jump_to_turn_at_line(target, Some(starts[target]));
            app.turns[target].append_assistant_delta("a", &"more\n\n".repeat(30));
        }
        let draw = terminal.draw(|f| {
            starts = render_timeline(f, f.area(), &mut app, &mut kitty).0;
        });
        draw.unwrap();
        if let Some(target) = target {
            let screen = terminal.backend().to_string();
            let shown = screen.contains(&format!("prompt {target}"));
            assert!(shown, "{target}:\n{screen}");
        }
    }
}

fn text_of(lines: &[Line<'_>]) -> Vec<String> {
    lines.iter().map(line_plain_text).collect()
}

#[test]
fn lines_that_wrap_stay_under_their_text_and_inside_of_the_plan() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    let mut turn = TurnState::new("hang".into(), "please look at every single file".into());
    let link = "[the whole long document](https://example.com/doc)";
    turn.set_assistant_final("a", &format!("- first read {link} and then go on"));
    turn.proposed_plan = Some("1. change the first function\n2. test".into());
    turn.completed = true;
    app.turns.push(turn);
    let mut kitty = KittyMediaManager::new(false);
    let (lines, _, hits, _) = build_timeline_lines(&app, 24, &mut kitty);
    let expected = [
        "› please look at every",
        "  single file",
        "",
        "  • first read the whole",
        "    long document and",
        "    then go on",
        "",
        "  ┌─ Proposed Plan (clic",
        "  │ 1. change the first",
        "  │    function",
        "  │ 2. test",
        "  └─────────────────────",
        "",
    ];
    assert_eq!(text_of(&lines), expected);
    // The link is clickable where its words are, in both lines.
    let links: Vec<_> = hits
        .iter()
        .filter(|(_, _, hit)| matches!(hit, TimelineHit::OpenLink(_)))
        .map(|(row, cols, _)| (*row, cols.unwrap()))
        .collect();
    assert_eq!(links, [(3, (15, 24)), (4, (4, 17))]);
}

#[test]
fn a_column_stays_free_between_the_text_and_the_minimap() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.turns
        .push(TurnState::new("gap".into(), "x".repeat(100)));
    let mut kitty = KittyMediaManager::new(false);
    let mut terminal = Terminal::new(TestBackend::new(30, 8)).unwrap();
    terminal
        .draw(|frame| {
            render_timeline(frame, frame.area(), &mut app, &mut kitty);
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let row: Vec<&str> = (27..30).map(|x| buffer[(x, 0)].symbol()).collect();
    assert_eq!(row, ["x", " ", "●"]);
}

#[test]
fn rows_of_tools_say_what_ran_and_name_files_from_the_session_folder() {
    let mut app = AppState::new("/work/app".into(), "codex".into(), "codex".into());
    let mut turn = TurnState::new("rows".into(), "go".into());
    let tool = |id: &str, kind: &str, label: &str| ToolItemState {
        id: id.into(),
        status: "completed".into(),
        action_kind: kind.into(),
        label: label.into(),
        ..Default::default()
    };
    let mut command = tool("run", "command", "/bin/bash -lc \"cd a");
    command.command = Some("/bin/bash -lc \"cd a\nmake 'x'\"".into());
    let mut edit = tool("edit", "edit", "Edited /work/app/src/a.rs");
    edit.file_path = Some("/work/app/src/a.rs".into());
    edit.expanded_diff =
        Some("--- /work/app/src/a.rs\n+++ /work/app/src/a.rs\n-/work/app/x".into());
    turn.tools = vec![
        tool("show", "tool", "t3-code.show_media a.png"),
        command,
        edit,
    ];
    turn.completed = true;
    app.turns.push(turn);
    app.expanded_tools.insert("edit".into());
    let mut kitty = KittyMediaManager::new(false);
    let (lines, ..) = build_timeline_lines(&app, 80, &mut kitty);
    let expected = [
        "  ├─ ✓ Used show_media a.png",
        "  ├─ ✓ Ran cd a ↵ make 'x'",
        "  └─ ✓ Edited src/a.rs",
        "       [open src/a.rs]",
        "       --- src/a.rs",
        "       +++ src/a.rs",
        "       -/work/app/x",
    ];
    assert_eq!(text_of(&lines)[2..2 + expected.len()], expected);
}

#[test]
fn steps_of_a_team_keep_their_verb() {
    use crate::team::tools::{describe_call, TEAM_ACTION};
    use serde_json::json;
    let calls = [
        ("delegate", json!({ "tasks": [{ "id": "a", "task": "x" }] })),
        ("message", json!({ "to": "a", "text": "hi" })),
        ("peers", json!({ "action": "wait", "to": "a" })),
        ("peers", json!({ "action": "look" })),
        ("workers", json!({ "action": "read", "id": "a" })),
    ];
    let shown = calls.map(|(name, args)| {
        let (verb, target) = format_tool_verb_target(&ToolItemState {
            status: "completed".into(),
            label: describe_call(name, &args),
            action_kind: TEAM_ACTION.into(),
            ..Default::default()
        });
        format!("{verb} {target}")
    });
    assert_eq!(
        shown,
        [
            "Delegated a",
            "Told a · hi",
            "Waited for a",
            "Looked at the other executors",
            "Team read a"
        ]
    );
}

#[test]
fn timeline_find_highlights_active_and_other_matches_and_scrolls_to_match() {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    let mut t = TurnState::new("t-find".into(), "Find alpha here".into());
    let mut reply = String::from("First ALPHA line\n");
    for i in 0..40 {
        reply.push_str(&format!("filler line {i}\n"));
    }
    reply.push_str("Deep target alpha match at bottom\n");
    t.set_assistant_final("a1", &reply);
    t.completed = true;
    app.turns.push(t);

    app.overlay = Overlay::Find;
    app.overlay_query = "alpha".into();
    app.update_find_matches();
    assert_eq!(app.find_matches.len(), 3);

    // Jump to match #0 (in prompt): verify active highlight vs secondary highlight on visible reply.
    app.find_idx = 0;
    app.find_scroll_pending = true;
    app.follow_tail = false;
    let mut kitty = KittyMediaManager::new(false);
    let mut term = Terminal::new(TestBackend::new(80, 14)).unwrap();
    term.draw(|f| {
        render_timeline(f, f.area(), &mut app, &mut kitty);
    })
    .unwrap();
    let active_bg = app.theme.find_active_style().bg;
    let other_bg = app.theme.find_match_style().bg;
    assert_ne!(
        active_bg, other_bg,
        "active and other match highlights must differ"
    );

    let buf = term.backend().buffer();
    let collect_bg = |target_bg: Option<ratatui::style::Color>| -> String {
        buf.content()
            .iter()
            .filter(|c| Some(c.bg) == target_bg)
            .map(|c| c.symbol())
            .collect()
    };
    assert_eq!(collect_bg(active_bg), "alpha");
    assert_eq!(collect_bg(other_bg), "ALPHA");
    // Minimap rail marks both active (◆) and other matches (▪).
    let rail: String = (0..14)
        .map(|y| buf.cell((79, y)).unwrap().symbol())
        .collect();
    assert!(rail.contains('◆'), "minimap missing active marker: {rail}");
    assert!(rail.contains('▪'), "minimap missing match marker: {rail}");

    // Jump to match #2 (deep down past line 40): render_timeline scrolls directly to it.
    app.find_idx = 2;
    app.find_scroll_pending = true;
    term.draw(|f| {
        render_timeline(f, f.area(), &mut app, &mut kitty);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let screen: String = buf.content().iter().map(|c| c.symbol()).collect();
    assert!(
        screen.contains("Deep target alpha match"),
        "expected viewport to scroll to deep match: {screen}"
    );
    let active_cells: String = buf
        .content()
        .iter()
        .filter(|c| Some(c.bg) == active_bg)
        .map(|c| c.symbol())
        .collect();
    assert_eq!(active_cells, "alpha");
}
