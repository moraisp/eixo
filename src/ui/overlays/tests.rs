use super::*;
use crate::state::plugins::{CardAction, CardRow, CardTab, Piece, PluginCard};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde_json::{json, Value};

#[test]
fn narrow_overlay_hit_regions_stay_within_modal_bounds() {
    use crate::bridge::protocol::{ModelInfo, ModelOptionChoice, OptionDescriptor};

    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.models = vec![ModelInfo {
        slug: "gpt-6.2-sol-slug".into(),
        name: "GPT-6.2-Sol".into(),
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
                    label: "XHigh".into(),
                    is_default: false,
                },
            ],
        }],
    }];
    app.picker_effort = Some("low".into());
    app.picker_speed = Some("ultrafast".into());
    app.overlay = Overlay::Picker(PickerTab::Model);
    for w in [40u16, 50, 52] {
        let mut term = Terminal::new(TestBackend::new(w, 24)).unwrap();
        let mut ol = OverlayLayout::default();
        term.draw(|f| {
            ol = render_overlay(f, f.area(), &app);
        })
        .unwrap();
        let buf_text: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            buf_text.contains("GPT-6.2-Sol"),
            "missing model name at w={w}"
        );
        assert!(
            !buf_text.contains("[gpt-6.2-sol-slug]"),
            "slug tag leaked at w={w}"
        );
        assert!(
            !buf_text.contains("(default)"),
            "default tag leaked at w={w}"
        );
        let eff_hits = ol
            .hits
            .iter()
            .filter(|h| h.hit == UiHit::OverlayCycleEffort)
            .count();
        assert_eq!(eff_hits, 2, "expected inline + footer effort hits at w={w}");
        let inner_r = ol.modal.x + ol.modal.width.saturating_sub(1);
        let inner_b = ol.modal.y + ol.modal.height.saturating_sub(1);
        assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlayApplyModel));
        for h in &ol.hits {
            assert!(
                h.area.x > ol.modal.x,
                "hit left out of modal w={w}: {:?}",
                h
            );
            assert!(
                h.area.x + h.area.width <= inner_r,
                "hit right out of modal w={w}: {:?} vs inner_r={inner_r}",
                h
            );
            assert!(
                h.area.y + h.area.height <= inner_b,
                "hit bottom out of modal w={w}: {:?}",
                h
            );
        }
    }

    app.overlay = Overlay::Mcp;
    app.overlay_data = json!({
        "servers": [
            { "name": "very-long-mcp-server-name-exceeding-width", "enabled": true, "deferred": true, "sources": ["global"] }
        ]
    });
    let mut term = Terminal::new(TestBackend::new(40, 24)).unwrap();
    let mut ol = OverlayLayout::default();
    term.draw(|f| {
        ol = render_overlay(f, f.area(), &app);
    })
    .unwrap();
    let inner_r = ol.modal.x + ol.modal.width.saturating_sub(1);
    assert!(ol
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlayToggleMcpDeferred(0)));
    for h in &ol.hits {
        assert!(
            h.area.x > ol.modal.x && h.area.x + h.area.width <= inner_r,
            "mcp hit overflow: {:?}",
            h
        );
    }
}

#[test]
fn format_reset_countdown_parses_rfc3339_utc() {
    // 2026-12-23T08:00:00Z = 1798012800
    let now = parse_rfc3339_utc_secs("2026-12-23T08:00:00Z").unwrap();
    assert_eq!(
        format_reset_countdown("2026-12-23T08:18:00Z", now),
        Some("resets in 18m".into())
    );
    assert_eq!(
        format_reset_countdown("2026-12-23T10:15:00Z", now),
        Some("resets in 2h 15m".into())
    );
    assert_eq!(
        format_reset_countdown("2026-12-27T14:00:00Z", now),
        Some("resets in 4d 6h".into())
    );
    assert_eq!(
        format_reset_countdown("2026-12-23T08:00:30Z", now),
        Some("resetting soon".into())
    );
    assert_eq!(
        format_reset_countdown("2026-12-23T12:00:00+02:00", now),
        Some("resets in 2h 0m".into())
    );
    assert_eq!(format_reset_countdown("invalid", now), None);
}

#[test]
fn status_and_context_overlays_render_with_clickable_hits() {
    let mut app = AppState::new(
        "/tmp/proj".into(),
        "antigravity".into(),
        "antigravity".into(),
    );
    app.session_id = "s-123".into();
    app.title = "Eixo Session Naming".into();
    app.model = "gemini-4-neon".into();
    app.used_tokens = Some(42_000);
    app.context_window = Some(200_000);
    app.auto_compact_threshold = Some(160_000);

    app.overlay = Overlay::Status;
    app.overlay_data = json!({
        "daemon": { "pid": 4242, "uptimeMs": 65_000, "activeSessions": 1, "warmHarnesses": 1, "reapedSessions": 0, "loadedDrivers": ["antigravity"] },
        "auth": { "driver": "antigravity", "auth": { "status": "authenticated" } }
    });
    let mut term = Terminal::new(TestBackend::new(90, 30)).unwrap();
    let mut ol = OverlayLayout::default();
    term.draw(|f| {
        ol = render_overlay(f, f.area(), &app);
    })
    .unwrap();
    assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlayRefreshStatus));
    assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlayCopyStatus));

    let screen = |app: &AppState| {
        let mut term = Terminal::new(TestBackend::new(40, 16)).unwrap();
        term.draw(|f| {
            render_overlay(f, f.area(), app);
        })
        .unwrap();
        term.backend().to_string()
    };
    assert!(!screen(&app).contains("Loaded Drivers"));
    app.card_scroll = 99;
    assert!(screen(&app).contains("Loaded Drivers"));

    app.overlay = Overlay::TurnJump;
    app.hidden_earlier_turns = 30;
    app.turns.push(crate::state::app::TurnState::new(
        "t-31".into(),
        "prompt".into(),
    ));
    assert!(screen(&app).contains("#31 prompt"));

    app.overlay = Overlay::Context;
    app.used_tokens = Some(120_000);
    app.context_window = Some(200_000);
    app.settings.set_auto_compact_percent(&app.driver, Some(70));
    term.draw(|f| {
        ol = render_overlay(f, f.area(), &app);
    })
    .unwrap();
    assert!(ol
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlayCompactContext));
    assert!(ol
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlayToggleBgCompaction));
    assert!(ol
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlayCompactThresholdStep(-5)));
    assert!(ol
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlayCompactThresholdStep(5)));
    assert!(ol
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlayCompactThresholdSet(None)));
    assert!(ol
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlayCompactThresholdSet(Some(70))));
    let ctx_rendered: String = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(
        ctx_rendered.contains("▲70%"),
        "expected threshold marker in context modal"
    );
    assert!(
        ctx_rendered.contains("Compact now"),
        "expected Compact now button in context modal"
    );
    // Resetting back to Auto renders `Auto` cleanly without a fake 70% marker.
    app.settings.set_auto_compact_percent(&app.driver, None);
    term.draw(|f| {
        ol = render_overlay(f, f.area(), &app);
    })
    .unwrap();
    let auto_rendered: String = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(
        auto_rendered.contains("[-] Auto [+]"),
        "expected Auto value pill in context modal: {auto_rendered}"
    );

    app.overlay = Overlay::Settings;
    app.overlay_query.clear();
    app.overlay_selected = 0;
    term.draw(|f| {
        ol = render_overlay(f, f.area(), &app);
    })
    .unwrap();
    assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlayItem(0)));
    let rendered: String = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(rendered.contains("Settings") && rendered.contains("/settings"));
    assert!(rendered.contains("Compact thoughts"));
    assert!(rendered.contains("[false]"));
}

#[test]
fn model_picker_is_compact_and_renders_orchestrator_presets() {
    use crate::bridge::protocol::{ModelInfo, ModelOptionChoice, OptionDescriptor};

    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.model = "gemini-4-neon".into();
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
    app.overlay = Overlay::Picker(PickerTab::Model);

    let rows = model_picker_rows(&app);
    // Both Orchestrator presets are shown directly as selectable rows.
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[4].slug, "gemini-pro-orchestrator-neon");
    assert_eq!(rows[5].slug, "gemini-pro-orchestrator");

    // Searching "carbon" matches both Gemini Carbon and Orchestrator (Carbon).
    app.overlay_query = "carbon".into();
    let carbon_rows = model_picker_rows(&app);
    assert_eq!(carbon_rows.len(), 2);
    assert_eq!(carbon_rows[0].slug, "gemini-4-carbon");
    assert_eq!(carbon_rows[1].slug, "gemini-pro-orchestrator");
    app.overlay_query.clear();

    // Modal is compact on a large 160x50 screen and shows honest preset hints.
    app.overlay_selected = 4; // Focus on Orchestrator (Neon)
    let mut term = Terminal::new(TestBackend::new(160, 50)).unwrap();
    let mut ol = OverlayLayout::default();
    term.draw(|f| {
        ol = render_overlay(f, f.area(), &app);
    })
    .unwrap();
    assert!(
        ol.modal.width <= 58,
        "expected compact width <= 58, got {}",
        ol.modal.width
    );
    assert_eq!(
        ol.modal.height, 16,
        "expected snug height (8 rows + 8 chrome w/ tabs and dividers)"
    );
    assert!(!ol.hits.iter().any(|h| h.hit == UiHit::OverlayCycleEffort));

    let buf = term.backend().buffer();
    let modal_text: String = (ol.modal.y..ol.modal.y + ol.modal.height)
        .map(|y| {
            (ol.modal.x..ol.modal.x + ol.modal.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        modal_text.contains("Orchestrator (Neon)") && modal_text.contains("Neon → Helium"),
        "expected Neon preset hint in modal:\n{modal_text}"
    );
    assert!(
        modal_text.contains("Orchestrator (Carbon)") && modal_text.contains("Carbon → Helium"),
        "expected Carbon preset hint in modal:\n{modal_text}"
    );
    assert!(
        modal_text.contains("Preset · Tab for Team"),
        "expected preset footer hint in modal:\n{modal_text}"
    );

    // Narrow 40x24 terminal also renders cleanly without overflowing.
    let mut narrow = Terminal::new(TestBackend::new(40, 24)).unwrap();
    let mut narrow_ol = OverlayLayout::default();
    narrow
        .draw(|f| {
            narrow_ol = render_overlay(f, f.area(), &app);
        })
        .unwrap();
    assert!(narrow_ol.modal.width <= 40 && narrow_ol.modal.height <= 24);
    let nbuf = narrow.backend().buffer();
    let narrow_text: String = (narrow_ol.modal.y..narrow_ol.modal.y + narrow_ol.modal.height)
        .map(|y| {
            (narrow_ol.modal.x..narrow_ol.modal.x + narrow_ol.modal.width)
                .map(|x| nbuf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        narrow_text.contains("Orchestrator (Neon)"),
        "expected Neon preset in narrow modal:\n{narrow_text}"
    );
    assert!(
        narrow_text.contains("Preset · Tab Team"),
        "expected compact preset footer hint in narrow modal:\n{narrow_text}"
    );
}

#[test]
fn model_picker_renders_default_button_and_saved_star_wide_and_narrow() {
    use crate::bridge::protocol::{ModelInfo, ModelOptionChoice, OptionDescriptor};
    use crate::state::settings::HarnessDefaultModel;

    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.model = "gpt-6.2-sol".into();
    let reasoning = OptionDescriptor {
        id: "reasoning_effort".into(),
        label: "Effort".into(),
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
        ],
    };
    app.models = vec![
        ModelInfo {
            slug: "gpt-6.2-sol".into(),
            name: "GPT-6.2-Sol".into(),
            short_name: None,
            is_default: true,
            option_descriptors: vec![reasoning.clone()],
        },
        ModelInfo {
            slug: "gpt-6-luna".into(),
            name: "GPT-6-Luna".into(),
            short_name: None,
            is_default: false,
            option_descriptors: vec![reasoning],
        },
    ];
    app.settings.set_default_model(
        "codex",
        None,
        HarnessDefaultModel {
            model: "gpt-6-luna".into(),
            effort: Some("high".into()),
            speed: None,
        },
    );
    app.picker_effort = Some("medium".into());
    app.picker_speed = Some("ultrafast".into());
    app.overlay = Overlay::Picker(PickerTab::Model);

    for (w, h) in [(40u16, 24u16), (50, 24), (52, 24), (160, 50)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let mut ol = OverlayLayout::default();
        term.draw(|f| {
            ol = render_overlay(f, f.area(), &app);
        })
        .unwrap();
        let buf_text: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            buf_text.contains("★"),
            "expected ★ saved-default indicator at {w}x{h}"
        );
        assert!(
            !buf_text.contains("(default)"),
            "provider default tag leaked at {w}x{h}"
        );
        assert!(
            ol.hits
                .iter()
                .any(|hit| hit.hit == UiHit::OverlayApplyModel),
            "missing Apply hit at {w}x{h}"
        );
        assert!(
            ol.hits
                .iter()
                .any(|hit| hit.hit == UiHit::OverlaySetDefaultModel),
            "missing SetDefault hit at {w}x{h}"
        );
        let inner_r = ol.modal.x + ol.modal.width.saturating_sub(1);
        let inner_b = ol.modal.y + ol.modal.height.saturating_sub(1);
        for hit in &ol.hits {
            assert!(
                hit.area.x > ol.modal.x,
                "hit left out of bounds at {w}x{h}: {:?}",
                hit
            );
            assert!(
                hit.area.x + hit.area.width <= inner_r,
                "hit right out of bounds at {w}x{h}: {:?} vs inner_r={inner_r}",
                hit
            );
            assert!(
                hit.area.y + hit.area.height <= inner_b,
                "hit bottom out of bounds at {w}x{h}: {:?}",
                hit
            );
        }
    }
}

#[test]
fn message_actions_overlay_renders_fork_and_return_hits_within_bounds() {
    use crate::state::app::{MessageActionTarget, TurnState};

    let mut app = AppState::new(
        "/tmp/proj".into(),
        "antigravity".into(),
        "antigravity".into(),
    );
    let mut t1 = TurnState::new("t1".into(), "Add auth".into());
    t1.set_assistant_final("a1", "Added auth module");
    t1.completed = true;
    let mut t2 = TurnState::new("t2".into(), "Switch to OAuth".into());
    t2.set_assistant_final("a2", "Switched to OAuth");
    t2.completed = true;
    app.turns.push(t1);
    app.turns.push(t2);

    // User message on turn 2: Fork keeps 1 earlier turn, Return clears 1 turn.
    app.overlay = Overlay::MessageActions;
    app.message_action_target = Some(MessageActionTarget {
        turn_idx: 1,
        role: MessageRole::User,
    });
    for w in [44u16, 100] {
        let mut term = Terminal::new(TestBackend::new(w, 24)).unwrap();
        let mut ol = OverlayLayout::default();
        term.draw(|f| {
            ol = render_overlay(f, f.area(), &app);
        })
        .unwrap();
        let text: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            text.contains("Message Actions"),
            "missing modal title at w={w}"
        );
        assert!(
            text.contains("Fork from this message"),
            "missing Fork option at w={w}"
        );
        assert!(
            text.contains("Return to this message"),
            "missing Return option at w={w}"
        );
        assert!(
            text.contains("Rollback files"),
            "missing Rollback option at w={w}"
        );
        assert!(
            (text.contains("Return keeps files") && text.contains("Rollback reverts files"))
                || (text.contains("Return: context") && text.contains("Rollback: files")),
            "missing rollback/return distinction notice at w={w}"
        );
        assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlayItem(0)));
        assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlayItem(1)));
        assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlayItem(2)));
        let inner_r = ol.modal.x + ol.modal.width.saturating_sub(1);
        let inner_b = ol.modal.y + ol.modal.height.saturating_sub(1);
        for h in &ol.hits {
            assert!(h.area.x > ol.modal.x && h.area.x + h.area.width <= inner_r);
            assert!(h.area.y > ol.modal.y && h.area.y + h.area.height <= inner_b);
        }
    }

    // Latest assistant message: Return subtitle indicates nothing later to clear.
    app.message_action_target = Some(MessageActionTarget {
        turn_idx: 1,
        role: MessageRole::Assistant,
    });
    let mut term = Terminal::new(TestBackend::new(90, 24)).unwrap();
    term.draw(|f| {
        let _ = render_overlay(f, f.area(), &app);
    })
    .unwrap();
    let text: String = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("Already at latest message"));
}

