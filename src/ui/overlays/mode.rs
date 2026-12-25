//! The permission modes to choose from, and bypass for all sessions below them.

use super::*;
use crate::state::permission::PermissionMode;

/// The modes, and the switch of bypass for all.
pub const MODE_ROWS: usize = PermissionMode::ALL.len() + 1;

pub fn mode_color(mode: PermissionMode, t: &Theme) -> Color {
    match mode {
        PermissionMode::Plan => t.cyan,
        PermissionMode::Ask => t.green,
        PermissionMode::Edits => t.yellow,
        PermissionMode::Auto => t.magenta,
        PermissionMode::Bypass => t.red,
    }
}

pub(super) fn render_mode_picker(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let current = app.permission_mode();
    let longest = PermissionMode::ALL.map(|m| m.description().width());
    let content = longest.into_iter().max().unwrap_or(0) + 4;
    let w = compact_modal_width(full, content, 40, 84);
    let h = compact_modal_height(full, MODE_ROWS * 2 + 2, 10, 18);
    let area = centered_fixed_rect(full, w, h);
    let badge = match app.is_lifted() {
        true => ("BYPASS ALL", t.red),
        false => (current.label(), mode_color(current, t)),
    };
    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title: "Permissions",
            badge: Some(badge),
            border_color: t.accent,
            header_rows: 0,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );
    let selected = app.overlay_selected.min(MODE_ROWS - 1);
    // Both lines of every row, or only the first where there is no room.
    let row_h = if shell.body.height as usize >= MODE_ROWS * 2 {
        2
    } else {
        1
    };
    let shown = (shell.body.height / row_h) as usize;
    let (first, end) = window_slice(MODE_ROWS, selected, shown);
    let width = shell.body.width as usize;
    let mut hits = Vec::new();
    for (row, idx) in (first..end).enumerate() {
        let (label, description, color, is_active, is_there) = match PermissionMode::ALL.get(idx) {
            Some(mode) => (
                mode.label(),
                mode.description(),
                mode_color(*mode, t),
                *mode == current,
                app.has_mode(*mode),
            ),
            None => (
                match app.bypass_all {
                    true => "[x] Bypass all sessions",
                    false => "[ ] Bypass all sessions",
                },
                "Lifts every mode but Plan, in all sessions, until eixo closes",
                t.red,
                app.bypass_all,
                true,
            ),
        };
        let description = if is_there {
            description
        } else {
            "This harness does not have it"
        };
        let chrome = modal_row_chrome(idx == selected, is_active, color, t);
        let label_style = Style::default()
            .fg(if is_there { color } else { t.muted })
            .bg(chrome.bg)
            .add_modifier(Modifier::BOLD);
        let mut spans = vec![chrome.rail.clone(), Span::styled(label, label_style)];
        if is_active && idx < PermissionMode::ALL.len() {
            let style = Style::default().fg(t.green).bg(chrome.bg);
            spans.push(Span::styled("  ● active", style));
        }
        let line = Rect {
            x: shell.body.x,
            y: shell.body.y + row as u16 * row_h,
            width: shell.body.width,
            height: 1,
        };
        render_padded_row(frame, line, spans, chrome.bg);
        if row_h == 2 {
            let text = truncate_display(description, width.saturating_sub(2));
            let style = Style::default().fg(t.muted).bg(chrome.bg);
            let below = Rect {
                y: line.y + 1,
                ..line
            };
            render_padded_row(
                frame,
                below,
                vec![chrome.rail, Span::styled(text, style)],
                chrome.bg,
            );
        }
        let both = Rect {
            height: row_h,
            ..line
        };
        push_clamped_hit(&mut hits, shell.body, both, UiHit::OverlayItem(idx));
    }
    if let Some(footer) = shell.footer {
        let scroll = ModalScrollPos::from_window(selected, MODE_ROWS, first, end);
        render_modal_footer_hint(frame, footer, " ↑↓ select · Enter/click · Esc", scroll, t);
    }
    OverlayLayout {
        modal: area,
        hits,
        media: Vec::new(),
    }
}
