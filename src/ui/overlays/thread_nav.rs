//! Moving around in a thread: turn jump, message actions, find.

use super::*;

pub fn filtered_turn_jumps(app: &AppState) -> Vec<(usize, String, String)> {
    let q = app.overlay_query.trim().to_lowercase();
    app.turns
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            q.is_empty()
                || t.user_prompt.to_lowercase().contains(&q)
                || t.group_summary.to_lowercase().contains(&q)
        })
        .map(|(i, t)| {
            let p: String = sanitize_terminal_text(t.user_prompt.lines().next().unwrap_or(""))
                .chars()
                .take(64)
                .collect();
            (i, p, sanitize_terminal_text(&t.group_summary))
        })
        .collect()
}

pub(super) fn render_turn_jump(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let total = app.turns.len();
    let hits_list = filtered_turn_jumps(app);
    let is_filtering = !app.overlay_query.trim().is_empty();
    let badge_txt = if is_filtering {
        format!("{} / {total}", hits_list.len())
    } else {
        resolve_shortcut_for_target("jump", &app.settings.shortcuts, &app.plugins.commands)
            .unwrap_or_else(|| "Ctrl+G".to_string())
    };
    let badge_fg = if is_filtering && !hits_list.is_empty() {
        t.cyan
    } else {
        t.muted
    };
    let full_hint = " ↑/↓ navigate · Enter jump · Esc close";
    let max_row_w = hits_list
        .iter()
        .map(|(idx, prompt, summary)| {
            let num_w = format!("#{:<2} ", app.hidden_earlier_turns + idx + 1).width();
            let sum_w = if summary.is_empty() {
                0
            } else {
                summary.width() + 4
            };
            2 + num_w + prompt.width() + sum_w + 1
        })
        .max()
        .unwrap_or("  No matching turns.".width());
    let content_w = (" Jump to Turn ".width() + badge_txt.width() + 6)
        .max(full_hint.width() + 10)
        .max(max_row_w);
    let max_w = (((full.width as u32) * 78 / 100) as u16).clamp(50, 86);
    let list_rows = hits_list.len().clamp(1, 14);
    let max_h = (((full.height as u32) * 74 / 100) as u16).max(8);
    let w = compact_modal_width(full, content_w, 42, max_w);
    let h = compact_modal_height(full, 1 + 1 + list_rows + 1 + 1, 7, max_h);
    let area = centered_fixed_rect(full, w, h);

    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title: "Jump to Turn",
            badge: Some((&badge_txt, badge_fg)),
            border_color: t.orange,
            header_rows: 1,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );

    if let Some(hdr) = shell.header {
        render_modal_search(frame, hdr, &app.overlay_query, "Filter turns by prompt…", t);
    }

    let mut hits = Vec::new();
    let mut win_start = 0usize;
    let mut win_end = 0usize;
    if hits_list.is_empty() {
        render_modal_empty(frame, shell.body, "No matching turns.", t);
    } else {
        let sel_idx = app.overlay_selected.min(hits_list.len().saturating_sub(1));
        let (start, end) = window_slice(hits_list.len(), sel_idx, shell.body.height as usize);
        win_start = start;
        win_end = end;
        push_list_row_hits(&mut hits, shell.body, start, end);

        let row_w = shell.body.width as usize;
        for (offset, (idx, prompt, summary)) in hits_list[start..end].iter().enumerate() {
            let i = start + offset;
            let row_y = shell.body.y.saturating_add(offset as u16);
            let is_sel = i == sel_idx;
            let chrome = modal_row_chrome(is_sel, false, t.orange, t);
            let num_str = format!("#{:<2} ", app.hidden_earlier_turns + idx + 1);
            let tail_str = if summary.is_empty() {
                String::new()
            } else {
                format!("  {summary}")
            };
            let avail = row_w.saturating_sub(2 + num_str.width() + 1);
            let show_tail = !tail_str.is_empty() && avail > tail_str.width() + 12;
            let prompt_w = if show_tail {
                avail.saturating_sub(tail_str.width())
            } else {
                avail
            };
            let disp_prompt = truncate_display(prompt, prompt_w);
            let prompt_style = if is_sel {
                Style::default()
                    .fg(t.fg_bright)
                    .bg(chrome.bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.fg).bg(chrome.bg)
            };
            let mut spans = vec![
                chrome.rail,
                Span::styled(
                    num_str,
                    Style::default()
                        .fg(t.orange)
                        .bg(chrome.bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(disp_prompt, prompt_style),
            ];
            if show_tail {
                spans.push(Span::styled(
                    tail_str,
                    Style::default().fg(t.muted).bg(chrome.bg),
                ));
            }
            let spans = highlight_modal_spans(spans, 2, &app.overlay_query, t);
            render_padded_row(
                frame,
                Rect {
                    x: shell.body.x,
                    y: row_y,
                    width: shell.body.width,
                    height: 1,
                },
                spans,
                chrome.bg,
            );
        }
    }

    if let Some(foot) = shell.footer {
        let jump_hint = if foot.width < 44 {
            " ↑/↓ · Enter · Esc"
        } else {
            full_hint
        };
        render_modal_footer_hint(
            frame,
            foot,
            jump_hint,
            ModalScrollPos::from_window(app.overlay_selected, hits_list.len(), win_start, win_end),
            t,
        );
    }
    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}

pub(super) fn render_message_actions(
    frame: &mut Frame,
    full: Rect,
    app: &AppState,
) -> OverlayLayout {
    let t = &app.theme;
    let Some(target) = app.message_action_target else {
        return OverlayLayout::default();
    };
    let Some(turn) = app.turns.get(target.turn_idx) else {
        return OverlayLayout::default();
    };

    let abs_turn = app.hidden_earlier_turns + target.turn_idx + 1;
    let abs_total = app.hidden_earlier_turns + app.turns.len();
    let role_label = match target.role {
        MessageRole::User => "You",
        MessageRole::Assistant => "Assistant",
    };
    let title = format!(" Message Actions · Turn {abs_turn}/{abs_total} ({role_label}) ");

    let kept_abs = app.hidden_earlier_turns + target.kept_turns();
    let dropped = target.dropped_turns(app.turns.len());
    let can_return = target.can_return(app.turns.len());

    let raw_preview = match target.role {
        MessageRole::User => {
            if !turn.user_prompt.trim().is_empty() {
                turn.user_prompt.clone()
            } else if !turn.attachments.is_empty() {
                let n = turn.attachments.len();
                format!("Attached {n} item{}", if n == 1 { "" } else { "s" })
            } else {
                "(empty prompt)".into()
            }
        }
        MessageRole::Assistant => {
            let reply = turn.visible_assistant_text(app.global_collapsed);
            if !reply.trim().is_empty() {
                reply
            } else {
                "(assistant message)".into()
            }
        }
    };
    let single_line_preview: String = sanitize_terminal_text(&raw_preview)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let fork_desc = match target.role {
        MessageRole::User => {
            if kept_abs == 0 {
                "New session starting fresh · restores prompt to composer".into()
            } else {
                format!(
                    "New session keeping {kept_abs} earlier turn{} · prompt in composer",
                    plural(kept_abs)
                )
            }
        }
        MessageRole::Assistant => {
            if dropped == 0 {
                format!(
                    "New session keeping all {kept_abs} turn{}",
                    plural(kept_abs)
                )
            } else {
                format!(
                    "New session keeping {kept_abs} turn{} (up to this reply)",
                    plural(kept_abs)
                )
            }
        }
    };
    let return_desc = if !can_return {
        "Already at latest message — no later turns to clear".into()
    } else if target.restores_prompt() {
        format!(
            "Clear {dropped} turn{} from context · keep files · edit prompt",
            plural(dropped)
        )
    } else {
        format!(
            "Clear {dropped} later turn{} from context · keep workspace files",
            plural(dropped)
        )
    };

    let rollback_desc = if !can_return {
        "Already at latest message — no later turns to roll back".into()
    } else if target.restores_prompt() {
        format!(
            "Revert {dropped} turn{} & files · 2-step confirm · edit prompt",
            plural(dropped)
        )
    } else {
        format!(
            "Revert {dropped} later turn{} & files · 2-step confirm",
            plural(dropped)
        )
    };

    let notice_full = if app.is_running {
        " ⚠ Stop the active turn (Esc) first."
    } else {
        " Return keeps files · Rollback reverts files (2-step confirm)"
    };
    let full_hint = if can_return {
        " ↑↓ select · Enter · F fork · R return · B rollback · Esc"
    } else {
        " Click/Enter confirm · F fork · Esc close"
    };
    let content_w = title
        .width()
        .max(6 + single_line_preview.width().min(56))
        .max(" ▸ Return to this message (clean context)".width())
        .max(" ▸ Rollback files & conversation".width())
        .max(3 + fork_desc.width())
        .max(3 + return_desc.width())
        .max(3 + rollback_desc.width())
        .max(notice_full.width())
        .max(full_hint.width());
    let w = compact_modal_width(full, content_w, 40, 72);
    let h = compact_modal_height(full, 15, 11, 17);
    let area = centered_fixed_rect(full, w, h);

    let badge_txt = format!("Turn {abs_turn}/{abs_total} · {role_label}");
    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title: "Message Actions",
            badge: Some((&badge_txt, t.muted)),
            border_color: t.accent,
            header_rows: 1,
            footer_rows: 2,
            dividers: true,
        },
        t,
    );

    let max_prev_w = (shell.inner.width as usize).saturating_sub(6).max(8);
    let shown_preview = truncate_display(&single_line_preview, max_prev_w);
    let preview_icon = match target.role {
        MessageRole::User => "›",
        MessageRole::Assistant => "◆",
    };

    if let Some(hdr) = shell.header {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(" {preview_icon} "),
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("\"{shown_preview}\""),
                    Style::default()
                        .fg(t.fg_bright)
                        .add_modifier(Modifier::ITALIC),
                ),
            ])),
            hdr,
        );
    }

    let options_area = shell.body;
    let mut hits = Vec::new();
    let max_opt_w = (options_area.width as usize).saturating_sub(4).max(8);
    let selected = app.overlay_selected.min(2);

    let options: [(&str, &str, bool, bool); 3] = [
        ("Fork from this message", &fork_desc, true, false),
        (
            "Return to this message (clean context)",
            &return_desc,
            can_return,
            false,
        ),
        (
            "Rollback files & conversation",
            &rollback_desc,
            can_return,
            true,
        ),
    ];

    let gap: u16 = if options_area.height >= 8 { 1 } else { 0 };
    let two_line_rows = options_area.height >= 6;
    let mut cur_y = options_area.y;
    for (idx, (label, desc, enabled, destructive)) in options.iter().enumerate() {
        if cur_y >= options_area.y.saturating_add(options_area.height) {
            break;
        }
        let is_sel = selected == idx;
        let rail_color = if !*enabled {
            t.muted
        } else if *destructive {
            t.red
        } else {
            t.accent
        };
        let chrome = modal_row_chrome(is_sel, false, rail_color, t);
        let title_text = truncate_display(label, (options_area.width as usize).saturating_sub(3));
        let desc_text = truncate_display(desc, max_opt_w);

        let title_fg = if !*enabled {
            t.muted
        } else if *destructive {
            t.red
        } else {
            t.fg_bright
        };
        let title_style = if is_sel {
            Style::default()
                .fg(title_fg)
                .bg(chrome.bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(title_fg).bg(chrome.bg)
        };
        let desc_style = if is_sel && *enabled {
            Style::default().fg(t.fg_soft).bg(chrome.bg)
        } else if *enabled {
            Style::default().fg(t.muted).bg(chrome.bg)
        } else {
            Style::default()
                .fg(t.muted)
                .bg(chrome.bg)
                .add_modifier(Modifier::ITALIC)
        };

        let row_h =
            if two_line_rows && cur_y + 1 < options_area.y.saturating_add(options_area.height) {
                2
            } else {
                1
            };
        let card_rect = Rect {
            x: options_area.x,
            y: cur_y,
            width: options_area.width,
            height: row_h,
        };
        render_padded_row(
            frame,
            Rect {
                x: card_rect.x,
                y: card_rect.y,
                width: card_rect.width,
                height: 1,
            },
            vec![chrome.rail.clone(), Span::styled(title_text, title_style)],
            chrome.bg,
        );
        if row_h == 2 {
            render_padded_row(
                frame,
                Rect {
                    x: card_rect.x,
                    y: card_rect.y.saturating_add(1),
                    width: card_rect.width,
                    height: 1,
                },
                vec![chrome.rail, Span::styled(desc_text, desc_style)],
                chrome.bg,
            );
        }
        push_clamped_hit(&mut hits, options_area, card_rect, UiHit::OverlayItem(idx));
        cur_y = cur_y.saturating_add(row_h).saturating_add(gap);
    }

    if let Some(foot) = shell.footer {
        let note_line = if app.is_running {
            Line::from(Span::styled(
                truncate_display(notice_full, foot.width as usize),
                Style::default().fg(t.yellow),
            ))
        } else {
            let notice = if foot.width < 46 {
                " Return: context · Rollback: files"
            } else if foot.width < 60 {
                " Return keeps files · Rollback reverts files."
            } else {
                notice_full
            };
            Line::from(Span::styled(
                truncate_display(notice, foot.width as usize),
                Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
            ))
        };
        if foot.height >= 1 {
            frame.render_widget(
                Paragraph::new(note_line),
                Rect {
                    x: foot.x,
                    y: foot.y,
                    width: foot.width,
                    height: 1,
                },
            );
        }
        if foot.height >= 2 {
            let hint = if !can_return {
                full_hint
            } else if foot.width < 56 {
                " F fork · R return · B rollback · Esc"
            } else {
                full_hint
            };
            render_modal_footer_hint(
                frame,
                Rect {
                    x: foot.x,
                    y: foot.y.saturating_add(1),
                    width: foot.width,
                    height: 1,
                },
                hint,
                None,
                t,
            );
        }
    }

    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}