#[test]
fn rollback_confirm_overlay_renders_both_steps_at_compact_and_wide_sizes() {
    use crate::state::app::{RollbackConfirmState, RollbackConfirmStep};

    let mut app = AppState::new(
        "/tmp/proj".into(),
        "antigravity".into(),
        "antigravity".into(),
    );
    app.overlay = Overlay::RollbackConfirm;

    for (step, include_outside, expected_title, expected_snippet) in [
        (
            RollbackConfirmStep::Review,
            false,
            "Rollback Files & Conversation",
            "[ ] Include recoverable files",
        ),
        (
            RollbackConfirmStep::Review,
            true,
            "Rollback Files & Conversation",
            "[x] Include recoverable files",
        ),
        (
            RollbackConfirmStep::ConfirmDestructive,
            false,
            "Confirm Destructive Rollback",
            "Uncommitted",
        ),
        (
            RollbackConfirmStep::ConfirmDestructive,
            true,
            "Confirm Destructive Rollback",
            "outside",
        ),
    ] {
        app.rollback_confirm = Some(RollbackConfirmState {
            session_id: "s1".into(),
            total_turns: 4,
            turns_to_drop: 2,
            restore_prompt: true,
            first_dropped_turn_id: Some("t3".into()),
            target_label: "Turn 3/4 · You".into(),
            target_preview: "Refactor the parser".into(),
            include_outside_repo: include_outside,
            step,
        });
        for (w, h) in [(40u16, 24u16), (160, 50)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut ol = OverlayLayout::default();
            term.draw(|f| {
                ol = render_overlay(f, f.area(), &app);
            })
            .unwrap();
            let text: String = term
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(
                text.contains(expected_title) || w == 40,
                "missing title {expected_title:?} at {w}x{h}"
            );
            assert!(
                text.contains(expected_snippet),
                "missing {expected_snippet:?} for {step:?} (outside={include_outside}) at {w}x{h}: {text}"
            );
            if step == RollbackConfirmStep::ConfirmDestructive {
                assert!(
                    text.contains("Uncommitted")
                        && text.contains("user edits")
                        && (text.contains("new files") || text.contains("New files")),
                    "final warning must mention uncommitted loss, user edits, and new files at {w}x{h}: {text}"
                );
            }
            assert!(ol.hits.iter().any(|hit| hit.hit == UiHit::OverlayItem(0)));
            assert!(ol.hits.iter().any(|hit| hit.hit == UiHit::OverlayItem(1)));
            assert!(ol.hits.iter().any(|hit| hit.hit == UiHit::OverlayItem(2)));
            let inner_r = ol.modal.x + ol.modal.width.saturating_sub(1);
            let inner_b = ol.modal.y + ol.modal.height.saturating_sub(1);
            for hit in &ol.hits {
                assert!(
                    hit.area.x > ol.modal.x && hit.area.x + hit.area.width <= inner_r,
                    "hit horizontal overflow at {w}x{h}: {hit:?} vs {:?}",
                    ol.modal
                );
                assert!(
                    hit.area.y > ol.modal.y && hit.area.y + hit.area.height <= inner_b,
                    "hit vertical overflow at {w}x{h}: {hit:?} vs {:?}",
                    ol.modal
                );
            }
        }
    }

    // Step 1's "Continue" (item 1) must not overlap Step 2's destructive confirm (item 2)
    // at either width, preventing accidental double-click confirmation.
    for (w, h) in [(40u16, 24u16), (160, 50)] {
        app.rollback_confirm.as_mut().unwrap().step = RollbackConfirmStep::Review;
        let mut term1 = Terminal::new(TestBackend::new(w, h)).unwrap();
        let mut ol1 = OverlayLayout::default();
        term1
            .draw(|f| {
                ol1 = render_overlay(f, f.area(), &app);
            })
            .unwrap();
        let step1_continue = ol1
            .hits
            .iter()
            .find(|hit| hit.hit == UiHit::OverlayItem(1))
            .unwrap()
            .area;

        app.rollback_confirm.as_mut().unwrap().step = RollbackConfirmStep::ConfirmDestructive;
        let mut term2 = Terminal::new(TestBackend::new(w, h)).unwrap();
        let mut ol2 = OverlayLayout::default();
        term2
            .draw(|f| {
                ol2 = render_overlay(f, f.area(), &app);
            })
            .unwrap();
        let step2_confirm = ol2
            .hits
            .iter()
            .find(|hit| hit.hit == UiHit::OverlayItem(2))
            .unwrap()
            .area;

        let overlaps_y = step1_continue.y < step2_confirm.y.saturating_add(step2_confirm.height)
            && step2_confirm.y < step1_continue.y.saturating_add(step1_continue.height);
        assert!(
            !overlaps_y,
            "Step 1 Continue ({step1_continue:?}) overlaps Step 2 Confirm ({step2_confirm:?}) at {w}x{h}"
        );
    }
}

