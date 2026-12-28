//! The harness switcher.

use super::*;

pub const HARNESS_LIST: &[(&str, &str, &str)] = &[
    ("antigravity", "Antigravity (agy)", "antigravity"),
    ("claudeAgent", "Claude Code", "claude"),
    ("codex", "Codex", "codex"),
    ("cursor", "Grok Build (Cursor)", "cursor"),
    ("pi", "Pi", "pi"),
    ("opencode", "OpenCode", "opencode"),
    ("kiro", "Kiro", "kiro"),
    ("muse", "Muse Code", "muse"),
    ("fx", "fx", "fx"),
    ("acpRegistry", "ACP Registry", "acp"),
];

pub fn available_harnesses_for_app(
    app: &AppState,
) -> Vec<(&'static str, &'static str, &'static str)> {
    if let Some(ref drivers) = app.configured_harnesses {
        let list: Vec<_> = HARNESS_LIST
            .iter()
            .copied()
            .filter(|(k, _, _)| {
                *k == app.driver || drivers.iter().any(|d| d.kind == *k && d.is_usable())
            })
            .collect();
        if !list.is_empty() {
            return list;
        }
    } else if app.drivers_loading {
        let active: Vec<_> = HARNESS_LIST
            .iter()
            .copied()
            .filter(|(k, _, _)| *k == app.driver)
            .collect();
        if !active.is_empty() {
            return active;
        }
    }
    HARNESS_LIST.to_vec()
}

pub fn filtered_harnesses_for_app(
    app: &AppState,
    query: &str,
) -> Vec<(&'static str, &'static str, &'static str)> {
    let q = query.trim().to_lowercase();
    available_harnesses_for_app(app)
        .into_iter()
        .filter(|(k, name, osc)| {
            q.is_empty()
                || k.to_lowercase().contains(&q)
                || name.to_lowercase().contains(&q)
                || osc.to_lowercase().contains(&q)
        })
        .collect()
}