pub(super) fn render_find_bar(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let h = 3u16.min(full.height);
    let area = Rect {
        x: full.x,
        y: full.y + full.height.saturating_sub(h),
        width: full.width,
        height: h,
    };
    frame.render_widget(Clear, area);
    let empty_query = app.overlay_query.trim().is_empty();
    let count = if empty_query {
        String::new()
    } else if app.find_matches.is_empty() {
        "0 matches".into()
    } else {
        format!("{} / {}", app.find_idx + 1, app.find_matches.len())
    };
    let count_color = if app.find_matches.is_empty() {
        t.red
    } else {
        t.cyan
    };
    let hint = if area.width >= 64 {
        "   Enter/↓ next · ↑ prev · Esc close"
    } else if area.width >= 48 {
        "  ↓/↑ · Esc"
    } else {
        ""
    };
    let line = if empty_query {
        let fixed_w = "  ⌕ ".width() + "▏".width() + hint.width();
        let max_ph_w = (area.width.saturating_sub(2) as usize).saturating_sub(fixed_w);
        let ph = truncate_display("Type to search…", max_ph_w);
        Line::from(vec![
            Span::styled(
                "  ⌕ ",
                Style::default().fg(t.orange).add_modifier(Modifier::BOLD),
            ),
            Span::styled("▏", Style::default().fg(t.orange)),
            Span::styled(
                ph,
                Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
            ),
            Span::styled(hint, Style::default().fg(t.muted)),
        ])
    } else {
        let fixed_w = "  ⌕ ".width() + "▏".width() + "   ".width() + count.width() + hint.width();
        let max_query_w = (area.width.saturating_sub(2) as usize).saturating_sub(fixed_w);
        let shown_query = end_that_fits(&app.overlay_query, max_query_w);
        Line::from(vec![
            Span::styled(
                "  ⌕ ",
                Style::default().fg(t.orange).add_modifier(Modifier::BOLD),
            ),
            Span::styled(shown_query.to_string(), Style::default().fg(t.fg_bright)),
            Span::styled("▏", Style::default().fg(t.orange)),
            Span::styled("   ", Style::default()),
            Span::styled(
                count,
                Style::default()
                    .fg(count_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(hint, Style::default().fg(t.muted)),
        ])
    };
    frame.render_widget(
        Paragraph::new(line).block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .style(Style::default().bg(t.surface))
                .border_style(Style::default().fg(t.orange)),
        ),
        area,
    );
    OverlayLayout {
        modal: area,
        hits: Vec::new(),
        media: Vec::new(),
    }
}