#[test]
fn all_modals_size_compactly_with_margin_and_keep_hits_in_bounds() {
    use crate::state::app::{MessageActionTarget, TurnState};

    let render_at = |app: &AppState, w: u16, h: u16| -> (OverlayLayout, String) {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let mut ol = OverlayLayout::default();
        term.draw(|f| {
            ol = render_overlay(f, f.area(), app);
        })
        .unwrap();
        let inner_r = ol.modal.x + ol.modal.width.saturating_sub(1);
        let inner_b = ol.modal.y + ol.modal.height.saturating_sub(1);
        for hit in &ol.hits {
            assert!(
                hit.area.x > ol.modal.x && hit.area.x + hit.area.width <= inner_r,
                "hit horizontal overflow for {:?} at {w}x{h}: {:?} vs modal {:?}",
                app.overlay,
                hit,
                ol.modal
            );
            assert!(
                hit.area.y > ol.modal.y && hit.area.y + hit.area.height <= inner_b,
                "hit vertical overflow for {:?} at {w}x{h}: {:?} vs modal {:?}",
                app.overlay,
                hit,
                ol.modal
            );
        }
        let text: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        (ol, text)
    };

    let mut app = AppState::new(
        "/tmp/proj".into(),
        "antigravity".into(),
        "antigravity".into(),
    );
    app.session_id = "s-compact".into();
    app.title = "Compact Modals".into();
    app.model = "gemini-4-neon".into();
    app.used_tokens = Some(42_000);
    app.context_window = Some(200_000);
    app.auto_compact_threshold = Some(160_000);

    let mut t1 = TurnState::new("t1".into(), "Fix auth bug".into());
    t1.set_assistant_final("a1", "Fixed auth bug.");
    t1.completed = true;
    let mut t2 = TurnState::new("t2".into(), "Add unit tests".into());
    t2.set_assistant_final("a2", "Added unit tests.");
    t2.completed = true;
    app.turns.push(t1);
    app.turns.push(t2);

    app.resume_cache = vec![
        SessionIndexEntry {
            session_id: "s-101".into(),
            harness: "antigravity".into(),
            model: "gemini-4-neon".into(),
            cwd: "/tmp/proj".into(),
            title: "Compact modals".into(),
            updated_at: 1,
            turn_count: 3,
            ..Default::default()
        },
        SessionIndexEntry {
            session_id: "s-102".into(),
            harness: "codex".into(),
            model: "gpt-5".into(),
            cwd: "/tmp/proj".into(),
            title: "Refactor bridge".into(),
            updated_at: 2,
            turn_count: 5,
            ..Default::default()
        },
        SessionIndexEntry {
            session_id: "s-103".into(),
            harness: "claudeAgent".into(),
            model: "claude-opus-4-6".into(),
            cwd: "/tmp/other-worktree".into(),
            title: "Hidden cross-folder session".into(),
            updated_at: 3,
            turn_count: 2,
            ..Default::default()
        },
    ];

    // 1. Harness switcher: snug around 10 harnesses with icons & dividers (and shrinks when filtered).
    app.overlay = Overlay::Picker(PickerTab::Harness);
    app.overlay_query.clear();
    let (ol, _) = render_at(&app, 160, 50);
    assert!(
        ol.modal.width <= 62,
        "harness width too large: {}",
        ol.modal.width
    );
    assert_eq!(
        ol.modal.height, 18,
        "harness should fit 10 items + 8 chrome"
    );
    app.overlay_query = "codex".into();
    let (ol_filt, _) = render_at(&app, 160, 50);
    assert_eq!(
        ol_filt.modal.height, 9,
        "filtered harness should shrink to 1 item + 8 chrome"
    );
    render_at(&app, 40, 24);
    app.overlay_query.clear();

    // 2. Help: compact width and shrinks when filtered.
    app.overlay = Overlay::Help;
    let (ol, _) = render_at(&app, 160, 50);
    assert!(
        ol.modal.width <= 68,
        "help width too large: {}",
        ol.modal.width
    );
    assert!(
        ol.modal.height <= 36,
        "help height too large: {}",
        ol.modal.height
    );
    app.overlay_query = "Ctrl+D".into();
    let (ol_filt, _) = render_at(&app, 160, 50);
    assert_eq!(
        ol_filt.modal.height, 7,
        "filtered help (1 item) should shrink to 7 rows"
    );
    render_at(&app, 40, 24);
    app.overlay_query.clear();

    // 3. Settings: tabbed (General + Shortcuts), compact height & width with wrapped description.
    app.overlay = Overlay::Settings;
    app.settings_tab = SettingsTab::General;
    let (ol, txt) = render_at(&app, 160, 50);
    assert!(
        ol.modal.width <= 68,
        "settings width too large: {}",
        ol.modal.width
    );
    assert!(
        ol.modal.height <= 26,
        "settings height too large: {}",
        ol.modal.height
    );
    assert!(txt.contains("General") && txt.contains("Shortcuts"));
    assert!(txt.contains("What new sessions may do without asking"));
    assert!(
        ol.hits
            .iter()
            .any(|h| h.hit == UiHit::OverlaySettingsTab(SettingsTab::Shortcuts)),
        "missing clickable Shortcuts tab hit"
    );
    app.overlay_query = "nonexistent-setting".into();
    let (ol_empty, _) = render_at(&app, 160, 50);
    assert_eq!(
        ol_empty.modal.height, 8,
        "empty settings filter should shrink to 8 rows"
    );
    render_at(&app, 40, 24);
    app.overlay_query.clear();

    // Shortcuts tab lists builtins + /commands and shows capture banner when recording.
    app.settings_tab = SettingsTab::Shortcuts;
    app.slash_commands
        .push(crate::bridge::protocol::SlashCommandInfo {
            name: "review".into(),
            description: Some("Review local diff".into()),
            hint: None,
            offered: true,
            tier: 3,
            source: Some("provider".into()),
            badge: Some("codex".into()),
        });
    let (ol_sc, txt_sc) = render_at(&app, 160, 50);
    assert!(
        ol_sc.modal.width <= 68,
        "shortcuts width too large: {}",
        ol_sc.modal.width
    );
    assert!(
        txt_sc.contains("Switch harness"),
        "missing builtin action in Shortcuts tab: {txt_sc:?}"
    );
    app.overlay_query = "/review".into();
    let (_, txt_rev) = render_at(&app, 160, 50);
    assert!(
        txt_rev.contains("/review"),
        "provider /command missing from Shortcuts tab: {txt_rev:?}"
    );
    app.settings_capturing_shortcut = Some("/review".into());
    let (_, txt_cap) = render_at(&app, 160, 50);
    assert!(
        txt_cap.contains("Recording shortcut for /review"),
        "missing capture banner: {txt_cap:?}"
    );
    assert!(
        txt_cap.contains("[Press key…]"),
        "missing capturing badge: {txt_cap:?}"
    );
    app.settings_capturing_shortcut = None;
    app.overlay_query.clear();
    app.settings_tab = SettingsTab::General;

    // 5. Status: compact width and snug vertical height.
    app.overlay = Overlay::Status;
    app.overlay_data = json!({
        "daemon": { "pid": 4242, "uptimeMs": 65_000, "activeSessions": 1, "warmHarnesses": 1, "reapedSessions": 0, "loadedDrivers": ["antigravity"] },
        "auth": { "driver": "antigravity", "auth": { "status": "authenticated" } }
    });
    let (ol, _) = render_at(&app, 160, 50);
    assert!(
        ol.modal.width <= 76,
        "status width too large: {}",
        ol.modal.width
    );
    assert!(
        ol.modal.height <= 26,
        "status height too large: {}",
        ol.modal.height
    );
    render_at(&app, 40, 24);

    // 6. Context: compact width and snug height.
    app.overlay = Overlay::Context;
    let (ol, _) = render_at(&app, 160, 50);
    assert!(
        ol.modal.width <= 68,
        "context width too large: {}",
        ol.modal.width
    );
    assert!(
        ol.modal.height <= 22,
        "context height too large: {}",
        ol.modal.height
    );
    render_at(&app, 40, 24);

    // 7. Resume: airy 2-line cards for 2 entries (5 card rows + 4 inner chrome + 2 borders = 11 rows).
    app.overlay = Overlay::Resume;
    let (ol, res_txt) = render_at(&app, 160, 50);
    assert!(
        ol.modal.width <= 86,
        "resume width too large: {}",
        ol.modal.width
    );
    assert_eq!(
        ol.modal.height, 11,
        "resume with 2 card entries should be 11 rows"
    );
    assert!(
        res_txt.contains("✦"),
        "non-kitty resume should render Antigravity fallback glyph: {res_txt}"
    );
    assert!(
        res_txt.contains("◈"),
        "non-kitty resume should render Codex fallback glyph: {res_txt}"
    );
    assert!(
        res_txt.contains("Compact modals"),
        "missing session title: {res_txt}"
    );
    assert!(
        res_txt.contains("Refactor bridge"),
        "missing second session title: {res_txt}"
    );
    assert!(
        !res_txt.contains("Hidden cross-folder"),
        "other folder/worktree session must be hidden: {res_txt}"
    );
    assert!(
        !res_txt.contains("(s-101)"),
        "session id should not clutter card rows: {res_txt}"
    );
    render_at(&app, 40, 24);

    // 8. Turn jump: snug to 2 turns (2 rows + 6 chrome = 8 rows).
    app.overlay = Overlay::TurnJump;
    let (ol, _) = render_at(&app, 160, 50);
    assert!(
        ol.modal.width <= 60,
        "turn jump width too large: {}",
        ol.modal.width
    );
    assert_eq!(
        ol.modal.height, 8,
        "turn jump with 2 turns should be 8 rows"
    );
    render_at(&app, 40, 24);

    // 9. MCP: snug to 2 servers (2 rows + 6 chrome = 8 rows).
    app.overlay = Overlay::Mcp;
    app.overlay_data = json!({
        "servers": [
            { "name": "t3-code", "enabled": true, "deferred": false, "sources": ["global"] },
            { "name": "hypr-computer", "enabled": true, "deferred": true, "sources": ["global"] }
        ]
    });
    let (ol, _) = render_at(&app, 160, 50);
    assert!(
        ol.modal.width <= 60,
        "mcp width too large: {}",
        ol.modal.width
    );
    assert_eq!(ol.modal.height, 8, "mcp with 2 servers should be 8 rows");
    render_at(&app, 40, 24);

    // 10. Skills: rich table + inspector + narrow fallback.
    app.overlay = Overlay::Skills;
    app.overlay_data = json!({
        "homeDir": "/home/test",
        "skills": [
            {
                "id": "global:omarchy",
                "name": "omarchy",
                "description": "Customize Omarchy desktop",
                "source": "omarchy",
                "origin": "omarchy",
                "scope": "system",
                "dirPath": "/usr/share/omarchy/default/agents/skills/omarchy",
                "usageCount": 161,
                "usageSessions": 102,
                "lastUsed": "2026-12-23T09:38:44Z",
                "canDelete": true,
                "deleteLabel": "Unlink system symlinks",
                "canDedup": false,
                "updateKind": "system",
                "version": "system"
            },
            {
                "id": "global:godot-master",
                "name": "godot-master",
                "description": "Godot 4.7+ game library",
                "source": "codex",
                "origin": "codex",
                "scope": "global",
                "dirPath": "/home/test/.codex/skills/godot-master",
                "usageCount": 20,
                "usageSessions": 11,
                "lastUsed": "2026-12-22T16:43:09Z",
                "canDelete": true,
                "deleteLabel": "Delete skill",
                "canDedup": true,
                "dedupTarget": "/home/test/.agents/skills/godot-master",
                "dedupReason": "move codex → .agents",
                "updateKind": "skills-cli",
                "remoteSource": "thedivergentai/gd-agentic-skills",
                "version": "abc1234",
                "updateAvailable": true,
                "latestVersion": "def5678"
            }
        ]
    });
    let (ol, skills_txt) = render_at(&app, 160, 50);
    assert!(
        ol.modal.width <= 114,
        "skills width too large: {}",
        ol.modal.width
    );
    assert!(
        ol.modal.height <= 14,
        "skills with 2 items should be compact: {}",
        ol.modal.height
    );
    assert!(skills_txt.contains("omarchy") && skills_txt.contains("161"));
    assert!(skills_txt.contains("godot-master") && skills_txt.contains("→.agents"));
    render_at(&app, 40, 24);

    // 11. MessageActions: compact width & 15-row height (with dividers and 3 options).
    app.overlay = Overlay::MessageActions;
    app.message_action_target = Some(MessageActionTarget {
        turn_idx: 1,
        role: MessageRole::Assistant,
    });
    let (ol, _) = render_at(&app, 160, 50);
    assert!(
        ol.modal.width <= 72,
        "message actions width too large: {}",
        ol.modal.width
    );
    assert!(
        ol.modal.height <= 17,
        "message actions height too large: {}",
        ol.modal.height
    );
    render_at(&app, 40, 24);

    // 11b. RollbackConfirm: both steps compact at 160x50 and 40x24.
    app.overlay = Overlay::RollbackConfirm;
    for step in [
        crate::state::app::RollbackConfirmStep::Review,
        crate::state::app::RollbackConfirmStep::ConfirmDestructive,
    ] {
        app.rollback_confirm = Some(crate::state::app::RollbackConfirmState {
            session_id: "s1".into(),
            total_turns: 3,
            turns_to_drop: 1,
            restore_prompt: true,
            first_dropped_turn_id: Some("t3".into()),
            target_label: "Turn 3/3 · You".into(),
            target_preview: "Edit files".into(),
            include_outside_repo: false,
            step,
        });
        let (ol, _) = render_at(&app, 160, 50);
        assert!(
            ol.modal.width <= 74,
            "rollback confirm width too large: {}",
            ol.modal.width
        );
        assert!(
            ol.modal.height <= 18,
            "rollback confirm height too large: {}",
            ol.modal.height
        );
        render_at(&app, 40, 24);
    }

    // 12. DocDiff: small diff stays small; large diff expands up to 88%x86%.
    app.overlay = Overlay::DocDiff;
    app.doc_title = "git diff".into();
    app.doc_is_diff = true;
    app.doc_content = "@@ -1,2 +1,2 @@\n-old line\n+new line\n".into();
    let (ol_small, _) = render_at(&app, 160, 50);
    assert!(
        ol_small.modal.width <= 54,
        "small diff width too large: {}",
        ol_small.modal.width
    );
    assert!(
        ol_small.modal.height <= 10,
        "small diff height too large: {}",
        ol_small.modal.height
    );
    app.doc_content = (0..80)
        .map(|i| format!("+line {i:02}: {}", "x".repeat(120)))
        .collect::<Vec<_>>()
        .join("\n");
    let (ol_big, _) = render_at(&app, 160, 50);
    assert!(
        ol_big.modal.width >= 130,
        "large diff should expand wide, got {}",
        ol_big.modal.width
    );
    assert!(
        ol_big.modal.height >= 40,
        "large diff should expand tall, got {}",
        ol_big.modal.height
    );
    render_at(&app, 40, 24);
}

