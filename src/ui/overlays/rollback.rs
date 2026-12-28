//! Two-step confirmation modal for rolling back files and conversation turns.

use super::*;
use crate::state::app::RollbackConfirmStep;

pub(super) fn render_rollback_confirm(
    frame: &mut Frame,
    full: Rect,
    app: &AppState,
) -> OverlayLayout {
    let t = &app.theme;
    let Some(state) = app.rollback_confirm.as_ref() else {
        return OverlayLayout::default();
    };

    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let drop_n = state.turns_to_drop;
    let kept_n = state.total_turns.saturating_sub(drop_n);
    let is_final = state.step == RollbackConfirmStep::ConfirmDestructive;

    let title = if is_final {
        "Confirm Destructive Rollback"
    } else {
        "Rollback Files & Conversation"
    };
    let badge_txt = format!(
        "Step {}/2 · -{drop_n} turn{}",
        if is_final { 2 } else { 1 },
        plural(drop_n)
    );
    let border_color = if is_final { t.red } else { t.yellow };

    let summary_turns = if state.restore_prompt {
        format!(
            " Drop {drop_n} turn{} (keep {kept_n}/{}) · restore prompt to composer",
            plural(drop_n),
            state.total_turns
        )
    } else {
        format!(
            " Drop {drop_n} turn{} (keep {kept_n}/{})",
            plural(drop_n),
            state.total_turns
        )
    };

    let scope_line = if state.include_outside_repo {
        " Scope: workspace snapshot + recoverable outside-repo files"
    } else {
        " Scope: workspace snapshot (repo only; outside repo excluded)"
    };

    let hint_full = if is_final {
        " ↑↓ select · Enter confirm choice · Backspace back · Esc/N cancel"
    } else {
        " ↑↓ select · Space/O toggle outside repo · Enter · Esc cancel"
    };

    let content_w = title
        .width()
        .saturating_add(badge_txt.width())
        .saturating_add(4)
        .max(summary_turns.width())
        .max(scope_line.width())
        .max(" Discards uncommitted & user edits since target; removes new files.".width())
        .max(hint_full.width());

    let w = compact_modal_width(full, content_w, 38, 74);
    let h = compact_modal_height(full, 16, 11, 18);
    let area = centered_fixed_rect(full, w, h);

    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title,
            badge: Some((&badge_txt, if is_final { t.red } else { t.yellow })),
            border_color,
            header_rows: 1,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );

    if let Some(hdr) = shell.header {
        if is_final {
            let warn = if hdr.width < 54 {
                " ⚠ Uncommitted/user edits lost!"
            } else {
                " ⚠ Uncommitted & user edits lost; new files removed!"
            };
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    truncate_display(warn, hdr.width as usize),
                    Style::default().fg(t.red).add_modifier(Modifier::BOLD),
                ))),
                hdr,
            );
        } else {
            let max_prev = (hdr.width as usize)
                .saturating_sub(state.target_label.width().saturating_add(6))
                .max(6);
            let shown_prev = truncate_display(&state.target_preview, max_prev);
            let line = if shown_prev.is_empty() {
                Line::from(Span::styled(
                    truncate_display(&format!(" {}", state.target_label), hdr.width as usize),
                    Style::default()
                        .fg(t.fg_bright)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(vec![
                    Span::styled(
                        format!(" {} ", state.target_label),
                        Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("\"{shown_prev}\""),
                        Style::default()
                            .fg(t.fg_bright)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ])
            };
            frame.render_widget(Paragraph::new(line), hdr);
        }
    }

    let body = shell.body;
    let mut hits = Vec::new();
    let mut cur_y = body.y;
    let body_end = body.y.saturating_add(body.height);

    // Summary lines at top of body when height permits.
    if body.height >= 5 && cur_y < body_end {
        let turns_text = if body.width < 50 {
            format!(
                " Drop {drop_n} turn{} (keep {kept_n}/{})",
                plural(drop_n),
                state.total_turns
            )
        } else {
            summary_turns.clone()
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_display(&turns_text, body.width as usize),
                Style::default().fg(t.fg_bright),
            ))),
            Rect {
                x: body.x,
                y: cur_y,
                width: body.width,
                height: 1,
            },
        );
        cur_y = cur_y.saturating_add(1);
    }
    if body.height >= 6 && cur_y < body_end {
        let line_text = if is_final {
            if body.width < 58 {
                if state.include_outside_repo {
                    " Scope: repo + outside-repo"
                } else {
                    " Scope: workspace (repo only)"
                }
            } else {
                scope_line
            }
        } else if body.width < 54 {
            " Snapshot restores workspace; step 2 confirms."
        } else {
            " Workspace snapshot restores files; nothing changes until step 2."
        };
        let line_style = if is_final {
            Style::default().fg(t.yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.muted)
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_display(line_text, body.width as usize),
                line_style,
            ))),
            Rect {
                x: body.x,
                y: cur_y,
                width: body.width,
                height: 1,
            },
        );
        cur_y = cur_y.saturating_add(1);
    }
    if is_final && body.height >= 9 && cur_y < body_end {
        let detail = if body.width < 66 {
            " New files removed; user edits lost."
        } else {
            " Discards uncommitted & user edits since target; removes new files."
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_display(detail, body.width as usize),
                Style::default().fg(t.red),
            ))),
            Rect {
                x: body.x,
                y: cur_y,
                width: body.width,
                height: 1,
            },
        );
        cur_y = cur_y.saturating_add(1);
    }
    if body.height >= 10 && cur_y < body_end {
        // Breathing room before action rows when vertical space permits.
        cur_y = cur_y.saturating_add(1);
    }

    let remaining_h = body_end.saturating_sub(cur_y);
    let selected = app.overlay_selected.min(2);
    let max_label_w = (body.width as usize).saturating_sub(3).max(6);
    let max_desc_w = (body.width as usize).saturating_sub(4).max(6);

    let toggle_label = if state.include_outside_repo {
        "[x] Include recoverable files outside repo"
    } else {
        "[ ] Include recoverable files outside repo"
    };
    let toggle_desc = if state.include_outside_repo {
        "On — also restore tracked files outside repo if recoverable"
    } else {
        "Off (default) — workspace/repo files only"
    };

    let rows: [(&str, &str, Color, bool); 3] = if is_final {
        [
            (
                "Cancel — keep files & conversation",
                "Safe default · nothing is changed",
                t.accent,
                false,
            ),
            (
                "Back to review",
                "Change outside-repo scope before confirming",
                t.yellow,
                false,
            ),
            (
                "Roll back files & conversation now",
                "Destructive · discards uncommitted changes to affected files",
                t.red,
                true,
            ),
        ]
    } else {
        // Put Continue at row 1 and Cancel (safe default) at row 2 so a double-click on
        // Step 1's Continue cannot land on Step 2's destructive confirm (row 2).
        [
            (toggle_label, toggle_desc, t.cyan, false),
            (
                "Continue to final confirmation →",
                "No files changed yet · opens destructive confirmation",
                t.yellow,
                false,
            ),
            (
                "Cancel — keep files & conversation",
                "Safe default · closes without changing files",
                t.accent,
                false,
            ),
        ]
    };

    let two_line_rows = remaining_h >= 6;
    for (idx, (label, desc, accent, destructive)) in rows.iter().enumerate() {
        if cur_y >= body_end {
            break;
        }
        let is_sel = selected == idx;
        let chrome = modal_row_chrome(is_sel, false, *accent, t);
        let title_fg = if *destructive { t.red } else { t.fg_bright };
        let title_style = if is_sel {
            Style::default()
                .fg(title_fg)
                .bg(chrome.bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(title_fg).bg(chrome.bg)
        };
        let desc_style = if is_sel {
            Style::default().fg(t.fg_soft).bg(chrome.bg)
        } else {
            Style::default().fg(t.muted).bg(chrome.bg)
        };
        let row_h = if two_line_rows && cur_y + 1 < body_end {
            2
        } else {
            1
        };
        let row_rect = Rect {
            x: body.x,
            y: cur_y,
            width: body.width,
            height: row_h,
        };
        render_padded_row(
            frame,
            Rect {
                x: row_rect.x,
                y: row_rect.y,
                width: row_rect.width,
                height: 1,
            },
            vec![
                chrome.rail.clone(),
                Span::styled(truncate_display(label, max_label_w), title_style),
            ],
            chrome.bg,
        );
        if row_h == 2 {
            render_padded_row(
                frame,
                Rect {
                    x: row_rect.x,
                    y: row_rect.y.saturating_add(1),
                    width: row_rect.width,
                    height: 1,
                },
                vec![
                    chrome.rail,
                    Span::styled(truncate_display(desc, max_desc_w), desc_style),
                ],
                chrome.bg,
            );
        }
        push_clamped_hit(&mut hits, body, row_rect, UiHit::OverlayItem(idx));
        cur_y = cur_y.saturating_add(row_h);
    }

    if let Some(foot) = shell.footer {
        let hint = if foot.width < 52 {
            if is_final {
                " ↑↓ · Enter · Backspace · Esc cancel"
            } else {
                " Space toggle · Enter · Esc cancel"
            }
        } else {
            hint_full
        };
        render_modal_footer_hint(frame, foot, hint, None, t);
    }

    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}
