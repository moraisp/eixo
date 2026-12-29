//! A session of someone else: one line that says what it is, and its conversation.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::state::app::{AppState, Overlay, PaneRole, SessionState};
use crate::team::report::duration_label;
use crate::ui::kitty_media::KittyMediaManager;
use crate::ui::layout::LayoutAreas;
use crate::ui::modal::{harness_icon_slot_width, render_harness_icon_span, HarnessIconMode};
use crate::ui::overlays::{HitRegion, UiHit};
use crate::ui::text::{one_line, sanitize_terminal_text, truncate_display};
use crate::ui::timeline::{render_timeline, VisibleMediaSlot};

pub fn render_viewer(
    frame: &mut Frame,
    app: &mut AppState,
    kitty: &mut KittyMediaManager,
) -> LayoutAreas {
    let full = frame.area();
    let waits = app.pending_requests.first().map(|r| r.title.clone());
    let [header, notice, body] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(waits.is_some())),
        Constraint::Min(1),
    ])
    .areas(full);

    let mut ui_hits = Vec::new();
    let mut media = Vec::new();
    render_header(frame, header, app, kitty.enabled, &mut media);
    if app.role == PaneRole::Worker {
        ui_hits.push(HitRegion {
            area: header,
            hit: UiHit::LeaveView,
        });
    }
    if let Some(title) = waits {
        let place = match app.role {
            PaneRole::Worker => "Esc to go back and answer",
            _ => "answer it in the main session",
        };
        let title = one_line(&title);
        let text = format!(" ◐ Waits for you: {title} — {place}");
        frame.render_widget(
            Paragraph::new(truncate_display(&text, notice.width as usize)).style(
                Style::default()
                    .fg(app.theme.yellow)
                    .bg(app.theme.surface)
                    .add_modifier(Modifier::BOLD),
            ),
            notice,
        );
    }
    let (prompt_indices, scroll_y, total_lines, hit_rows, slots, timeline_plain_lines, sticky) =
        render_timeline(frame, body, app, kitty);
    ui_hits.extend(sticky);
    media.extend(slots);

    let mut overlay_rect = None;
    if app.overlay != Overlay::None {
        let kitty_enabled = kitty.enabled;
        let overlay = crate::ui::overlays::render_overlay_with_media(
            frame,
            full,
            app,
            Some(kitty),
            kitty_enabled,
        );
        app.end_doc_scroll();
        overlay_rect = Some(overlay.modal);
        ui_hits.extend(overlay.hits);
        // Prevent header/timeline Kitty graphics from punching through the open modal.
        media.retain(|slot| {
            slot.screen_row < overlay.modal.y
                || slot.screen_row >= overlay.modal.bottom()
                || slot.screen_col >= overlay.modal.right()
                || slot.screen_col.saturating_add(slot.cols) <= overlay.modal.x
        });
        media.extend(overlay.media);
    }
    LayoutAreas {
        timeline: body,
        composer: Rect::default(),
        composer_text_rect: Rect::default(),
        status_drawer: Rect::default(),
        request_card: Rect::default(),
        bg_panel: Rect::default(),
        bg_terminal: Rect::default(),
        scroll_y,
        prompt_indices,
        total_lines,
        hit_rows,
        visible_media: media,
        timeline_plain_lines,
        ui_hits,
        overlay_rect,
        popup_rect: None,
    }
}

/// ` ◈ exec-1 · Fix the parser        GPT-6 ◐ low · 12% · ⠋ Editing 42s`
fn render_header(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    kitty_enabled: bool,
    media: &mut Vec<VisibleMediaSlot>,
) {
    let t = &app.theme;
    let bg = t.surface_alt;
    let on_bar = |fg: Color| Style::default().fg(fg).bg(bg);
    let width = area.width as usize;
    // Until the session answered, its harness is not known here.
    let known = !app.effective_model_slug().is_empty() || app.role == PaneRole::Worker;
    let mut left = vec![Span::styled(" ", on_bar(t.fg))];
    let mut used = 1;
    if known {
        let slot = harness_icon_slot_width(kitty_enabled);
        left.push(render_harness_icon_span(
            &app.osc_app,
            area.y,
            area.x + 1,
            slot,
            width.saturating_sub(1),
            HarnessIconMode::Inline1Row,
            kitty_enabled,
            false,
            bg,
            t,
            media,
        ));
        left.push(Span::styled(" ", on_bar(t.fg)));
        used += slot + 1;
    }

    let mut right: Vec<Span<'static>> = Vec::new();
    if let Some(toast) = app.active_toast() {
        let toast = one_line(toast);
        right.push(Span::styled(toast, on_bar(t.yellow)));
    } else {
        // The first to go when there is no room for all.
        let mut parts = Vec::new();
        if known && width >= 60 {
            let model = app.effective_model_name();
            if !model.is_empty() {
                let effort = app.effort.as_deref().map(|e| format!(" ◐ {e}"));
                let model = format!("{model}{}", effort.unwrap_or_default());
                parts.push(Span::styled(
                    sanitize_terminal_text(&model),
                    on_bar(t.orange),
                ));
            }
        }
        if let (Some(used), Some(window)) = (app.used_tokens, app.context_window) {
            if window > 0 && width >= 40 {
                let percent = (used * 100 / window).min(100);
                parts.push(Span::styled(format!("{percent}%"), on_bar(t.muted)));
            }
        }
        let (state, color) = state_label(app);
        parts.push(Span::styled(state, on_bar(color)));
        for (at, part) in parts.into_iter().enumerate() {
            if at > 0 {
                right.push(Span::styled(" · ", on_bar(t.muted)));
            }
            right.push(part);
        }
    }
    if app.role == PaneRole::Worker && width >= 90 {
        right.push(Span::styled("  Esc back", on_bar(t.muted)));
    }
    right.push(Span::styled(" ", on_bar(t.fg)));
    let right_w: usize = right.iter().map(|s| s.content.width()).sum();
    let right_w = right_w.min(width.saturating_sub(used));

    let title = one_line(&app.title);
    let title = truncate_display(&title, width.saturating_sub(used + right_w + 1));
    left.push(Span::styled(
        title,
        on_bar(t.fg_bright).add_modifier(Modifier::BOLD),
    ));
    let style = Style::default().bg(bg);
    frame.render_widget(Paragraph::new(Line::from(left)).style(style), area);
    let right_area = Rect {
        x: area.x + area.width.saturating_sub(right_w as u16),
        width: right_w as u16,
        ..area
    };
    frame.render_widget(Paragraph::new(Line::from(right)).style(style), right_area);
}

fn state_label(app: &AppState) -> (String, Color) {
    let t = &app.theme;
    if app.session_state != SessionState::Live {
        return match (app.session_state, app.turns.is_empty()) {
            (SessionState::Failed, _) if app.open_error.is_some() => ("✗ failed".into(), t.red),
            (_, true) => ("connecting…".into(), t.muted),
            (_, false) => ("○ asleep".into(), t.muted),
        };
    }
    if !app.pending_requests.is_empty() {
        return ("◐ waiting".into(), t.yellow);
    }
    if app.is_running {
        let elapsed = app.turn_started_at.map(|at| duration_label(at.elapsed()));
        let label = format!(
            "{} {} {}",
            app.spinner_glyph(),
            app.effective_activity().label(),
            elapsed.unwrap_or_default()
        );
        return (label.trim_end().to_string(), t.magenta);
    }
    let failed = app.turns.last().is_some_and(|turn| turn.status == "failed");
    if failed {
        ("✗ failed".into(), t.red)
    } else {
        ("● idle".into(), t.green)
    }
}