#[test]
fn resume_overlay_emits_kitty_icons_and_falls_back_cleanly() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut app = AppState::new(
        "/home/user/eixo".into(),
        "antigravity".into(),
        "antigravity".into(),
    );
    app.session_id = "s-101".into();
    app.overlay = Overlay::Resume;
    app.resume_cache = vec![
        SessionIndexEntry {
            session_id: "s-101".into(),
            harness: "antigravity".into(),
            model: "gemini-4-neon".into(),
            effort: Some("high".into()),
            cwd: "/home/user/eixo".into(),
            title: "Redesign resume overlay".into(),
            updated_at: now.saturating_sub(120),
            turn_count: 4,
            ..Default::default()
        },
        SessionIndexEntry {
            session_id: "s-102".into(),
            harness: "claudeAgent".into(),
            model: "claude-opus-4-6".into(),
            speed: Some("fast".into()),
            cwd: "/home/user/eixo".into(),
            title: "Refactor auth flow".into(),
            updated_at: now.saturating_sub(7_200),
            turn_count: 1,
            ..Default::default()
        },
        SessionIndexEntry {
            session_id: "s-103".into(),
            harness: "codex".into(),
            model: "gpt-5".into(),
            cwd: "/home/user/eixo-wt".into(),
            title: "Other worktree session".into(),
            updated_at: now.saturating_sub(60),
            turn_count: 2,
            ..Default::default()
        },
    ];

    let render_buf_text = |buf: &ratatui::buffer::Buffer| -> String {
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    };

    // 1) Kitty-enabled mode: emits inline PNG slots (with allow_when_overlay) and reserves blank icon cells.
    let mut kitty_ol = OverlayLayout::default();
    let backend = TestBackend::new(100, 32);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| {
        kitty_ol = render_overlay_with_kitty(f, f.area(), &app, true);
    })
    .unwrap();
    let kitty_txt = render_buf_text(term.backend().buffer());
    assert_eq!(
        kitty_ol.media.len(),
        2,
        "expected 2 Kitty harness icon slots"
    );
    assert!(
        kitty_ol.media.iter().all(|m| m.allow_when_overlay),
        "resume icons must remain visible over modal"
    );
    assert!(
        kitty_ol.media.iter().all(|m| m.rows == 2),
        "2-line resume cards should center icons over 2 rows"
    );
    assert!(
        matches!(
            kitty_ol.media[0].kind,
            crate::ui::timeline::VisibleMediaKind::InlinePng {
                key: "icon:antigravity",
                centered_2row: true,
                ..
            }
        ),
        "first icon should be centered 2-row antigravity PNG"
    );
    assert!(
        matches!(
            kitty_ol.media[1].kind,
            crate::ui::timeline::VisibleMediaKind::InlinePng {
                key: "icon:claude:dark",
                centered_2row: true,
                ..
            }
        ),
        "second icon should be centered 2-row claude dark PNG"
    );
    assert!(
        kitty_txt.contains("● active"),
        "active session badge missing: {kitty_txt}"
    );
    assert!(
        kitty_txt.contains("2m ago"),
        "relative timestamp missing: {kitty_txt}"
    );
    assert!(
        kitty_txt.contains("2h ago"),
        "second relative timestamp missing: {kitty_txt}"
    );
    assert!(
        kitty_txt.contains("4 turns") && kitty_txt.contains("1 turn"),
        "turn counts missing: {kitty_txt}"
    );
    assert!(
        !kitty_txt.contains("eixo"),
        "same-workspace cwd should be omitted to reduce clutter: {kitty_txt}"
    );
    assert!(
        !kitty_txt.contains("Other worktree session"),
        "other worktree session must be excluded: {kitty_txt}"
    );
    assert!(
        !kitty_txt.contains('✦') && !kitty_txt.contains('✳'),
        "Kitty mode should not print fallback glyphs: {kitty_txt}"
    );
    // Card hits should span 2 rows each.
    assert!(kitty_ol
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlayItem(0) && h.area.height == 2));
    assert!(kitty_ol
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlayItem(1) && h.area.height == 2));

    // Moving selection changes redraw_tag so Kitty cleanly repaints icons over updated card bg.
    let first_tag_0 = kitty_ol.media[0].redraw_tag;
    app.overlay_selected = 1;
    let mut kitty_ol2 = OverlayLayout::default();
    term.draw(|f| {
        kitty_ol2 = render_overlay_with_kitty(f, f.area(), &app, true);
    })
    .unwrap();
    assert_ne!(
        kitty_ol2.media[0].redraw_tag, first_tag_0,
        "selection change must update redraw_tag"
    );

    // 2) Non-Kitty fallback mode: no media slots, renders crisp Unicode harness icons instead.
    app.overlay_selected = 0;
    let mut fallback_ol = OverlayLayout::default();
    term.draw(|f| {
        fallback_ol = render_overlay_with_kitty(f, f.area(), &app, false);
    })
    .unwrap();
    let fallback_txt = render_buf_text(term.backend().buffer());
    assert!(
        fallback_ol.media.is_empty(),
        "non-Kitty mode must not emit Kitty slots"
    );
    assert!(
        fallback_txt.contains('✦'),
        "missing Antigravity fallback icon: {fallback_txt}"
    );
    assert!(
        fallback_txt.contains('✳'),
        "missing Claude fallback icon: {fallback_txt}"
    );

    // 3) Multi-token filter matches across model, harness display name, and title.
    app.overlay_query = "claude opus".into();
    let filtered = filtered_resume_entries(&app);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].session_id, "s-102");
}

#[test]
fn harness_switcher_emits_kitty_icons_and_unicode_fallback() {
    let mut app = AppState::new(
        "/tmp/proj".into(),
        "antigravity".into(),
        "antigravity".into(),
    );
    app.overlay = Overlay::Picker(PickerTab::Harness);
    let render_buf_text = |buf: &ratatui::buffer::Buffer| -> String {
        buf.content().iter().map(|c| c.symbol()).collect()
    };

    let mut term = Terminal::new(TestBackend::new(100, 32)).unwrap();
    let mut kitty_ol = OverlayLayout::default();
    term.draw(|f| {
        kitty_ol = render_overlay_with_kitty(f, f.area(), &app, true);
    })
    .unwrap();
    let kitty_txt = render_buf_text(term.backend().buffer());
    assert_eq!(
        kitty_ol.media.len(),
        HARNESS_LIST.len(),
        "every visible harness should emit a Kitty icon"
    );
    assert!(kitty_ol
        .media
        .iter()
        .all(|m| m.allow_when_overlay && m.rows == 1));
    assert!(
        matches!(
            kitty_ol.media[0].kind,
            crate::ui::timeline::VisibleMediaKind::InlinePng {
                key: "icon:antigravity",
                centered_2row: false,
                ..
            }
        ),
        "first harness icon should be inline 1-row antigravity PNG"
    );
    assert!(
        kitty_txt.contains("● active"),
        "active harness should show green active pill: {kitty_txt}"
    );
    assert!(
        !kitty_txt.contains('✦') && !kitty_txt.contains('◈'),
        "Kitty mode must not print fallback glyphs"
    );

    let mut fallback_ol = OverlayLayout::default();
    term.draw(|f| {
        fallback_ol = render_overlay_with_kitty(f, f.area(), &app, false);
    })
    .unwrap();
    let fallback_txt = render_buf_text(term.backend().buffer());
    assert!(fallback_ol.media.is_empty());
    assert!(fallback_txt.contains('✦') && fallback_txt.contains('✳') && fallback_txt.contains('◈'));
}

