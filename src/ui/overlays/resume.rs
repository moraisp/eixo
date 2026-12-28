//! The resume list.

use super::*;

pub fn filtered_resume_entries(app: &AppState) -> Vec<SessionIndexEntry> {
    let tokens: Vec<String> = app
        .overlay_query
        .split_whitespace()
        .map(|tok| tok.to_lowercase())
        .filter(|tok| !tok.is_empty())
        .collect();
    app.resume_cache
        .iter()
        .filter(|e| crate::state::history::cwd_matches(&e.cwd, &app.cwd))
        .filter(|e| {
            if tokens.is_empty() {
                return true;
            }
            let title = e.title.to_lowercase();
            let harness = e.harness.to_lowercase();
            let harness_lbl = harness_short_label(&e.harness).to_lowercase();
            let model = e.model.to_lowercase();
            let sid = e.session_id.to_lowercase();
            tokens.iter().all(|tok| {
                title.contains(tok)
                    || harness.contains(tok)
                    || harness_lbl.contains(tok)
                    || model.contains(tok)
                    || sid.contains(tok)
            })
        })
        .cloned()
        .collect()
}

pub(super) fn render_resume(
    frame: &mut Frame,
    full: Rect,
    app: &AppState,
    kitty_enabled: bool,
) -> OverlayLayout {
    let t = &app.theme;
    let total_count = app
        .resume_cache
        .iter()
        .filter(|e| crate::state::history::cwd_matches(&e.cwd, &app.cwd))
        .count();
    let entries = filtered_resume_entries(app);
    let filtered_count = entries.len();
    let is_filtering = !app.overlay_query.trim().is_empty();
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let count_badge = if is_filtering {
        format!("{filtered_count} / {total_count}")
    } else if total_count == 1 {
        "1 session".to_string()
    } else {
        format!("{total_count} sessions")
    };
    let badge_fg = if is_filtering && filtered_count > 0 {
        t.cyan
    } else {
        t.muted
    };
    let full_hint = " ↑/↓ navigate · Enter resume · Esc close";
    let icon_slot_w = harness_icon_slot_width(kitty_enabled);

    // Estimate a comfortable, uncluttered modal width from the visible entries.
    let prefix_w = 2 + icon_slot_w + 1;
    let max_card_w = entries
        .iter()
        .take(24)
        .map(|e| {
            let clean_title = one_line(&e.title);
            let title_disp = if clean_title.trim().is_empty() {
                "Untitled session"
            } else {
                clean_title.trim()
            };
            let age = format_relative_age(e.updated_at, now_secs);
            let is_active = !app.session_id.is_empty() && e.session_id == app.session_id;
            let right_w = usize::from(is_active)
                * ("● active".width() + usize::from(!age.is_empty()) * 2)
                + age.width()
                + 1;
            let line1_w = prefix_w + title_disp.width().min(48) + 3 + right_w;

            let harness_lbl = harness_short_label(&e.harness);
            let model_clean = e.model.trim();
            let has_model = !model_clean.is_empty() && model_clean != "default";
            let eff_w = e
                .effort
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| 3 + s.width())
                .unwrap_or(0);
            let spd_w = e
                .speed
                .as_deref()
                .filter(|s| !s.is_empty() && *s != "off" && *s != "normal" && *s != "default")
                .map(|s| 2 + s.width())
                .unwrap_or(0);
            let turns_lbl = if e.turn_count == 1 {
                "1 turn".to_string()
            } else {
                format!("{} turns", e.turn_count)
            };
            let mut line2_w = prefix_w + harness_lbl.width();
            if has_model {
                line2_w += 3 + model_clean.width() + eff_w + spd_w;
            }
            line2_w += 3 + turns_lbl.width();
            line2_w += 1;
            line1_w.max(line2_w)
        })
        .max()
        .unwrap_or(52);

    let header_w = " Resume Session ".width() + count_badge.width() + 6;
    let footer_min_w = full_hint.width() + 14;
    let content_w = header_w.max(footer_min_w).max(max_card_w);
    let max_w = (((full.width as u32) * 82 / 100) as u16).clamp(52, 86);
    let w = compact_modal_width(full, content_w, 48, max_w);

    let natural_list_rows = if entries.is_empty() {
        3usize
    } else {
        let show_cards = entries.len().min(8);
        show_cards * 3 - 1
    };
    let max_h = (((full.height as u32) * 78 / 100) as u16).max(8);
    let h = compact_modal_height(full, natural_list_rows + 4, 8, max_h);
    let area = centered_fixed_rect(full, w, h);

    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title: "Resume Session",
            badge: Some((&count_badge, badge_fg)),
            border_color: t.accent,
            header_rows: 1,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );

    if let Some(hdr) = shell.header {
        render_modal_search(
            frame,
            hdr,
            &app.overlay_query,
            "Type to filter by title, harness, model…",
            t,
        );
    }

    let list_area = shell.body;
    let mut hits = Vec::new();
    let mut media = Vec::new();
    let mut win_start = 0usize;
    let mut win_end = 0usize;

    if entries.is_empty() {
        let msg = if total_count == 0 {
            if app.git_worktree.is_some() {
                "No saved sessions in this worktree yet.".to_string()
            } else {
                "No saved sessions in this folder yet.".to_string()
            }
        } else {
            format!("No sessions match \"{}\"", app.overlay_query.trim())
        };
        render_modal_empty(frame, list_area, &msg, t);
    } else {
        let list_h = list_area.height;
        let card_h: u16 = if list_h >= 2 { 2 } else { 1 };
        let use_gap = card_h == 2 && list_h >= 5;
        let stride: u16 = if use_gap { 3 } else { card_h };
        let visible_cards = if use_gap {
            ((list_h as usize + 1) / 3).max(1)
        } else {
            (list_h as usize / card_h as usize).max(1)
        };
        let sel_idx = app.overlay_selected.min(entries.len().saturating_sub(1));
        let (start, end) = window_slice(entries.len(), sel_idx, visible_cards);
        win_start = start;
        win_end = end;

        let card_w = list_area.width as usize;
        let list_bottom = list_area.y.saturating_add(list_area.height);

        for (offset, entry) in entries[start..end].iter().enumerate() {
            let i = start + offset;
            let card_y = list_area
                .y
                .saturating_add((offset as u16).saturating_mul(stride));
            if card_y >= list_bottom {
                break;
            }
            let eff_card_h = card_h.min(list_bottom.saturating_sub(card_y));
            let card_rect = Rect {
                x: list_area.x,
                y: card_y,
                width: list_area.width,
                height: eff_card_h,
            };
            push_clamped_hit(&mut hits, list_area, card_rect, UiHit::OverlayItem(i));

            let is_selected = i == sel_idx;
            let is_active = !app.session_id.is_empty() && entry.session_id == app.session_id;
            let chrome = modal_row_chrome(is_selected, is_active, t.accent, t);
            let card_bg = chrome.bg;
            let bg_style = chrome.bg_style;
            let rail_span = chrome.rail;
            let h_color = harness_accent_color(&entry.harness, t);

            // Vertically center the Kitty PNG across both rows of a 2-line card!
            let icon_mode = if eff_card_h >= 2 {
                HarnessIconMode::Centered2Row
            } else {
                HarnessIconMode::Inline1Row
            };
            let icon_span = render_harness_icon_span(
                &entry.harness,
                card_rect.y,
                card_rect.x.saturating_add(2),
                icon_slot_w,
                card_w.saturating_sub(2),
                icon_mode,
                kitty_enabled,
                is_selected,
                card_bg,
                t,
                &mut media,
            );

            let raw_title = one_line(&entry.title);
            let trimmed_title = raw_title.trim();
            let base_title = if trimmed_title.is_empty() {
                "Untitled session"
            } else {
                trimmed_title
            };

            let age_str = format_relative_age(entry.updated_at, now_secs);
            let body_w = card_w.saturating_sub(prefix_w);
            let mut right_spans: Vec<Span<'static>> = Vec::new();
            let mut right_w = 0usize;

            let show_active_full = is_active && body_w >= 26;
            let show_active_dot = is_active && !show_active_full && body_w >= 16;
            let show_age = !age_str.is_empty()
                && body_w >= 16 + usize::from(show_active_full) * 10 + age_str.width();

            if show_active_full {
                right_spans.push(Span::styled(
                    "● active",
                    Style::default()
                        .fg(t.green)
                        .bg(card_bg)
                        .add_modifier(Modifier::BOLD),
                ));
                right_w += "● active".width();
                if show_age {
                    right_spans.push(Span::styled("  ", bg_style));
                    right_w += 2;
                }
            } else if show_active_dot {
                right_spans.push(Span::styled(
                    "●",
                    Style::default()
                        .fg(t.green)
                        .bg(card_bg)
                        .add_modifier(Modifier::BOLD),
                ));
                right_w += 1;
                if show_age {
                    right_spans.push(Span::styled(" ", bg_style));
                    right_w += 1;
                }
            }
            if show_age {
                let age_fg = if is_selected { t.fg_soft } else { t.muted };
                right_spans.push(Span::styled(
                    age_str.clone(),
                    Style::default().fg(age_fg).bg(card_bg),
                ));
                right_w += age_str.width();
            }
            // Right edge breathing space
            if body_w > 0 {
                right_spans.push(Span::styled(" ", bg_style));
                right_w += 1;
            }

            let min_gap = if right_w > 1 { 2 } else { 0 };
            let max_title_w = body_w.saturating_sub(right_w + min_gap).max(1);
            let disp_title = truncate_display(base_title, max_title_w);
            let title_style = if is_selected {
                Style::default()
                    .fg(t.fg_bright)
                    .bg(card_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.fg_bright).bg(card_bg)
            };
            let gap_w = body_w.saturating_sub(disp_title.width() + right_w);

            let mut line1_spans = vec![
                rail_span.clone(),
                icon_span,
                Span::styled(" ", bg_style),
                Span::styled(disp_title, title_style),
            ];
            if gap_w > 0 {
                line1_spans.push(Span::styled(" ".repeat(gap_w), bg_style));
            }
            line1_spans.extend(right_spans);
            let line1_spans = highlight_modal_spans(line1_spans, 3, &app.overlay_query, t);
            frame.render_widget(
                Paragraph::new(Line::from(line1_spans)),
                Rect {
                    x: card_rect.x,
                    y: card_rect.y,
                    width: card_rect.width,
                    height: 1,
                },
            );

            // Line 2: [rail] [indent] [Harness] · [model ◐ effort ⚡speed] · [turns] · [folder]
            if eff_card_h >= 2 {
                let mut line2_spans = vec![
                    rail_span,
                    Span::styled(" ".repeat(icon_slot_w + 1), bg_style),
                ];
                let avail_meta = card_w.saturating_sub(prefix_w + 1);
                let mut used_meta = 0usize;
                let sep_style = Style::default().fg(t.muted).bg(card_bg);

                let push_meta_group = |spans: &mut Vec<Span<'static>>,
                                       used: &mut usize,
                                       group: Vec<(String, Style)>,
                                       force_truncate: bool| {
                    let group_w: usize = group.iter().map(|(s, _)| s.width()).sum();
                    let sep_w = if *used > 0 { 3 } else { 0 };
                    if *used + sep_w + group_w <= avail_meta {
                        if sep_w > 0 {
                            spans.push(Span::styled(" · ", sep_style));
                            *used += 3;
                        }
                        for (txt, st) in group {
                            *used += txt.width();
                            spans.push(Span::styled(txt, st));
                        }
                    } else if force_truncate && avail_meta > *used + sep_w + 2 {
                        if sep_w > 0 {
                            spans.push(Span::styled(" · ", sep_style));
                            *used += 3;
                        }
                        let rem = avail_meta.saturating_sub(*used);
                        if let Some((txt, st)) = group.into_iter().next() {
                            let clipped = truncate_display(&txt, rem);
                            *used += clipped.width();
                            spans.push(Span::styled(clipped, st));
                        }
                    }
                };

                // Last harness used
                let h_label = harness_short_label(&entry.harness).to_string();
                let h_style = if is_selected {
                    Style::default().fg(h_color).bg(card_bg)
                } else {
                    Style::default().fg(t.muted).bg(card_bg)
                };
                push_meta_group(
                    &mut line2_spans,
                    &mut used_meta,
                    vec![(h_label, h_style)],
                    true,
                );

                // Last model used (+ optional effort & speed)
                let model_clean = entry.model.trim();
                if !model_clean.is_empty() && model_clean != "default" {
                    let model_style = Style::default()
                        .fg(if is_selected { t.cyan } else { t.fg_soft })
                        .bg(card_bg);
                    let mut model_group = vec![(model_clean.to_string(), model_style)];
                    if let Some(eff) = entry.effort.as_deref().filter(|s| !s.trim().is_empty()) {
                        model_group.push((
                            format!(" ◐ {}", eff.trim()),
                            Style::default().fg(t.magenta).bg(card_bg),
                        ));
                    }
                    if let Some(spd) = entry.speed.as_deref().filter(|s| {
                        !s.is_empty() && *s != "off" && *s != "normal" && *s != "default"
                    }) {
                        model_group.push((
                            format!(" ⚡{spd}"),
                            Style::default().fg(t.yellow).bg(card_bg),
                        ));
                    }
                    let model_group_w: usize = model_group.iter().map(|(s, _)| s.width()).sum();
                    if used_meta + 3 + model_group_w <= avail_meta {
                        push_meta_group(&mut line2_spans, &mut used_meta, model_group, false);
                    } else {
                        // Fall back to just model name if effort/speed made it too wide
                        push_meta_group(
                            &mut line2_spans,
                            &mut used_meta,
                            vec![(model_clean.to_string(), model_style)],
                            true,
                        );
                    }
                }

                // Turn count
                let turns_txt = if entry.turn_count == 1 {
                    "1 turn".to_string()
                } else {
                    format!("{} turns", entry.turn_count)
                };
                push_meta_group(
                    &mut line2_spans,
                    &mut used_meta,
                    vec![(turns_txt, Style::default().fg(t.muted).bg(card_bg))],
                    false,
                );

                let trail = card_w.saturating_sub(prefix_w + used_meta);
                if trail > 0 {
                    line2_spans.push(Span::styled(" ".repeat(trail), bg_style));
                }
                let line2_spans = highlight_modal_spans(line2_spans, 2, &app.overlay_query, t);
                frame.render_widget(
                    Paragraph::new(Line::from(line2_spans)),
                    Rect {
                        x: card_rect.x,
                        y: card_rect.y.saturating_add(1),
                        width: card_rect.width,
                        height: 1,
                    },
                );
            }
        }
    }

    if let Some(foot) = shell.footer {
        let left_hint = if foot.width < 46 {
            " ↑/↓ · Enter · Esc"
        } else {
            full_hint
        };
        render_modal_footer_hint(
            frame,
            foot,
            left_hint,
            ModalScrollPos::from_window(app.overlay_selected, entries.len(), win_start, win_end),
            t,
        );
    }

    OverlayLayout {
        modal: shell.modal,
        hits,
        media,
    }
}
