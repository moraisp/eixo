//! The /context card.

use super::*;

pub(super) fn render_context(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    use crate::state::app::{ActivityState, BackgroundCompactionState};
    use crate::state::settings::{
        AUTO_COMPACT_PRESETS, MAX_AUTO_COMPACT_PERCENT, MIN_AUTO_COMPACT_PERCENT,
    };

    let t = &app.theme;
    let cfg = app.current_compaction_config();
    let mode = app.effective_compaction_mode();
    let compact_at = app.compact_at_percent();
    let focused = app.overlay_selected.min(2);
    let harness_label = if !app.display_name.is_empty() {
        app.display_name.clone()
    } else if !app.osc_app.is_empty() {
        app.osc_app.clone()
    } else {
        app.driver.clone()
    };

    let title = " Context & Auto-Compaction (/context) ";
    let bg_spinning = app.bg_compaction.is_active() || app.activity == ActivityState::Compacting;
    let is_ready = app.bg_compaction == BackgroundCompactionState::Ready;
    let compact_btn_lbl = if is_ready {
        " [ ⚡ Compact now (instant) ] "
    } else {
        " [ ⟳ Compact now ] "
    };
    let footer_hint_full = " ↑↓ focus · ←→/click bar · b bg · c compact · Esc";
    let footer_hint_short = " ↑↓ · ←→ · b · c compact · Esc";

    let content_w = title.width().max(footer_hint_full.width()).max(60);
    let max_w = (((full.width as u32) * 76 / 100) as u16).clamp(38, 68);
    let w = compact_modal_width(full, content_w, 38, max_w);
    let inner_w = w.saturating_sub(2) as usize;

    // Collect local transcript stats for compact 2-line breakdown
    let mut user_chars = 0usize;
    let mut asst_chars = 0usize;
    let mut thought_chars = 0usize;
    let mut tool_count = 0usize;
    let mut att_count = 0usize;
    let mut att_bytes = 0u64;
    for turn in &app.turns {
        user_chars += turn.user_prompt.chars().count();
        for (_, txt) in &turn.assistant_items {
            asst_chars += txt.chars().count();
        }
        thought_chars += turn.thought_char_count();
        tool_count += turn.tools.len();
        att_count += turn.attachments.len();
        for att in &turn.attachments {
            att_bytes = att_bytes.saturating_add(att.size_bytes);
        }
    }
    let approx_tok =
        |chars: usize| -> String { format!("~{}", format_tok_short(chars.div_ceil(4) as u64)) };

    // Fixed inner rows:
    //  0: Model & Harness
    //  1: blank
    //  2: Gauge bar (interactive click-to-set threshold)
    //  3: Aligned 0% / ▲XX% / 100% ruler
    //  4: Used tokens + auto-compact token target
    //  5: Prompt cache status, hit rate & expiry countdown
    //  6: Live background compaction status
    //  7: divider
    //  8: Control 0 — Background compaction toggle (per harness)
    //  9: Control 1 — Auto-compact threshold (- / XX% / + / presets)
    // 10: blank
    // 11: Control 2 — [ Compact now ] [ u Usage ]
    // 12: divider
    // 13: Local Transcript header
    // 14: Turns / User / Assistant
    // 15: Reasoning / Tools / Attachments
    // 16: Footer hints
    let total_inner_rows = 18usize;
    let max_h = (((full.height as u32) * 86 / 100) as u16).max(12);
    let h = compact_modal_height(full, total_inner_rows, 10, max_h);
    let area = centered_fixed_rect(full, w, h);

    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title: "Context & Auto-Compaction",
            badge: Some(("/context", t.muted)),
            border_color: t.cyan,
            header_rows: 0,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );
    let inner = shell.body;

    let mut hits: Vec<HitRegion> = Vec::new();
    let render_row = |frame: &mut Frame, row_off: u16, line: Line<'static>| {
        if row_off < inner.height {
            frame.render_widget(
                Paragraph::new(line),
                Rect {
                    x: inner.x,
                    y: inner.y.saturating_add(row_off),
                    width: inner.width,
                    height: 1,
                },
            );
        }
    };

    // Row 0: Model + Harness
    let model_raw = app.effective_model_name();
    let model_disp = truncate_display(
        if model_raw.is_empty() {
            "—"
        } else {
            &model_raw
        },
        inner_w.saturating_sub(24).max(10),
    );
    render_row(
        frame,
        0,
        Line::from(vec![
            Span::styled(" Model ", Style::default().fg(t.muted)),
            Span::styled(
                model_disp,
                Style::default()
                    .fg(t.fg_bright)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  ·  ", Style::default().fg(t.muted)),
            Span::styled(
                harness_label.clone(),
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
        ]),
    );

    // Row 2: Visual Gauge Bar with fractional fill, bg-prep marker `┊`, and auto-compact bar `┃`
    let label_prefix = " Gauge   ";
    let pct_opt: Option<f64> = match (app.used_tokens, app.context_window) {
        (Some(used), Some(win)) if win > 0 => {
            Some((used as f64 / win as f64 * 100.0).clamp(0.0, 100.0))
        }
        _ => None,
    };
    let pct_text = match pct_opt {
        Some(p) => format!(" {:>5.1}%", p),
        None => "    —%".to_string(),
    };
    let bar_cells = inner_w
        .saturating_sub(label_prefix.width() + pct_text.width() + 2)
        .clamp(12, 42);
    let partials = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let eighths = match pct_opt {
        Some(p) if p > 0.0 => ((p / 100.0) * (bar_cells * 8) as f64)
            .round()
            .clamp(1.0, (bar_cells * 8) as f64) as usize,
        _ => 0,
    };
    let full_cells = (eighths / 8).min(bar_cells);
    let rem = if full_cells < bar_cells {
        eighths % 8
    } else {
        0
    };
    let bar_color = match (pct_opt, compact_at) {
        (Some(p), _) if p >= 90.0 => t.red,
        (Some(p), Some(thr)) if p >= f64::from(thr) => t.yellow,
        _ => t.green,
    };
    let thr_col =
        compact_at.map(|thr| (((usize::from(thr) * bar_cells) + 50) / 100).clamp(1, bar_cells));
    let show_prep_marker = mode == "prepared_fallback" && cfg.background_compaction;
    let prep_pct = compact_at.map(|thr| (usize::from(thr) * 75 + 50) / 100);
    let prep_col = prep_pct.map(|p| ((p * bar_cells) + 50) / 100);

    let mut gauge_spans: Vec<Span<'static>> =
        vec![Span::styled(label_prefix, Style::default().fg(t.muted))];
    let thr_marker_style = if cfg.background_compaction || cfg.auto_compact_percent.is_some() {
        Style::default().fg(t.cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.muted).add_modifier(Modifier::BOLD)
    };
    let emit_gauge_cells = |out: &mut Vec<Span<'static>>, start: usize, end: usize| {
        for cell in start..end {
            if cell < full_cells {
                out.push(Span::styled("█", Style::default().fg(bar_color)));
            } else if cell == full_cells && rem > 0 {
                out.push(Span::styled(
                    partials[rem].to_string(),
                    Style::default().fg(bar_color),
                ));
            } else if show_prep_marker
                && prep_col == Some(cell)
                && thr_col.is_some_and(|tc| cell < tc)
            {
                out.push(Span::styled("┊", Style::default().fg(t.cyan)));
            } else {
                out.push(Span::styled("░", Style::default().fg(t.empty_bar)));
            }
        }
    };
    if let Some(tc) = thr_col {
        emit_gauge_cells(&mut gauge_spans, 0, tc);
        gauge_spans.push(Span::styled("┃", thr_marker_style));
        emit_gauge_cells(&mut gauge_spans, tc, bar_cells);
    } else {
        emit_gauge_cells(&mut gauge_spans, 0, bar_cells);
    }
    gauge_spans.push(Span::styled(
        pct_text,
        Style::default().fg(bar_color).add_modifier(Modifier::BOLD),
    ));
    render_row(frame, 2, Line::from(gauge_spans));

    // Make the visual gauge bar directly clickable to pick a percentage (snapped to 5%)!
    if 2 < inner.height {
        let bar_x = inner.x.saturating_add(label_prefix.width() as u16);
        let bar_y = inner.y.saturating_add(2);
        let total_visual_w = bar_cells + usize::from(thr_col.is_some());
        for col_i in 0..total_visual_w {
            let raw_pct = (((col_i + 1) as f64 / total_visual_w as f64) * 100.0).round() as i32;
            let snapped = (((raw_pct + 2) / 5) * 5).clamp(
                i32::from(MIN_AUTO_COMPACT_PERCENT),
                i32::from(MAX_AUTO_COMPACT_PERCENT),
            ) as u8;
            push_clamped_hit(
                &mut hits,
                inner,
                Rect {
                    x: bar_x.saturating_add(col_i as u16),
                    y: bar_y,
                    width: 1,
                    height: 1,
                },
                UiHit::OverlayCompactThresholdSet(Some(snapped)),
            );
        }
    }

    // Row 3: Aligned ruler under gauge bar (`0%`, `▲XX%` when known, `100%`)
    {
        let total_visual_w = bar_cells + usize::from(thr_col.is_some());
        let left_lbl = "0%";
        let right_lbl = "100%";
        let mut ruler_spans = vec![
            Span::raw(" ".repeat(label_prefix.width())),
            Span::styled(left_lbl, Style::default().fg(t.muted)),
        ];
        if let (Some(thr), Some(tc)) = (compact_at, thr_col) {
            let marker_lbl = format!("▲{thr}%");
            let marker_lbl_w = marker_lbl.width();
            let marker_start = tc.saturating_sub(marker_lbl_w / 2).clamp(
                left_lbl.width() + 1,
                total_visual_w
                    .saturating_sub(right_lbl.width() + marker_lbl_w + 1)
                    .max(left_lbl.width() + 1),
            );
            let gap1 = marker_start.saturating_sub(left_lbl.width());
            let after_marker = marker_start + marker_lbl_w;
            let gap2 = total_visual_w.saturating_sub(after_marker + right_lbl.width());
            ruler_spans.push(Span::raw(" ".repeat(gap1)));
            ruler_spans.push(Span::styled(marker_lbl, thr_marker_style));
            if after_marker + right_lbl.width() <= total_visual_w + 2 {
                ruler_spans.push(Span::raw(" ".repeat(gap2)));
                ruler_spans.push(Span::styled(right_lbl, Style::default().fg(t.muted)));
            }
        } else {
            let gap = total_visual_w.saturating_sub(left_lbl.width() + right_lbl.width());
            ruler_spans.push(Span::raw(" ".repeat(gap)));
            ruler_spans.push(Span::styled(right_lbl, Style::default().fg(t.muted)));
        }
        render_row(frame, 3, Line::from(ruler_spans));
    }

    // Row 4: Used tokens + configured token target
    let used_line = match (app.used_tokens, app.context_window) {
        (Some(used), Some(win)) if win > 0 => {
            let rem_tok = win.saturating_sub(used);
            let chosen_tok = cfg
                .auto_compact_percent
                .map(|pct| win.saturating_mul(u64::from(pct)) / 100);
            let target_suffix = match (chosen_tok, app.auto_compact_threshold) {
                (Some(chosen), Some(point)) if point < chosen => {
                    format!(" · harness cap {}", format_tok_short(point))
                }
                (Some(chosen), _) => format!(" · target {}", format_tok_short(chosen)),
                (None, Some(point)) => format!(" · native @ {}", format_tok_short(point)),
                (None, None) => " · auto".to_string(),
            };
            Line::from(vec![
                Span::styled(" Used    ", Style::default().fg(t.muted)),
                Span::styled(
                    format!("{} / {} tok", format_tok_short(used), format_tok_short(win)),
                    Style::default().fg(t.fg_bright),
                ),
                Span::styled(
                    format!("  ({} left{target_suffix})", format_tok_short(rem_tok)),
                    Style::default().fg(t.muted),
                ),
            ])
        }
        (Some(used), _) => {
            let target_lbl = match cfg.auto_compact_percent {
                Some(pct) => format!("target {pct}%"),
                None => "auto-compact: native default".to_string(),
            };
            Line::from(vec![
                Span::styled(" Used    ", Style::default().fg(t.muted)),
                Span::styled(
                    format!(
                        "{} tok (window unreported · {target_lbl})",
                        format_tok_short(used)
                    ),
                    Style::default().fg(t.fg_bright),
                ),
            ])
        }
        _ => {
            let target_lbl = match cfg.auto_compact_percent {
                Some(pct) => format!("auto-compact target {pct}%"),
                None => "auto-compact: native default".to_string(),
            };
            Line::from(vec![
                Span::styled(" Used    ", Style::default().fg(t.muted)),
                Span::styled(
                    format!("No usage yet · {target_lbl}"),
                    Style::default().fg(t.muted),
                ),
            ])
        }
    };
    render_row(frame, 4, used_line);

    // Row 5: Prompt cache warmth / expiry countdown + hit rate
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let cache_line = {
        let td = &app.token_details;
        let hit_suffix = td
            .cache_hit_percent
            .map(|p| format!(" · {p:.0}% hit"))
            .unwrap_or_default();
        if let Some(ref iso) = td.prompt_cache_expires_at {
            if let Some((txt, warmth)) = format_cache_expiry_status(iso, now_secs) {
                let (dot, col) = match warmth {
                    CacheWarmth::Warm => ("● ", t.green),
                    CacheWarmth::ExpiringSoon => ("◐ ", t.yellow),
                    CacheWarmth::Expired => ("○ ", t.red),
                };
                let recommend_floor = app
                    .context_window
                    .filter(|&w| w > 0)
                    .map_or(200_000, |w| (w / 2).min(200_000));
                let recommend = warmth == CacheWarmth::Expired
                    && app.used_tokens.unwrap_or(0) >= recommend_floor
                    && crate::state::settings::normalize_idle_compaction_mode(
                        &app.settings.idle_compaction_mode,
                    ) == "on_return";
                let mut spans = vec![
                    Span::styled(" Cache   ", Style::default().fg(t.muted)),
                    Span::styled(format!("{dot}{txt}"), Style::default().fg(col)),
                ];
                if !hit_suffix.is_empty() {
                    spans.push(Span::styled(hit_suffix, Style::default().fg(t.fg_soft)));
                }
                if recommend && inner_w >= 54 {
                    spans.push(Span::styled(
                        " · compact recommended",
                        Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
                    ));
                }
                Line::from(spans)
            } else {
                Line::from(vec![
                    Span::styled(" Cache   ", Style::default().fg(t.muted)),
                    Span::styled(
                        if hit_suffix.is_empty() {
                            "—".to_string()
                        } else {
                            hit_suffix.trim_start_matches(" · ").to_string()
                        },
                        Style::default().fg(t.fg_soft),
                    ),
                ])
            }
        } else if let Some(hit) = td.cache_hit_percent {
            let col = if hit >= 60.0 {
                t.green
            } else if hit >= 25.0 {
                t.yellow
            } else {
                t.fg_soft
            };
            Line::from(vec![
                Span::styled(" Cache   ", Style::default().fg(t.muted)),
                Span::styled(format!("{hit:.0}% cache hit"), Style::default().fg(col)),
                Span::styled("  (TTL unreported)", Style::default().fg(t.muted)),
            ])
        } else {
            Line::from(vec![
                Span::styled(" Cache   ", Style::default().fg(t.muted)),
                Span::styled("— (awaiting turn usage)", Style::default().fg(t.muted)),
            ])
        }
    };
    render_row(frame, 5, cache_line);

    // Row 6: Live compaction status
    let status_line = if bg_spinning {
        let msg = match app.bg_compaction {
            BackgroundCompactionState::Applying => "Swapping in prepared compaction…",
            _ => "Compacting context…",
        };
        Line::from(vec![
            Span::styled(" Status  ", Style::default().fg(t.muted)),
            Span::styled(
                format!("{} {msg}", app.spinner_glyph()),
                Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
            ),
        ])
    } else if is_ready {
        let swap_lbl = match compact_at {
            Some(pct) => format!("✓ Compacted copy ready — swaps in at ~{pct}%"),
            None => "✓ Compacted copy ready — swaps at harness threshold".to_string(),
        };
        Line::from(vec![
            Span::styled(" Status  ", Style::default().fg(t.muted)),
            Span::styled(
                swap_lbl,
                Style::default().fg(t.green).add_modifier(Modifier::BOLD),
            ),
        ])
    } else if mode == "native_background" {
        let (note, col) = if cfg.background_compaction {
            (
                format!("● Native background compaction on ({harness_label})"),
                t.green,
            )
        } else {
            (
                format!("○ Native background compaction off ({harness_label})"),
                t.muted,
            )
        };
        Line::from(vec![
            Span::styled(" Status  ", Style::default().fg(t.muted)),
            Span::styled(note, Style::default().fg(col)),
        ])
    } else if mode == "prepared_fallback" {
        if cfg.background_compaction {
            let note = match (prep_pct, compact_at) {
                (Some(pp), Some(ca)) => {
                    format!(
                        "● Prepared fallback armed for {harness_label} (prep ~{pp}%, swap @ {ca}%)"
                    )
                }
                _ => format!("● Prepared fallback armed for {harness_label}"),
            };
            Line::from(vec![
                Span::styled(" Status  ", Style::default().fg(t.muted)),
                Span::styled(note, Style::default().fg(t.green)),
            ])
        } else {
            Line::from(vec![
                Span::styled(" Status  ", Style::default().fg(t.muted)),
                Span::styled(
                    format!("○ Background compaction off for {harness_label} (native only)"),
                    Style::default().fg(t.muted),
                ),
            ])
        }
    } else {
        let (note, col) = match cfg.auto_compact_percent {
            Some(pct) if cfg.background_compaction => (
                format!("● Native auto-compact ({harness_label} · fallback @ {pct}%)"),
                t.green,
            ),
            _ => (
                format!("○ Native auto-compact only ({harness_label} has no bg compact)"),
                t.muted,
            ),
        };
        Line::from(vec![
            Span::styled(" Status  ", Style::default().fg(t.muted)),
            Span::styled(note, Style::default().fg(col)),
        ])
    };
    render_row(frame, 6, status_line);

    // Row 7: subtle divider
    let div_str = format!(" {}", "─".repeat(inner_w.saturating_sub(2)));
    render_row(
        frame,
        7,
        Line::from(Span::styled(div_str.clone(), Style::default().fg(t.border))),
    );

    // Row 8: Control 0 — Background compaction toggle (per harness)
    {
        let row_y = inner.y.saturating_add(8);
        let arrow = if focused == 0 { "┃ " } else { "  " };
        let pill = if cfg.background_compaction {
            " ● ON  "
        } else {
            " ○ OFF "
        };
        let pill_style = if focused == 0 {
            Style::default()
                .fg(t.accent_fg)
                .bg(t.accent)
                .add_modifier(Modifier::BOLD)
        } else if cfg.background_compaction {
            Style::default()
                .fg(t.green)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default()
                .fg(t.muted)
                .add_modifier(Modifier::UNDERLINED)
        };
        let label_style = if focused == 0 {
            Style::default()
                .fg(t.fg_bright)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.fg)
        };
        let mode_note = match mode {
            "native_background" => format!("  (native: {})", app.driver),
            "prepared_fallback" => format!("  (prepared: {})", app.driver),
            _ => format!("  (no native bg: {})", app.driver),
        };
        render_row(
            frame,
            8,
            Line::from(vec![
                Span::styled(
                    arrow,
                    Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
                ),
                Span::styled("Background compact  ", label_style),
                Span::styled(pill, pill_style),
                Span::styled(mode_note, Style::default().fg(t.muted)),
            ]),
        );
        if 8 < inner.height {
            push_clamped_hit(
                &mut hits,
                inner,
                Rect {
                    x: inner.x,
                    y: row_y,
                    width: inner.width,
                    height: 1,
                },
                UiHit::OverlayToggleBgCompaction,
            );
        }
    }

    // Row 9: Control 1 — Auto-compact threshold selector (step buttons + presets)
    {
        let row_y = inner.y.saturating_add(9);
        let arrow = if focused == 1 { "┃ " } else { "  " };
        let label_str = "Auto-compact at     ";
        let minus_lbl = "[-]";
        let val_lbl = match cfg.auto_compact_percent {
            Some(pct) => format!(" {:>2}% ", pct),
            None => " Auto ".to_string(),
        };
        let plus_lbl = "[+]";
        let label_style = if focused == 1 {
            Style::default()
                .fg(t.fg_bright)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.fg)
        };
        let step_style = if focused == 1 {
            Style::default().fg(t.cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.fg_soft)
        };
        let val_style = if focused == 1 {
            Style::default()
                .fg(t.accent_fg)
                .bg(t.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.yellow).add_modifier(Modifier::BOLD)
        };
        let mut spans = vec![
            Span::styled(
                arrow,
                Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
            ),
            Span::styled(label_str, label_style),
            Span::styled(minus_lbl, step_style),
            Span::styled(val_lbl.clone(), val_style),
            Span::styled(plus_lbl, step_style),
        ];

        let mut cx = inner
            .x
            .saturating_add((arrow.width() + label_str.width()) as u16);
        if 9 < inner.height {
            push_clamped_hit(
                &mut hits,
                inner,
                Rect {
                    x: cx,
                    y: row_y,
                    width: minus_lbl.width() as u16,
                    height: 1,
                },
                UiHit::OverlayCompactThresholdStep(-5),
            );
        }
        cx = cx.saturating_add((minus_lbl.width() + val_lbl.width()) as u16);
        if 9 < inner.height {
            push_clamped_hit(
                &mut hits,
                inner,
                Rect {
                    x: cx,
                    y: row_y,
                    width: plus_lbl.width() as u16,
                    height: 1,
                },
                UiHit::OverlayCompactThresholdStep(5),
            );
        }
        cx = cx.saturating_add(plus_lbl.width() as u16);

        // Render preset chips if width allows (`Auto` + percentage presets)
        if inner_w >= 52 {
            spans.push(Span::raw("  "));
            cx = cx.saturating_add(2);
            let mut choices: Vec<Option<u8>> = Vec::with_capacity(AUTO_COMPACT_PRESETS.len() + 1);
            choices.push(None);
            choices.extend(AUTO_COMPACT_PRESETS.iter().copied().map(Some));
            for choice in choices {
                let active = cfg.auto_compact_percent == choice;
                let plbl = match choice {
                    None if active => "[Auto]".to_string(),
                    None => " Auto ".to_string(),
                    Some(preset) if active => format!("[{preset}%]"),
                    Some(preset) => format!(" {preset}% "),
                };
                let pw = plbl.width() as u16;
                if cx.saturating_add(pw) > inner.x.saturating_add(inner.width) {
                    break;
                }
                let pstyle = if active {
                    Style::default().fg(t.cyan).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(t.muted)
                };
                spans.push(Span::styled(plbl, pstyle));
                if 9 < inner.height {
                    push_clamped_hit(
                        &mut hits,
                        inner,
                        Rect {
                            x: cx,
                            y: row_y,
                            width: pw,
                            height: 1,
                        },
                        UiHit::OverlayCompactThresholdSet(choice),
                    );
                }
                cx = cx.saturating_add(pw);
            }
        }
        render_row(frame, 9, Line::from(spans));
    }

    // Row 11: Control 2 — Immediate Compact Action Button
    {
        let row_y = inner.y.saturating_add(11);
        let arrow = if focused == 2 { "┃ " } else { "  " };
        let compact_style = if focused == 2 {
            Style::default()
                .fg(t.accent_fg)
                .bg(t.yellow)
                .add_modifier(Modifier::BOLD)
        } else if is_ready {
            Style::default()
                .fg(t.green)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default()
                .fg(t.yellow)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        };
        render_row(
            frame,
            11,
            Line::from(vec![
                Span::styled(
                    arrow,
                    Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
                ),
                Span::styled(compact_btn_lbl, compact_style),
            ]),
        );
        if 11 < inner.height {
            let x0 = inner.x.saturating_add(arrow.width() as u16);
            let w0 = compact_btn_lbl.width() as u16;
            push_clamped_hit(
                &mut hits,
                inner,
                Rect {
                    x: x0,
                    y: row_y,
                    width: w0,
                    height: 1,
                },
                UiHit::OverlayCompactContext,
            );
        }
    }

    // Row 12-15: Local Transcript Breakdown (compact)
    render_row(
        frame,
        12,
        Line::from(Span::styled(div_str, Style::default().fg(t.border))),
    );
    render_row(
        frame,
        13,
        Line::from(Span::styled(
            " Local Transcript",
            Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
        )),
    );
    let total_turns = app.turns.len() + app.hidden_earlier_turns;
    render_row(
        frame,
        14,
        Line::from(vec![
            Span::styled(" Turns: ", Style::default().fg(t.muted)),
            Span::styled(format!("{total_turns}"), Style::default().fg(t.fg)),
            Span::styled("   User: ", Style::default().fg(t.muted)),
            Span::styled(
                format!("{} tok", approx_tok(user_chars)),
                Style::default().fg(t.fg_soft),
            ),
            Span::styled("   Asst: ", Style::default().fg(t.muted)),
            Span::styled(
                format!("{} tok", approx_tok(asst_chars)),
                Style::default().fg(t.fg_soft),
            ),
        ]),
    );
    let mut row15 = vec![
        Span::styled(" Reasoning: ", Style::default().fg(t.muted)),
        Span::styled(
            format!("{} tok", approx_tok(thought_chars)),
            Style::default().fg(t.fg_soft),
        ),
        Span::styled("   Tools: ", Style::default().fg(t.muted)),
        Span::styled(format!("{tool_count}"), Style::default().fg(t.fg_soft)),
    ];
    if att_count > 0 {
        row15.push(Span::styled("   Files: ", Style::default().fg(t.muted)));
        row15.push(Span::styled(
            format!("{att_count} ({})", format_compact_bytes(att_bytes)),
            Style::default().fg(t.fg_soft),
        ));
    }
    render_row(frame, 15, Line::from(row15));

    // Bottom footer hints
    if let Some(foot) = shell.footer {
        let hint = if (foot.width as usize) < footer_hint_full.width() {
            footer_hint_short
        } else {
            footer_hint_full
        };
        render_modal_footer_hint(frame, foot, hint, None, t);
    }

    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}