#[test]
fn skills_overlay_supports_sorting_filtering_and_confirm_dialogs() {
    let mut app = AppState::new(
        "/tmp/eixo".into(),
        "antigravity".into(),
        "antigravity".into(),
    );
    app.overlay = Overlay::Skills;
    app.overlay_data = json!({
        "homeDir": "/home/u",
        "usageMeta": { "cachedFiles": 42, "scanning": false },
        "skills": [
            {
                "id": "global:ponytail",
                "name": "ponytail",
                "description": "Simplest working solution",
                "source": "agents",
                "origin": "agents",
                "scope": "global",
                "dirPath": "/home/u/.agents/skills/ponytail",
                "linkedHarnesses": ["agents", "claude"],
                "usageCount": 445,
                "usageSessions": 169,
                "lastUsed": "2026-12-22T21:36:38Z",
                "usageByHarness": { "codex": 410, "agy-cli": 26, "claude": 9 },
                "canDelete": true,
                "deleteLabel": "Delete skill",
                "deletePlan": [
                    { "op": "unlink", "from": "/home/u/.claude/skills/ponytail" },
                    { "op": "remove_dir", "from": "/home/u/.agents/skills/ponytail" }
                ],
                "canDedup": false,
                "updateKind": "none"
            },
            {
                "id": "global:godot-master",
                "name": "godot-master",
                "description": "Godot 4.7+ workflows",
                "source": "codex",
                "origin": "codex",
                "scope": "global",
                "dirPath": "/home/u/.codex/skills/godot-master",
                "linkedHarnesses": ["codex"],
                "usageCount": 20,
                "usageSessions": 11,
                "lastUsed": "2026-12-22T16:43:09Z",
                "canDelete": true,
                "deleteLabel": "Delete skill",
                "canDedup": true,
                "dedupTarget": "/home/u/.agents/skills/godot-master",
                "dedupReason": "move codex → .agents",
                "dedupPlan": [
                    { "op": "move", "from": "/home/u/.codex/skills/godot-master", "to": "/home/u/.agents/skills/godot-master" },
                    { "op": "symlink", "from": "/home/u/.codex/skills/godot-master", "to": "/home/u/.agents/skills/godot-master" }
                ],
                "updateKind": "skills-cli",
                "remoteSource": "thedivergentai/gd-agentic-skills",
                "version": "abc1234",
                "updateAvailable": true,
                "latestVersion": "def5678",
                "updateStatus": "outdated"
            },
            {
                "id": "global:defuddle",
                "name": "defuddle",
                "description": "HTML to Markdown",
                "source": "agents",
                "origin": "agents",
                "scope": "global",
                "dirPath": "/home/u/.agents/skills/defuddle",
                "linkedHarnesses": ["agents", "claude"],
                "usageCount": 0,
                "usageSessions": 0,
                "canDelete": true,
                "deleteLabel": "Delete skill",
                "canDedup": false,
                "updateKind": "none"
            }
        ]
    });

    let render_at = |state: &AppState, width: u16, height: u16| -> (OverlayLayout, String) {
        let backend = TestBackend::new(width, height);
        let mut term = Terminal::new(backend).unwrap();
        let mut ol = OverlayLayout::default();
        term.draw(|f| {
            ol = render_overlay(f, f.area(), state);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let mut txt = String::new();
        for y in 0..height {
            for x in 0..width {
                txt.push_str(buf[(x, y)].symbol());
            }
            txt.push('\n');
        }
        (ol, txt)
    };

    // Default UsesDesc: ponytail (445) -> godot-master (20) -> defuddle (0)
    let views = filtered_skill_views(&app);
    assert_eq!(
        views.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        vec!["ponytail", "godot-master", "defuddle"]
    );

    // Cleanup sort prioritizes can_dedup first, then unused, then heavily used!
    app.skills_sort = SkillSortMode::Cleanup;
    let cleanup = filtered_skill_views(&app);
    assert_eq!(
        cleanup.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        vec!["godot-master", "defuddle", "ponytail"]
    );

    // Smart filter tokens: unused / dup / outdated
    app.overlay_query = "unused".into();
    assert_eq!(
        filtered_skill_views(&app)
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["defuddle"]
    );
    app.overlay_query = "dup".into();
    assert_eq!(
        filtered_skill_views(&app)
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["godot-master"]
    );
    app.overlay_query = "outdated".into();
    assert_eq!(
        filtered_skill_views(&app)
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["godot-master"]
    );
    app.overlay_query.clear();

    // Wide render shows local cache badge, linked harness, update badge, and clickable hits
    app.skills_sort = SkillSortMode::UsesDesc;
    let (ol, txt) = render_at(&app, 140, 40);
    assert!(
        txt.contains("42 logs cached"),
        "expected local cache badge: {txt}"
    );
    assert!(
        txt.contains("agents (+claude)"),
        "expected linked harness badge: {txt}"
    );
    assert!(
        txt.contains("↑ def5678"),
        "expected update available badge: {txt}"
    );
    assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlaySkillDelete));
    assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlaySkillDedup));
    assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlaySkillUpdate));
    assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlaySkillSort));

    // Delete confirm dialog renders OK/Cancel buttons and exact steps
    app.skills_confirm = Some(crate::state::app::SkillConfirmState {
        skill_id: "global:ponytail".into(),
        skill_name: "ponytail".into(),
        kind: SkillConfirmKind::Delete,
        ok_focused: false,
    });
    let (ol_del, del_txt) = render_at(&app, 140, 40);
    assert!(
        del_txt.contains("OK · Delete") && del_txt.contains("Cancel"),
        "missing confirm buttons: {del_txt}"
    );
    assert!(
        del_txt.contains("REMOVE") && del_txt.contains("UNLINK"),
        "missing delete plan steps: {del_txt}"
    );
    assert!(ol_del
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlaySkillConfirmOk));
    assert!(ol_del
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlaySkillConfirmCancel));

    // Dedup confirm dialog renders MOVE/LINK plan
    app.skills_confirm = Some(crate::state::app::SkillConfirmState {
        skill_id: "global:godot-master".into(),
        skill_name: "godot-master".into(),
        kind: SkillConfirmKind::Dedup {
            target_global: true,
        },
        ok_focused: true,
    });
    let (_, dedup_txt) = render_at(&app, 140, 40);
    assert!(
        dedup_txt.contains("Dedup → .agents"),
        "missing dedup title: {dedup_txt}"
    );
    assert!(
        dedup_txt.contains("MOVE") && dedup_txt.contains("LINK"),
        "missing dedup steps: {dedup_txt}"
    );

    // Narrow 40x24 terminal keeps all hits inside modal bounds
    let (ol_narrow, _) = render_at(&app, 40, 24);
    for h in &ol_narrow.hits {
        assert!(
            h.area.x >= ol_narrow.modal.x
                && h.area.x + h.area.width <= ol_narrow.modal.x + ol_narrow.modal.width
        );
        assert!(
            h.area.y >= ol_narrow.modal.y
                && h.area.y + h.area.height <= ol_narrow.modal.y + ol_narrow.modal.height
        );
    }

    // format_skill_last_used helper coverage
    let now = parse_rfc3339_utc_secs("2026-12-23T15:00:00Z").unwrap();
    assert_eq!(format_skill_last_used(None, now), "Never");
    assert_eq!(
        format_skill_last_used(Some("2026-12-23T14:59:30Z"), now),
        "Just now"
    );
    assert_eq!(
        format_skill_last_used(Some("2026-12-23T14:40:00Z"), now),
        "20m ago"
    );
    assert_eq!(
        format_skill_last_used(Some("2026-12-23T12:00:00Z"), now),
        "3h ago"
    );
    assert_eq!(
        format_skill_last_used(Some("2026-12-20T15:00:00Z"), now),
        "3d ago"
    );
    assert_eq!(
        format_skill_last_used(Some("2026-12-01T15:00:00Z"), now),
        "Dec  1"
    );

    // Harness-internal hiding: claude-synced and cursor-builtin hidden in antigravity,
    // visible when toggled or when their respective harness is active!
    app.skills_confirm = None;
    app.overlay_data = json!({
        "homeDir": "/home/u",
        "activeHarness": "antigravity",
        "skills": [
            {
                "id": "global:unslop",
                "name": "unslop",
                "origin": "codex",
                "scope": "global",
                "harnessManaged": false,
                "canDedup": true,
                "dedupReason": "move codex → .agents",
                "usageCount": 50
            },
            {
                "id": "global:docx",
                "name": "docx",
                "origin": "claude-synced",
                "scope": "global",
                "harnessScope": "claude",
                "harnessManaged": true,
                "canDedup": false,
                "usageCount": 0
            },
            {
                "id": "global:autopilot",
                "name": "autopilot",
                "origin": "cursor-builtin",
                "scope": "builtin",
                "harnessScope": "cursor",
                "harnessManaged": true,
                "canDedup": false,
                "usageCount": 0
            },
            {
                "id": "global:legacy-cursor-skill",
                "name": "legacy-cursor-skill",
                "origin": "cursor-builtin",
                "scope": "global",
                "canDedup": false,
                "usageCount": 0
            }
        ]
    });
    assert_eq!(hidden_other_harness_skill_count(&app), 3);
    let vis_default = filtered_skill_views(&app);
    assert_eq!(
        vis_default
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["unslop"]
    );
    let (ol_hid, hid_txt) = render_at(&app, 140, 40);
    assert!(
        hid_txt.contains("+3 hidden"),
        "expected hidden pill: {hid_txt}"
    );
    assert!(
        hid_txt.contains("[M dedup all]"),
        "expected dedup all button: {hid_txt}"
    );
    assert!(ol_hid
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlaySkillToggleHidden));
    assert!(ol_hid
        .hits
        .iter()
        .any(|h| h.hit == UiHit::OverlaySkillDedupAll));

    // When Cursor is active, cursor-builtin skills are visible while claude-synced stays hidden
    app.overlay_data["activeHarness"] = json!("cursor");
    assert_eq!(hidden_other_harness_skill_count(&app), 1);
    let vis_cursor = filtered_skill_views(&app);
    assert_eq!(
        vis_cursor
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["unslop", "autopilot", "legacy-cursor-skill"]
    );
    app.overlay_data["activeHarness"] = json!("antigravity");

    // Toggling show_other_harness_internal reveals all harness-internal skills
    app.skills_show_other_harness_internal = true;
    let vis_all = filtered_skill_views(&app);
    assert_eq!(vis_all.len(), 4);

    // DedupAll confirm dialog renders cleanly
    app.skills_confirm = Some(crate::state::app::SkillConfirmState {
        skill_id: String::new(),
        skill_name: "1 skills".into(),
        kind: SkillConfirmKind::DedupAll,
        ok_focused: true,
    });
    let (_, all_txt) = render_at(&app, 140, 40);
    assert!(
        all_txt.contains("Dedup All → .agents"),
        "missing Dedup All title: {all_txt}"
    );
    assert!(
        all_txt.contains("OK · Dedup All"),
        "missing OK · Dedup All button: {all_txt}"
    );

    // Scope tabs: all | project | native | global
    app.skills_confirm = None;
    app.skills_show_other_harness_internal = false;
    app.overlay_data = json!({
        "homeDir": "/home/u",
        "activeHarness": "antigravity",
        "skills": [
            {
                "id": "local:repo-tool",
                "name": "repo-tool",
                "origin": "project:agents",
                "scope": "local",
                "usageCount": 12
            },
            {
                "id": "builtin:agy-guide",
                "name": "agy-guide",
                "origin": "builtin",
                "scope": "builtin",
                "harnessScope": "antigravity",
                "harnessManaged": true,
                "usageCount": 9
            },
            {
                "id": "global:omarchy",
                "name": "omarchy",
                "origin": "omarchy",
                "scope": "system",
                "usageCount": 5
            },
            {
                "id": "global:ponytail",
                "name": "ponytail",
                "origin": "agents",
                "scope": "global",
                "usageCount": 40
            }
        ]
    });
    app.skills_scope_tab = SkillScopeTab::All;
    assert_eq!(filtered_skill_views(&app).len(), 4);
    let (ol_tabs, tabs_txt) = render_at(&app, 140, 40);
    assert!(tabs_txt.contains("all 4"), "expected all count: {tabs_txt}");
    assert!(
        tabs_txt.contains("project 1"),
        "expected project count: {tabs_txt}"
    );
    assert!(
        tabs_txt.contains("native 2"),
        "expected native count: {tabs_txt}"
    );
    assert!(
        tabs_txt.contains("global 1"),
        "expected global count: {tabs_txt}"
    );
    for tab in SkillScopeTab::ALL_TABS {
        assert!(
            ol_tabs
                .hits
                .iter()
                .any(|h| h.hit == UiHit::OverlaySkillScopeTab(tab)),
            "missing click hit for tab {:?}",
            tab
        );
    }

    app.skills_scope_tab = SkillScopeTab::Project;
    assert_eq!(
        filtered_skill_views(&app)
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["repo-tool"]
    );
    app.skills_scope_tab = SkillScopeTab::Native;
    assert_eq!(
        filtered_skill_views(&app)
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["agy-guide", "omarchy"]
    );
    app.skills_scope_tab = SkillScopeTab::Global;
    assert_eq!(
        filtered_skill_views(&app)
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["ponytail"]
    );

    // Narrow 40x24 terminal keeps all 4 scope tab hits clamped inside modal
    let (ol_tabs_narrow, narrow_tabs_txt) = render_at(&app, 40, 24);
    assert!(narrow_tabs_txt.contains("all") && narrow_tabs_txt.contains("global"));
    for tab in SkillScopeTab::ALL_TABS {
        assert!(
            ol_tabs_narrow
                .hits
                .iter()
                .any(|h| h.hit == UiHit::OverlaySkillScopeTab(tab)),
            "missing narrow click hit for tab {:?}",
            tab
        );
    }
    for h in &ol_tabs_narrow.hits {
        assert!(
            h.area.x >= ol_tabs_narrow.modal.x
                && h.area.x + h.area.width <= ol_tabs_narrow.modal.x + ol_tabs_narrow.modal.width
        );
        assert!(
            h.area.y >= ol_tabs_narrow.modal.y
                && h.area.y + h.area.height <= ol_tabs_narrow.modal.y + ol_tabs_narrow.modal.height
        );
    }
}