pub(super) fn render_harness_switcher(
    frame: &mut Frame,
    full: Rect,
    app: &AppState,
    kitty_enabled: bool,
) -> OverlayLayout {
    let t = &app.theme;
    let total = available_harnesses_for_app(app).len();
    let all = filtered_harnesses_for_app(app, &app.overlay_query);
    let is_filtering = !app.overlay_query.trim().is_empty();
    let badge = if app.drivers_loading && app.configured_harnesses.is_none() {
        ("Detecting…".to_string(), t.cyan)
    } else if is_filtering {
        let fg = if all.is_empty() { t.muted } else { t.cyan };
        (format!("{} / {total}", all.len()), fg)
    } else {
        picker_badge(app, Some("harness"))
    };

    let icon_slot_w = harness_icon_slot_width(kitty_enabled);
    let full_hint = " Tab · ↑/↓ · Enter choose · Space handoff · Esc";
    let mut hits = Vec::new();
    let shell = render_picker_shell(
        frame,
        full,
        app,
        PickerShell {
            tab: PickerTab::Harness,
            title: "Switch Harness",
            badge,
            border_color: t.orange,
            placeholder: "Filter harnesses…",
            row_count: all.len(),
        },
        &mut hits,
    );

    let mut media = Vec::new();
    let mut win_start = 0usize;
    let mut win_end = 0usize;

    if all.is_empty() {
        render_modal_empty(frame, shell.body, "No matching harnesses.", t);
    } else {
        let sel_idx = app.overlay_selected.min(all.len().saturating_sub(1));
        let (start, end) = window_slice(all.len(), sel_idx, shell.body.height as usize);
        win_start = start;
        win_end = end;
        push_list_row_hits(&mut hits, shell.body, start, end);

        let row_w = shell.body.width as usize;
        let prefix_w = 2 + icon_slot_w + 1;
        for (offset, (key, name, osc)) in all[start..end].iter().enumerate() {
            let i = start + offset;
            let row_y = shell.body.y.saturating_add(offset as u16);
            let is_selected = i == sel_idx;
            let is_active = *key == app.driver;
            // The one the session moves to when the picker closes.
            let is_next = app.picker_switches() && *key == app.picker_driver();
            let is_marked = is_active || is_next;
            let (mark, mark_fg) = if is_next {
                ("● next", t.cyan)
            } else {
                ("● active", t.green)
            };
            let chrome = modal_row_chrome(is_selected, is_active, t.orange, t);

            let icon_span = render_harness_icon_span(
                key,
                row_y,
                shell.body.x.saturating_add(2),
                icon_slot_w,
                row_w.saturating_sub(2),
                HarnessIconMode::Inline1Row,
                kitty_enabled,
                is_selected,
                chrome.bg,
                t,
                &mut media,
            );

            let body_w = row_w.saturating_sub(prefix_w);
            let mut right_spans: Vec<Span<'static>> = Vec::new();
            let mut right_w = 0usize;
            if is_marked && body_w >= 26 {
                right_spans.push(Span::styled(
                    mark,
                    Style::default()
                        .fg(mark_fg)
                        .bg(chrome.bg)
                        .add_modifier(Modifier::BOLD),
                ));
                right_w += mark.width();
                if body_w >= 34 {
                    right_spans.push(Span::styled("  ", chrome.bg_style));
                    right_w += 2;
                }
            }
            if (!is_marked && body_w >= 24) || (is_marked && body_w >= 34) {
                let tag_fg = if is_selected { t.fg_soft } else { t.muted };
                right_spans.push(Span::styled(
                    (*osc).to_string(),
                    Style::default().fg(tag_fg).bg(chrome.bg),
                ));
                right_w += osc.width();
            } else if is_marked && (14..26).contains(&body_w) {
                right_spans.push(Span::styled(
                    "●",
                    Style::default()
                        .fg(mark_fg)
                        .bg(chrome.bg)
                        .add_modifier(Modifier::BOLD),
                ));
                right_w += 1;
            }
            if body_w > 0 {
                right_spans.push(Span::styled(" ", chrome.bg_style));
                right_w += 1;
            }

            let max_name_w = body_w.saturating_sub(right_w + 2).max(1);
            let disp_name = truncate_display(name, max_name_w);
            let name_style = if is_selected {
                Style::default()
                    .fg(t.fg_bright)
                    .bg(chrome.bg)
                    .add_modifier(Modifier::BOLD)
            } else if is_active {
                Style::default().fg(t.fg_bright).bg(chrome.bg)
            } else {
                Style::default().fg(t.fg).bg(chrome.bg)
            };
            let gap = body_w.saturating_sub(disp_name.width() + right_w);

            let mut spans = vec![
                chrome.rail,
                icon_span,
                Span::styled(" ", chrome.bg_style),
                Span::styled(disp_name, name_style),
            ];
            if gap > 0 {
                spans.push(Span::styled(" ".repeat(gap), chrome.bg_style));
            }
            spans.extend(right_spans);
            let spans = highlight_modal_spans(spans, 3, &app.overlay_query, t);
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
        let handoff_box = checkbox(app.harness_carry_context);
        let handoff_color = if app.harness_carry_context {
            t.green
        } else {
            t.muted
        };
        if foot.height >= 1 {
            push_clamped_hit(
                &mut hits,
                foot,
                Rect {
                    x: foot.x,
                    y: foot.y,
                    width: foot.width,
                    height: 1,
                },
                UiHit::OverlayToggleHandoff,
            );
            let handoff_label = if foot.width < 52 {
                "Carry context (Space)"
            } else {
                "Carry conversation context handoff (click/Space)"
            };
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        format!(" {handoff_box}"),
                        Style::default()
                            .fg(handoff_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(handoff_label, Style::default().fg(t.fg_soft)),
                ])),
                Rect {
                    x: foot.x,
                    y: foot.y,
                    width: foot.width,
                    height: 1,
                },
            );
        }
        if foot.height >= 2 {
            let h_hint = if foot.width < 52 {
                " Tab · Enter choose · Esc"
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
                h_hint,
                ModalScrollPos::from_window(app.overlay_selected, all.len(), win_start, win_end),
                t,
            );
        }
    }

    OverlayLayout {
        modal: shell.modal,
        hits,
        media,
    }
}
