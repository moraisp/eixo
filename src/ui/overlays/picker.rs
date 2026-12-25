//! The modal that the Harness, Model and Team tabs share: its size, tabs and filter.

use super::*;

const PICKER_WIDTH: u16 = 58;
const PICKER_MAX_ROWS: usize = 12;
/// Borders, tabs, filter, two dividers and two footer rows.
const PICKER_CHROME_ROWS: u16 = 8;

/// Every tab has the same width and top edge, so the tabs stay put when switching between them.
fn picker_rect(full: Rect, row_count: usize) -> Rect {
    let height_for = |rows: usize| {
        let wanted = rows.clamp(1, PICKER_MAX_ROWS) as u16 + PICKER_CHROME_ROWS;
        wanted.min(full.height.saturating_sub(2)).max(1)
    };
    let tallest = centered_fixed_rect(
        full,
        PICKER_WIDTH.min(full.width.saturating_sub(2)),
        height_for(PICKER_MAX_ROWS),
    );
    Rect {
        height: height_for(row_count).min(tallest.height),
        ..tallest
    }
}

pub(super) struct PickerShell<'a> {
    pub(super) tab: PickerTab,
    pub(super) title: &'a str,
    pub(super) badge: (String, Color),
    pub(super) border_color: Color,
    pub(super) placeholder: &'a str,
    pub(super) row_count: usize,
}

/// Draws all but the rows and the footer.
pub(super) fn render_picker_shell(
    frame: &mut Frame,
    full: Rect,
    app: &AppState,
    spec: PickerShell<'_>,
    hits: &mut Vec<HitRegion>,
) -> ModalShell {
    let t = &app.theme;
    let shell = render_modal_shell(
        frame,
        picker_rect(full, spec.row_count),
        ModalShellSpec {
            title: spec.title,
            badge: Some((&spec.badge.0, spec.badge.1)),
            border_color: spec.border_color,
            header_rows: 2,
            footer_rows: 2,
            dividers: true,
        },
        t,
    );
    let Some(header) = shell.header else {
        return shell;
    };
    let tabs = Rect {
        height: 1,
        ..header
    };
    let mut spans = Vec::new();
    let mut x = tabs.x;
    for tab in PickerTab::ALL {
        let label = format!(" {} ", tab.label());
        let width = label.width() as u16;
        let style = if tab == spec.tab {
            Style::default()
                .fg(t.accent_fg)
                .bg(t.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.muted)
        };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(label, style));
        let area = Rect {
            x: x.saturating_add(1),
            width,
            ..tabs
        };
        push_clamped_hit(hits, tabs, area, UiHit::OverlayPickerTab(tab));
        x = x.saturating_add(width + 1);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), tabs);
    if header.height > 1 {
        let filter = Rect {
            y: header.y + 1,
            height: 1,
            ..header
        };
        render_modal_search(frame, filter, &app.overlay_query, spec.placeholder, t);
    }
    shell
}

/// The corner of the modal: where the session goes when it closes, that the session is not open
/// yet, or else the shortcut of the tab.
pub(super) fn picker_badge(app: &AppState, target: Option<&str>) -> (String, Color) {
    if app.picker_switches() {
        let harness = harness_short_label(app.picker_driver());
        return (format!("→ {harness} on close"), app.theme.cyan);
    }
    if app.session_state == SessionState::Opening {
        return ("Connecting…".into(), app.theme.cyan);
    }
    let combo = target.and_then(|t| {
        resolve_shortcut_for_target(t, &app.settings.shortcuts, &app.plugins.commands)
    });
    (combo.unwrap_or_default(), app.theme.muted)
}