#[test]
fn unified_doc_viewer_renders_markdown_media_url_and_directory_with_clickable_controls() {
    let render_at = |state: &AppState, w: u16, h: u16| -> (OverlayLayout, String) {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut ol = OverlayLayout::default();
        terminal
            .draw(|f| {
                ol = render_overlay(f, f.area(), state);
            })
            .unwrap();
        for hr in &ol.hits {
            assert!(
                hr.area.x >= ol.modal.x
                    && hr.area.y >= ol.modal.y
                    && hr.area.x + hr.area.width <= ol.modal.x + ol.modal.width
                    && hr.area.y + hr.area.height <= ol.modal.y + ol.modal.height,
                "hit {:?} escaped modal {:?} at {w}x{h}",
                hr.area,
                ol.modal
            );
        }
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..h {
            for x in 0..w {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        (ol, out)
    };

    let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
    app.overlay = Overlay::DocDiff;

    // 1. Markdown doc with clickable link:
    //    - Remote session (tui_modal): hides the external open button by default.
    //    - Local session (host_os): keeps the [o Open] / [o] button.
    //    - Remote session with open_hook configured: shows [o Hook].
    app.doc_title = "README.md".into();
    app.doc_path = Some("/tmp/README.md".into());
    app.doc_mode = DocViewerMode::Markdown;
    app.doc_content = "# Hello\n\nCheck [Rust](https://www.rust-lang.org) now.\n".into();

    app.settings.open_fallback = "tui_modal".into();
    for (w, h) in [(160u16, 50u16), (40u16, 24u16)] {
        let (ol, txt) = render_at(&app, w, h);
        assert!(ol.hits.iter().any(|r| r.hit == UiHit::OverlayCopyDoc));
        assert!(
            !ol.hits
                .iter()
                .any(|r| r.hit == UiHit::OverlayOpenDocExternal),
            "remote session without open_hook must hide open button at {w}x{h}"
        );
        assert!(!txt.contains("[o Open]") && !txt.contains("[o Hook]"));
        assert!(ol.hits.iter().any(|r| r.hit == UiHit::OverlayClose));
        assert!(
            ol.hits
                .iter()
                .any(|r| r.hit == UiHit::OverlayOpenDocLink("https://www.rust-lang.org".into())),
            "missing clickable markdown link hit at {w}x{h}"
        );
    }

    // Local session keeps [o Open] (collapsing to [o] when footer space is tight).
    app.settings.open_fallback = "host_os".into();
    let (local_wide_ol, local_wide_txt) = render_at(&app, 160, 50);
    assert!(local_wide_ol
        .hits
        .iter()
        .any(|r| r.hit == UiHit::OverlayOpenDocExternal));
    assert!(
        local_wide_txt.contains("[o Open]"),
        "local modal should show [o Open]:\n{local_wide_txt}"
    );
    let (local_narrow_ol, local_narrow_txt) = render_at(&app, 40, 24);
    assert!(local_narrow_ol
        .hits
        .iter()
        .any(|r| r.hit == UiHit::OverlayOpenDocExternal));
    assert!(
        local_narrow_txt.contains("[o Open]") || local_narrow_txt.contains("[o]"),
        "narrow local modal should show open button:\n{local_narrow_txt}"
    );

    // Diff modal without a file path does not show [o Open] even locally.
    app.doc_path = None;
    let (diff_ol, _) = render_at(&app, 120, 40);
    assert!(!diff_ol
        .hits
        .iter()
        .any(|r| r.hit == UiHit::OverlayOpenDocExternal));
    app.doc_path = Some("/tmp/README.md".into());

    // Remote session with open_hook configured shows [o Hook].
    app.settings.open_fallback = "tui_modal".into();
    app.settings.open_hook = "herdr-modal {path}".into();
    let (hook_ol, hook_txt) = render_at(&app, 120, 40);
    assert!(hook_ol
        .hits
        .iter()
        .any(|r| r.hit == UiHit::OverlayOpenDocExternal));
    assert!(
        hook_txt.contains("[o Hook]"),
        "remote modal with hook should show [o Hook]:\n{hook_txt}"
    );
    app.settings.open_hook.clear();
    app.settings.open_fallback = "auto".into();

    // 2. Media fallback mode (HTML with preview/source toggle + SCP + close).
    app.doc_title = "preview.html".into();
    app.doc_path = Some("/tmp/preview.html".into());
    app.doc_mode = DocViewerMode::Media {
        kind: "html".into(),
        path: "/tmp/preview.html".into(),
        mime: "text/html".into(),
        size_bytes: 1234,
    };
    app.doc_content = "<h1>Hi</h1>".into();
    for (w, h) in [(140u16, 40u16), (40u16, 24u16)] {
        let (ol, _) = render_at(&app, w, h);
        assert!(ol
            .hits
            .iter()
            .any(|r| r.hit == UiHit::OverlayToggleHtmlSource));
        assert!(ol.hits.iter().any(|r| r.hit == UiHit::OverlayClose));
    }

    // 3. Kitty image preview inside modal emits allow_when_overlay slot.
    app.doc_title = "shot.png".into();
    app.doc_path = Some("/tmp/shot.png".into());
    app.doc_mode = DocViewerMode::Media {
        kind: "image".into(),
        path: "/tmp/shot.png".into(),
        mime: "image/png".into(),
        size_bytes: 2048,
    };
    let backend = TestBackend::new(120, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut img_ol = OverlayLayout::default();
    terminal
        .draw(|f| {
            img_ol = render_overlay_with_kitty(f, f.area(), &app, true);
        })
        .unwrap();
    assert_eq!(img_ol.media.len(), 1);
    assert!(img_ol.media[0].allow_when_overlay);

    // 4. Remote URL fallback mode with QR code + clickable copy/close.
    app.doc_title = "Open URL".into();
    app.doc_path = None;
    app.doc_mode = DocViewerMode::Url {
        url: "https://example.com/demo".into(),
        qr_lines: vec!["█▀█".into(), "▀▀▀".into()],
    };
    for (w, h) in [(120u16, 36u16), (40u16, 24u16)] {
        let (ol, txt) = render_at(&app, w, h);
        assert!(txt.contains("example.com"));
        assert!(ol.hits.iter().any(|r| r.hit == UiHit::OverlayCopyDoc));
        assert!(ol.hits.iter().any(|r| r.hit == UiHit::OverlayClose));
    }

    // 5. Directory listing emits clickable child file hits.
    app.doc_title = "docs/".into();
    app.doc_path = Some("/tmp/docs".into());
    app.doc_mode = DocViewerMode::Directory {
        path: "/tmp/docs".into(),
        entries: vec![("guide.md".into(), false)],
    };
    let (dir_ol, _) = render_at(&app, 100, 30);
    assert!(dir_ol
        .hits
        .iter()
        .any(|r| r.hit == UiHit::OverlayOpenDocLink("/tmp/docs/guide.md".into())));
}

#[test]
fn context_renders_cache_and_cost_at_wide_and_narrow_viewports() {
    let now = parse_rfc3339_utc_secs("2026-12-23T15:00:00Z").unwrap();
    assert_eq!(
        format_cache_expiry_status("2026-12-23T15:45:00Z", now),
        Some(("Warm · expires in 45m 00s".into(), CacheWarmth::Warm))
    );
    assert_eq!(
        format_cache_expiry_status("2026-12-23T15:01:30Z", now),
        Some(("Expiring in 1m 30s".into(), CacheWarmth::ExpiringSoon))
    );
    assert_eq!(
        format_cache_expiry_status("2026-12-23T14:52:00Z", now),
        Some(("Expired 8m ago".into(), CacheWarmth::Expired))
    );

    let mut app = AppState::new("/tmp/proj".into(), "claudeAgent".into(), "claude".into());
    app.display_name = "Claude".into();
    app.model = "claude-opus-4-6".into();
    app.used_tokens = Some(210_000);
    app.context_window = Some(1_000_000);
    app.token_details.input_tokens = Some(200_000);
    app.token_details.cached_input_tokens = Some(170_000);
    app.token_details.output_tokens = Some(10_000);
    app.token_details.cache_hit_percent = Some(85.0);
    app.token_details.prompt_cache_expires_at = Some("2020-01-01T00:00:00Z".into());
    app.token_details.session_turns = 3;
    app.token_details.session_input_tokens = 300_000;
    app.token_details.session_cached_input_tokens = 255_000;
    app.token_details.session_output_tokens = 15_000;
    app.token_details.session_cost_usd = 0.72;
    app.token_details.session_cache_savings_usd = 1.15;
    app.token_details.session_priced_turns = 3;
    app.team.closed = crate::team::Spent {
        executors: 2,
        input: 100_000,
        cached: 80_000,
        output: 2_000,
        cost_usd: 0.05,
    };

    let render_text = |app: &AppState, w: u16, h: u16| -> (OverlayLayout, String) {
        let backend = TestBackend::new(w, h);
        let mut term = Terminal::new(backend).unwrap();
        let mut ol = OverlayLayout::default();
        term.draw(|f| {
            ol = render_overlay(f, f.area(), app);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let mut s = String::new();
        for y in 0..h {
            for x in 0..w {
                s.push_str(buf[(x, y)].symbol());
            }
            s.push('\n');
        }
        (ol, s)
    };

    // /context at wide and narrow viewports
    app.overlay = Overlay::Context;
    for (w, h) in [(160u16, 50u16), (40u16, 24u16)] {
        let (_ol, txt) = render_text(&app, w, h);
        assert!(
            txt.contains("Cache"),
            "missing Cache row at {w}x{h}:\n{txt}"
        );
        assert!(
            txt.contains("85%"),
            "missing cache hit % at {w}x{h}:\n{txt}"
        );
    }

    // Claude compacts a 1M window at 367k by itself; on Auto it displays native @ 367k,
    // and with an explicit 70% target it caps at 367k.
    let before = (app.used_tokens, app.context_window, app.driver.clone());
    app.driver = "claudeAgent".into();
    (app.used_tokens, app.context_window) = (Some(100_000), Some(1_000_000));
    app.auto_compact_threshold = Some(367_000);
    for (w, h) in [(160u16, 50u16), (40u16, 24u16)] {
        let (_ol, txt) = render_text(&app, w, h);
        assert!(txt.contains("▲36%"), "{w}x{h}:\n{txt}");
        assert!(txt.contains("[-] Auto [+]"), "{w}x{h}:\n{txt}");
        assert!(w < 100 || txt.contains("native @ 367k)"), "{w}x{h}:\n{txt}");
        assert!(
            w < 100 || txt.contains("Native background compaction on"),
            "{w}x{h}:\n{txt}"
        );
    }
    app.settings
        .set_auto_compact_percent("claudeAgent", Some(70));
    for (w, h) in [(160u16, 50u16), (40u16, 24u16)] {
        let (_ol, txt) = render_text(&app, w, h);
        assert!(txt.contains("▲36%"), "{w}x{h}:\n{txt}");
        assert!(txt.contains("[-] 70% [+]"), "{w}x{h}:\n{txt}");
        assert!(
            w < 100 || txt.contains("harness cap 367k)"),
            "{w}x{h}:\n{txt}"
        );
    }
    // A limit above the choice changes nothing.
    app.auto_compact_threshold = Some(967_000);
    assert!(render_text(&app, 160, 50).1.contains("▲70%"));
    app.settings.set_auto_compact_percent("claudeAgent", None);
    (app.used_tokens, app.context_window, app.driver) = before;
    app.auto_compact_threshold = None;

    // /skills disabled skill renders disabled marker, inspector badge & toggle hit
    app.overlay = Overlay::Skills;
    app.overlay_data = serde_json::json!({
        "homeDir": "/home/u",
        "skills": [
            {
                "id": "global:demo",
                "name": "demo",
                "description": "Demo skill",
                "scope": "global",
                "origin": "user",
                "disabled": true,
                "disabledScope": "global",
                "usageCount": 0
            },
            {
                "id": "global:helper",
                "name": "helper",
                "description": "Helper skill",
                "scope": "global",
                "origin": "user",
                "disabled": false,
                "usageCount": 0
            }
        ]
    });
    let (sk_ol, sk_txt) = render_text(&app, 120, 36);
    assert!(
        sk_txt.contains("disabled (global)"),
        "skills render:\n{sk_txt}"
    );
    assert!(sk_ol
        .hits
        .iter()
        .any(|r| r.hit == UiHit::OverlaySkillToggleEnabled));
}

#[test]
fn harness_switcher_shows_only_configured_harnesses_with_kitty_and_fallback() {
    use crate::state::app::DriverAvailability;

    let mut app = AppState::new(
        "/tmp/proj".into(),
        "antigravity".into(),
        "antigravity".into(),
    );
    app.configured_harnesses = Some(vec![
        DriverAvailability {
            kind: "antigravity".into(),
            installed: true,
            configured: true,
            supports_usage: true,
            status: "ready".into(),
            auth_status: "authenticated".into(),
        },
        DriverAvailability {
            kind: "claudeAgent".into(),
            installed: true,
            configured: true,
            supports_usage: true,
            status: "ready".into(),
            auth_status: "authenticated".into(),
        },
        DriverAvailability {
            // It has not said yet whether it is signed in.
            kind: "codex".into(),
            installed: true,
            configured: false,
            supports_usage: true,
            status: "warning".into(),
            auth_status: "unknown".into(),
        },
        DriverAvailability {
            kind: "cursor".into(),
            installed: true,
            configured: false,
            supports_usage: true,
            status: "error".into(),
            auth_status: "unauthenticated".into(),
        },
        DriverAvailability {
            kind: "kiro".into(),
            installed: false,
            configured: false,
            supports_usage: false,
            status: "unconfigured".into(),
            auth_status: "unauthenticated".into(),
        },
    ]);
    app.overlay = Overlay::Picker(PickerTab::Harness);

    let items = filtered_harnesses_for_app(&app, "");
    let keys: Vec<&str> = items.iter().map(|(k, _, _)| *k).collect();
    assert_eq!(keys, vec!["antigravity", "claudeAgent", "codex"]);

    for (w, h) in [(160u16, 50u16), (40u16, 24u16)] {
        for kitty in [true, false] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut ol = OverlayLayout::default();
            term.draw(|f| {
                ol = render_overlay_with_kitty(f, f.area(), &app, kitty);
            })
            .unwrap();
            let txt: String = term
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(
                txt.contains("Antigravity"),
                "missing Antigravity at {w}x{h} kitty={kitty}"
            );
            assert!(
                txt.contains("Claude Code"),
                "missing Claude Code at {w}x{h} kitty={kitty}"
            );
            assert!(
                txt.contains("Codex"),
                "missing Codex at {w}x{h} kitty={kitty}"
            );
            assert!(!txt.contains("Kiro"), "unconfigured Kiro must be hidden");
            assert!(
                !txt.contains("Muse Code"),
                "unconfigured Muse must be hidden"
            );
            assert!(
                !txt.contains("Grok Build"),
                "unconfigured Cursor must be hidden"
            );
            if kitty {
                assert_eq!(
                    ol.media.len(),
                    3,
                    "expected 3 Kitty icons for 3 configured harnesses"
                );
            } else {
                assert!(ol.media.is_empty());
            }
            for hit in &ol.hits {
                assert!(
                    hit.area.x >= ol.modal.x
                        && hit.area.y >= ol.modal.y
                        && hit.area.x + hit.area.width <= ol.modal.x + ol.modal.width
                        && hit.area.y + hit.area.height <= ol.modal.y + ol.modal.height,
                    "hit {:?} escaped modal {:?} at {w}x{h}",
                    hit,
                    ol.modal
                );
            }
        }
    }
}

#[test]
fn picker_tabs_stay_put_and_the_team_tab_fits_any_width() {
    let model = |slug: &str, name: &str| ModelInfo {
        slug: slug.into(),
        name: name.into(),
        short_name: None,
        is_default: false,
        option_descriptors: Vec::new(),
    };
    let mut app = AppState::new("/tmp".into(), "claudeAgent".into(), "claude".into());
    app.model = "claude-opus-5-5".into();
    app.models = vec![model("claude-opus-5-5", "Claude Opus 5.5")];
    app.harness_models.insert(
        "codex".into(),
        Ok(vec![
            model("gpt-6-luna", "GPT-6 Luna"),
            model("gpt-6.2-sol", "GPT-6.2 Sol with a name that does not fit"),
        ]),
    );
    app.settings.team_executor = Some(TeamExecutor {
        driver: "codex".into(),
        model: Some("gpt-6-luna".into()),
        effort: Some("low".into()),
    });

    for (w, h) in [(160u16, 50u16), (40, 24)] {
        for kitty in [true, false] {
            let mut frames = Vec::new();
            for tab in PickerTab::ALL {
                app.overlay = Overlay::Picker(tab);
                for (selected, listing) in [
                    (0, None),
                    (3, None),
                    (5, None),
                    (1, Some(TeamRole::Orchestrator)),
                    (1, Some(TeamRole::Executor)),
                ] {
                    app.overlay_selected = selected;
                    app.picker.listing = listing;
                    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                    let mut ol = OverlayLayout::default();
                    term.draw(|f| ol = render_overlay_with_kitty(f, f.area(), &app, kitty))
                        .unwrap();
                    let cells = term.backend().buffer().content().iter();
                    let text: String = cells.map(|c| c.symbol()).collect();
                    for other in PickerTab::ALL {
                        assert!(
                            text.contains(other.label()),
                            "{tab:?} hides {other:?} at {w}"
                        );
                        let hit = UiHit::OverlayPickerTab(other);
                        assert!(ol.hits.iter().any(|h| h.hit == hit));
                    }
                    let (right, bottom) = (ol.modal.right() - 1, ol.modal.bottom() - 1);
                    for hit in &ol.hits {
                        assert!(
                            hit.area.x > ol.modal.x
                                && hit.area.right() <= right
                                && hit.area.bottom() <= bottom,
                            "{tab:?} at {w}x{h}: {hit:?}"
                        );
                    }
                    if tab == PickerTab::Team {
                        let done = ol.hits.iter().any(|h| h.hit == UiHit::OverlayApplyPicker);
                        assert_eq!(done, listing.is_none());
                        assert_eq!(
                            text.contains("GPT-6 Luna"),
                            listing != Some(TeamRole::Orchestrator)
                        );
                        if listing.is_none() {
                            assert!(text.contains("Orchestrator") && text.contains("Executor"));
                            assert!(text.contains("Claude Opus 5.5") && text.contains("‹ low ›"));
                            assert_eq!(ol.media.len(), 2 * usize::from(kitty));
                            for idx in 0..6 {
                                assert!(ol.hits.iter().any(|h| h.hit == UiHit::OverlayItem(idx)));
                            }
                        }
                    }
                    frames.push((ol.modal.x, ol.modal.y, ol.modal.width));
                }
            }
            frames.dedup();
            assert_eq!(frames.len(), 1, "tabs move at {w}x{h}: {frames:?}");
        }
    }

    // A harness that is chosen but not in use yet is told apart, on every tab.
    app.picker.listing = None;
    app.picker.driver = Some("codex".into());
    for tab in PickerTab::ALL {
        app.overlay = Overlay::Picker(tab);
        app.overlay_selected = 0;
        for (w, h) in [(160u16, 50u16), (40, 24)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| drop(render_overlay_with_kitty(f, f.area(), &app, false)))
                .unwrap();
            let cells = term.backend().buffer().content().iter();
            let text: String = cells.map(|c| c.symbol()).collect();
            assert!(text.contains("→ Codex on close"), "{tab:?} at {w}");
            match tab {
                PickerTab::Harness if w == 160 => {
                    assert!(text.contains("● active") && text.contains("● next"));
                }
                PickerTab::Model => {
                    assert!(text.contains("GPT-6 Luna") && !text.contains("Claude Opus"));
                }
                _ => {}
            }
        }
    }
}

// ---- Cards of plugins ----

const CARD_SIZES: [(u16, u16); 4] = [(160, 50), (100, 30), (40, 24), (24, 10)];

/// Draws the card at a size and checks that nothing leaves the modal. Returns its rows, each
/// without the border.
fn draw_card(app: &AppState, (w, h): (u16, u16)) -> (OverlayLayout, Vec<String>) {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut layout = OverlayLayout::default();
    term.draw(|f| layout = render_overlay(f, f.area(), app))
        .unwrap();
    let buf = term.backend().buffer();
    let modal = layout.modal;
    let is_inside = |x: u16, y: u16| modal.contains((x, y).into());
    for y in 0..h {
        for x in 0..w {
            let symbol = buf[(x, y)].symbol();
            assert!(is_inside(x, y) || symbol == " ", "{symbol:?} at {x},{y}");
        }
    }
    let mut rows = Vec::new();
    for y in modal.y + 1..modal.bottom() - 1 {
        assert_eq!(buf[(modal.x, y)].symbol(), "│");
        assert_eq!(
            buf[(modal.right() - 1, y)].symbol(),
            "│",
            "row {y} at {w}x{h}"
        );
        let row = (modal.x + 1..modal.right() - 1).map(|x| buf[(x, y)].symbol());
        rows.push(row.collect::<String>());
    }
    for (i, hit) in layout.hits.iter().enumerate() {
        let area = hit.area;
        assert!(area.width > 0 && area.height > 0, "{hit:?}");
        assert!(is_inside(area.x, area.y), "{hit:?} is not in {modal:?}");
        assert!(is_inside(area.right() - 1, area.bottom() - 1), "{hit:?}");
        for other in &layout.hits[..i] {
            assert!(!other.area.intersects(area), "{hit:?} is over {other:?}");
        }
    }
    (layout, rows)
}

fn card_app(card: PluginCard) -> AppState {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.plugins.card = Some(card);
    app.overlay = Overlay::Plugin;
    app
}

/// What a hit covers.
fn hit_text(layout: &OverlayLayout, rows: &[String], hit: &UiHit) -> String {
    let region = layout.hits.iter().find(|r| r.hit == *hit).unwrap();
    let row = &rows[usize::from(region.area.y - layout.modal.y - 1)];
    let start = usize::from(region.area.x - layout.modal.x - 1);
    let cells = row.chars().skip(start);
    cells.take(region.area.width.into()).collect()
}

fn plain(text: &str) -> Piece {
    Piece {
        text: text.into(),
        ..Default::default()
    }
}

fn gauge(label: &str, percent: f64, note: &str) -> CardRow {
    CardRow::Gauge {
        label: plain(label),
        percent,
        note: note.into(),
        color: String::new(),
    }
}

fn joined(rows: &[String]) -> String {
    let words = rows.iter().flat_map(|row| row.split_whitespace());
    words.collect::<Vec<_>>().join(" ")
}

#[test]
fn a_card_fits_any_screen_and_loses_no_text() {
    let long = "The quick brown fox jumps over the lazy dog, and then it does so once more.";
    let note = "resets when the moon is full and the tide is low, or on Monday";
    let card = PluginCard {
        title: "A title that is longer than a narrow terminal is wide, by far".into(),
        badge: plain("badge"),
        rows: vec![
            CardRow::Text(vec![plain(long), plain(" 日本語のテキスト")]),
            CardRow::Heading(long.into()),
            CardRow::Divider,
            CardRow::Field {
                label: plain("Label"),
                value: vec![plain(long)],
            },
            CardRow::Text(Vec::new()),
            gauge("a label that is too long for its place", 42.0, note),
            gauge("b", 100.0, ""),
        ],
        actions: vec![CardAction {
            key: "r".into(),
            label: "refresh".into(),
        }],
        ..Default::default()
    };
    for size in CARD_SIZES {
        for kitty in [true, false] {
            let mut app = card_app(card.clone());
            app.kitty_enabled = kitty;
            let mut seen = Vec::new();
            // All of it can be scrolled to.
            loop {
                let (_, rows) = draw_card(&app, size);
                let body = rows.len() - 2;
                let from = if app.card_scroll == 0 { 0 } else { body - 1 };
                seen.extend(rows[from..body].to_vec());
                if app.card_scroll >= app.card_max_scroll.get() {
                    break;
                }
                app.card_scroll += 1;
            }
            let seen = joined(&seen);
            assert_eq!(seen.matches(long).count(), 3, "{size:?}: {seen}");
            assert!(
                seen.contains("42%") && seen.contains("100%"),
                "{size:?}: {seen}"
            );
            assert!(seen.contains(note), "{size:?}: {seen}");
            assert!(seen.contains("a labe"), "{size:?}: {seen}");
        }
    }
}

#[test]
fn gauges_of_a_card_line_up_and_go_by_how_full_they_are() {
    let mut app = card_app(PluginCard {
        title: "Usage".into(),
        rows: vec![
            gauge("5h", 0.0, "resets in 2h 15m"),
            gauge("week", 50.0, "resets in 4d 6h"),
            gauge("month", 100.0, ""),
        ],
        ..Default::default()
    });
    let (layout, rows) = draw_card(&app, (160, 50));
    assert!(layout.modal.width <= 62 && layout.modal.height <= 8);
    let ends: Vec<usize> = rows[..3].iter().map(|row| row.find('%').unwrap()).collect();
    let chars = |at: usize| rows[at][..ends[at]].chars().count();
    assert!(chars(0) == chars(1) && chars(1) == chars(2), "{rows:?}");
    let filled = |row: &str| row.matches('█').count();
    let empty = |row: &str| row.matches('░').count();
    assert_eq!((filled(&rows[0]), empty(&rows[2])), (0, 0));
    assert_eq!(filled(&rows[1]), empty(&rows[1]));
    assert!(rows[0].contains("  0%  resets in 2h 15m"), "{rows:?}");

    // On a narrow screen the notes go below, under the gauge.
    let (_, rows) = draw_card(&app, (40, 24));
    assert!(rows[1].starts_with("        resets in 2h 15m"), "{rows:?}");

    let t = app.theme.clone();
    let color_at = |app: &AppState, percent: f64, color: &str| {
        let mut app = card_app(app.plugins.card.clone().unwrap());
        app.theme = t.clone();
        app.plugins.card.as_mut().unwrap().rows = vec![CardRow::Gauge {
            label: plain("x"),
            percent,
            note: String::new(),
            color: color.into(),
        }];
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut at = Rect::default();
        term.draw(|f| at = render_overlay(f, f.area(), &app).modal)
            .unwrap();
        // After the border, the space, the label and the gap.
        term.backend().buffer()[(at.x + 5, at.y + 1)].fg
    };
    let auto = [69.0, 70.0, 90.0].map(|percent| color_at(&app, percent, ""));
    assert_eq!(auto, [t.green, t.yellow, t.red]);
    assert_eq!(color_at(&app, 95.0, "cyan"), t.cyan);
    app.card_scroll = 99;
    draw_card(&app, (40, 24));
}

fn tabs(names: &[&str], selected: usize) -> Vec<CardTab> {
    let mut tabs: Vec<CardTab> = names
        .iter()
        .enumerate()
        .map(|(at, name)| CardTab {
            label: name.to_string(),
            active: at == 0,
            selected: at == selected,
            right: *name == "All",
        })
        .collect();
    // Where it stands does not depend on its place in the list.
    if let Some(at) = tabs.iter().position(|tab| tab.right) {
        let all = tabs.remove(at);
        tabs.insert(0, all);
    }
    tabs
}

#[test]
fn tabs_of_a_card_stand_side_by_side_or_one_at_a_time() {
    let names = ["Antigravity", "Claude", "Codex", "Cursor", "All"];
    let card = PluginCard {
        title: "Usage".into(),
        tabs: tabs(&names, 1),
        ..Default::default()
    };
    let hit = |input| UiHit::PluginCard(input);
    let (layout, rows) = draw_card(&card_app(card.clone()), (160, 50));
    let strip = rows[0].trim_end();
    assert!(
        strip.starts_with(" ◀  ● Antigravity   Claude   Codex   Cursor "),
        "{strip:?}"
    );
    assert!(strip.ends_with(" All   ▶"), "{strip:?}");
    assert_eq!(
        hit_text(&layout, &rows, &hit(CardInput::Tab(2))),
        " Claude "
    );
    assert_eq!(hit_text(&layout, &rows, &hit(CardInput::Tab(0))), " All ");
    assert_eq!(
        hit_text(&layout, &rows, &hit(CardInput::StepTab(-1))),
        " ◀ "
    );
    assert_eq!(hit_text(&layout, &rows, &hit(CardInput::StepTab(1))), " ▶ ");

    let (layout, rows) = draw_card(&card_app(card.clone()), (40, 24));
    assert!(rows[0].contains(" Claude (2/4) "), "{rows:?}");
    assert_eq!(hit_text(&layout, &rows, &hit(CardInput::StepTab(1))), " ▶ ");
    let is_tab = |r: &HitRegion| matches!(r.hit, UiHit::PluginCard(CardInput::Tab(_)));
    assert!(!layout.hits.iter().any(is_tab));
    let all = PluginCard {
        tabs: tabs(&names, 4),
        ..card.clone()
    };
    let (_, rows) = draw_card(&card_app(all), (40, 24));
    assert_eq!(joined(&rows[..1]), "◀ All ▶");
    // None selected, and names that do not fit at all.
    let mut odd = card;
    odd.tabs = tabs(
        &["A name that is far too long for a narrow screen", "Other"],
        9,
    );
    draw_card(&card_app(odd.clone()), (40, 24));
    odd.tabs[0].selected = true;
    let (_, rows) = draw_card(&card_app(odd), (24, 10));
    assert!(
        rows[0].contains("…") && rows[0].ends_with(" ▶ "),
        "{rows:?}"
    );
}

#[test]
fn a_list_on_a_card_scrolls_with_what_is_selected() {
    let count = 60;
    let mut rows = vec![CardRow::Heading("Pick one".into())];
    for n in 0..count {
        rows.push(CardRow::Text(vec![plain(&format!("entry {n:02}"))]));
    }
    rows.push(CardRow::Text(vec![plain("the end")]));
    let mut app = card_app(PluginCard {
        title: "List".into(),
        picks: (1..=count).collect(),
        rows,
        ..Default::default()
    });
    for size in [(160, 50), (40, 24)] {
        for at in 0..count {
            app.overlay_selected = at;
            let (layout, rows) = draw_card(&app, size);
            let name = format!("entry {at:02}");
            let row = rows.iter().find(|row| row.contains(&name)).unwrap();
            assert!(row.starts_with(&format!("┃{name}")), "{row:?}");
            assert_eq!(rows.iter().filter(|row| row.starts_with('┃')).count(), 1);
            let shown = hit_text(&layout, &rows, &UiHit::OverlayItem(at));
            assert!(shown.contains(&name), "{shown:?}");
            assert!(at > 0 || rows[0].contains("Pick one"));
            assert_eq!(joined(&rows).contains("the end"), at + 1 == count);
        }
        let (_, rows) = draw_card(&app, size);
        assert!(rows.last().unwrap().contains("↑↓ ↵"), "{rows:?}");
        assert!(rows.last().unwrap().contains("/ 62"), "{rows:?}");
    }

    // An entry of several lines is one hit per line, and all of it shows.
    let long = "word ".repeat(40);
    app.plugins.card = Some(PluginCard {
        picks: vec![0, 1],
        rows: vec![
            CardRow::Text(vec![plain(&long)]),
            CardRow::Text(vec![plain(&long)]),
        ],
        ..Default::default()
    });
    app.overlay_selected = 1;
    let (layout, rows) = draw_card(&app, (40, 24));
    let lines = rows.iter().filter(|row| row.starts_with('┃')).count();
    let second = |r: &&HitRegion| r.hit == UiHit::OverlayItem(1);
    assert!(lines > 1);
    assert_eq!(layout.hits.iter().filter(second).count(), lines);
}

#[test]
fn the_footer_of_a_card_offers_its_actions() {
    let action = |key: &str, label: &str| CardAction {
        key: key.into(),
        label: label.into(),
    };
    let mut card = PluginCard {
        title: "Usage".into(),
        tabs: tabs(&["One", "Two"], 0),
        rows: vec![CardRow::Text(vec![plain("x")])],
        actions: vec![action("r", "refresh"), action("a", "show all")],
        ..Default::default()
    };
    let hit = |at| UiHit::PluginCard(CardInput::Action(at));
    for (size, hint) in [((160, 50), "←/→ · Esc close"), ((40, 24), "←/→ · Esc")] {
        let (layout, rows) = draw_card(&card_app(card.clone()), size);
        assert_eq!(hit_text(&layout, &rows, &hit(0)), "[r refresh]");
        assert_eq!(hit_text(&layout, &rows, &hit(1)), "[a show all]");
        let foot = rows.last().unwrap().trim_end();
        assert!(foot.ends_with(hint), "{foot:?}");
    }
    // More of them than there is room for.
    card.actions = (0..9)
        .map(|n| action(&n.to_string(), "something"))
        .collect();
    card.actions.push(action("", "no key"));
    card.actions.push(action("F5", ""));
    for size in CARD_SIZES {
        let (layout, rows) = draw_card(&card_app(card.clone()), size);
        assert_eq!(hit_text(&layout, &rows, &hit(0)), "[0 something]");
    }

    // Without a card there is nothing to draw.
    let mut app = card_app(card);
    app.plugins.card = None;
    let mut term = Terminal::new(TestBackend::new(40, 24)).unwrap();
    term.draw(|f| assert!(render_overlay(f, f.area(), &app).hits.is_empty()))
        .unwrap();
}

/// What `/rules` shows, and where it can be clicked.
fn rules_at(app: &AppState, width: u16, height: u16) -> (OverlayLayout, String) {
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    let mut layout = OverlayLayout::default();
    term.draw(|f| layout = render_overlay(f, f.area(), app))
        .unwrap();
    let modal = layout.modal;
    for hit in &layout.hits {
        assert!(hit.area.x > modal.x && hit.area.right() < modal.right());
        assert!(hit.area.y > modal.y && hit.area.bottom() < modal.bottom());
    }
    (layout, term.backend().to_string())
}

fn rule(id: &str, state: &str, more: Value) -> Value {
    let mut rule = json!({
        "id": id, "description": null, "builtIn": false, "enabled": state != "off",
        "harnesses": null, "sessions": ["interactive"], "order": 100, "bytes": 458,
        "path": format!("/r/{id}.md"), "text": "Do it.", "state": state, "reason": null,
        "inSession": state == "on", "pending": false,
    });
    for (key, value) in more.as_object().unwrap() {
        rule[key] = value.clone();
    }
    rule
}

fn rules_app(rules: Vec<Value>) -> AppState {
    let mut app = AppState::new("/tmp".into(), "claudeAgent".into(), "claude".into());
    app.overlay = Overlay::Rules;
    app.overlay_data = json!({
        "rulesDir": "/etc/eixo/rules", "driver": "antigravity", "channel": "system_prompt",
        "usedBytes": 1318, "maxBytes": 12000, "taken": true, "rules": rules,
    });
    app
}

#[test]
fn rules_say_where_to_put_the_first_file() {
    let built_in = json!({ "builtIn": true, "path": null });
    let media = json!({ "builtIn": true, "path": null, "reason": "Media is switched off here." });
    let mut app = rules_app(vec![
        rule("agent_spawning", "on", built_in),
        rule("show_media", "unavailable", media),
    ]);
    app.overlay_selected = 1;
    for (width, height) in [(160, 50), (40, 24)] {
        let (layout, screen) = rules_at(&app, width, height);
        for text in [
            "Antigravity · system prompt",
            "1.3 / 12.0 KB",
            "☑  agent_spawning",
            "built-in",
            "show_media",
            // In the row, or in the line below if the row has no room for it.
            "Media is switched off here ",
            "/etc/eixo/rules",
        ] {
            assert!(screen.contains(text), "{text} at {width}:\n{screen}");
        }
        let toggle = |hit: &HitRegion| hit.hit == UiHit::OverlayToggleRule(1);
        assert!(layout.hits.iter().any(toggle));
    }
    app.overlay_data = Value::Null;
    for (width, height) in [(160, 50), (40, 24)] {
        let (_, screen) = rules_at(&app, width, height);
        assert!(screen.contains("Loading rules…"), "{screen}");
        assert!(!screen.contains("Add your own"), "{screen}");
    }
}

#[test]
fn every_state_of_a_rule_shows() {
    let mut app = rules_app(vec![
        rule(
            "fine",
            "on",
            json!({ "description": "Use pnpm", "bytes": 2300 }),
        ),
        rule("quiet", "off", json!({})),
        rule(
            "codex-only",
            "other_harness",
            json!({ "harnesses": ["codex", "pi"] }),
        ),
        rule("printer", "other_session", json!({})),
        rule("long", "over_budget", json!({})),
        rule(
            "odd",
            "error",
            json!({ "reason": "unknown\n\u{1b}[31mharness cluade" }),
        ),
        rule("edited", "on", json!({ "pending": true })),
        rule("lost", "off", json!({ "path": null, "pending": true })),
    ]);
    let (_, screen) = rules_at(&app, 160, 50);
    let line = |id: &str| screen.lines().find(|line| line.contains(id)).unwrap();
    for (id, texts) in [
        ("☑  fine", vec!["2.3 KB"]),
        ("☐  quiet", vec!["458 B  off"]),
        ("☑  codex-only", vec!["Codex, Pi · other harness"]),
        ("☑  printer", vec!["other session"]),
        ("☑  long", vec!["over budget"]),
        ("☑  odd", vec!["error: unknown harness cluade"]),
        ("☑  edited", vec!["458 B  from /new"]),
        ("☐  lost", vec!["file is gone · from /new"]),
    ] {
        for text in texts {
            assert!(line(id).contains(text), "{text}:\n{screen}");
        }
    }
    // The selected one has its description below.
    assert!(screen.contains("Use pnpm") && !screen.contains("Add your own"));

    let (_, screen) = rules_at(&app, 40, 24);
    for text in [
        "other harness",
        "over budget",
        "error: ",
        "from /new",
        "Use pnpm",
    ] {
        assert!(screen.contains(text), "{text}:\n{screen}");
    }

    app.overlay_query = "pi".into();
    for (width, height) in [(160, 50), (40, 24)] {
        let (_, screen) = rules_at(&app, width, height);
        assert!(
            screen.contains("codex-only") && !screen.contains("quiet"),
            "{screen}"
        );
    }
    app.overlay_query = "nothing like it".into();
    assert!(rules_at(&app, 40, 24).1.contains("No matching rules."));
}

#[test]
fn a_resumed_conversation_says_that_rules_wait_for_a_compaction() {
    let mut app = rules_app(vec![rule("pnpm", "on", json!({}))]);
    app.overlay_data["driver"] = "claudeAgent".into();
    let usual = "│  Claude · system prompt   ";
    let long = "│  Claude · system prompt · resumed: rules changed since it began count only after /compact ";
    let short = "│  Resumed: changes from /compact ";
    for (awaits, wide, narrow) in [
        (None, usual, usual),
        (Some(false), usual, usual),
        (Some(true), long, short),
    ] {
        if let Some(awaits) = awaits {
            app.overlay_data["awaitsCompaction"] = awaits.into();
        }
        for (width, height, header) in [(160, 50, wide), (40, 24, narrow)] {
            let (_, screen) = rules_at(&app, width, height);
            assert!(screen.contains(header), "{awaits:?} at {width}:\n{screen}");
            assert_eq!(screen.contains("/compact"), awaits == Some(true));
        }
    }
}

#[test]
fn wrapped_lines_of_a_document_stay_in_their_column() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.doc_content = "word ".repeat(20);
    for (mode, first, others) in [
        (DocViewerMode::Markdown, " word", " word"),
        (DocViewerMode::Text, "  1 │ word", "    │ word"),
    ] {
        app.doc_mode = mode;
        let lines: Vec<String> = doc::build_doc_rich_lines(&app, 30)
            .iter()
            .map(|rich| rich.line.to_string())
            .collect();
        assert!(lines.len() > 2 && lines[0].starts_with(first), "{lines:?}");
        assert!(
            lines[1..].iter().all(|l| l.starts_with(others)),
            "{lines:?}"
        );
    }
}

#[test]
fn a_long_description_of_a_setting_is_whole_on_a_narrow_screen() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    app.overlay = Overlay::Settings;
    let longest = SETTINGS_ITEMS
        .iter()
        .enumerate()
        .max_by_key(|(_, item)| item.description.len())
        .unwrap();
    app.overlay_selected = longest.0;
    let mut terminal = Terminal::new(TestBackend::new(40, 34)).unwrap();
    terminal
        .draw(|f| {
            render_overlay(f, f.area(), &app);
        })
        .unwrap();
    let screen = terminal.backend().to_string();
    let end = format!("({})", longest.1.key);
    assert!(screen.contains(&end), "{screen}");
}

#[test]
fn modal_search_highlights_matching_query_text_in_filtered_rows() {
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    let hi_bg = app.theme.modal_search_match_style().bg;

    // /help filtered by "Resume" highlights "Resume" in the row.
    app.overlay = Overlay::Help;
    app.overlay_query = "Resume".into();
    for (w, h) in [(160u16, 50u16), (40, 24)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal
            .draw(|f| {
                render_overlay(f, f.area(), &app);
            })
            .unwrap();
        let highlighted: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .filter(|c| Some(c.bg) == hi_bg)
            .map(|c| c.symbol())
            .collect();
        assert!(
            highlighted.to_lowercase().contains("resume"),
            "expected highlighted 'resume' at {w}x{h}, got {highlighted:?}"
        );
    }

    // Find bar shows placeholder when empty and match count when populated.
    app.overlay = Overlay::Find;
    app.overlay_query.clear();
    app.find_matches.clear();
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|f| {
            render_overlay(f, f.area(), &app);
        })
        .unwrap();
    let empty_screen: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(empty_screen.contains("Type to search…"), "{empty_screen}");
    assert!(!empty_screen.contains("0 matches"), "{empty_screen}");

    app.overlay_query = "missing".into();
    terminal
        .draw(|f| {
            render_overlay(f, f.area(), &app);
        })
        .unwrap();
    let miss_screen: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(miss_screen.contains("0 matches"), "{miss_screen}");
}
