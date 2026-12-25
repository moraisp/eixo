//! The card that a plugin has opened. The plugin says what is on it, this file how it looks.

use super::*;
use crate::state::plugins::{CardInput, CardRow, CardTab, Piece, PluginCard};

const MIN_WIDTH: u16 = 38;
const MAX_WIDTH: u16 = 100;
const LABEL_COLS: usize = 20;
const GAUGE_COLS: std::ops::RangeInclusive<usize> = 10..=26;
/// Shorter than it should be, for labels that are long and a terminal that is not wide.
const GAUGE_MIN_COLS: usize = 4;
const GAUGE_NATURAL_COLS: usize = 20;
/// Between a label and what goes with it.
const LABEL_GAP: usize = 2;
/// ` 100%`
const PERCENT_COLS: usize = 5;
const ALERT_PERCENT: f64 = 90.0;
const WARN_PERCENT: f64 = 70.0;

fn width_of(pieces: &[Piece]) -> usize {
    pieces.iter().map(|piece| piece.text.width()).sum()
}

fn styled(pieces: &[Piece], plain: Style, t: &Theme) -> Vec<Span<'static>> {
    pieces
        .iter()
        .map(|piece| {
            let own = t.style(&piece.style).unwrap_or_default();
            Span::styled(piece.text.clone(), plain.patch(own))
        })
        .collect()
}

/// How wide labels may be if a row has room for `text_w` columns.
fn max_label_width(text_w: usize) -> usize {
    let beside_gauge = text_w.saturating_sub(LABEL_GAP + GAUGE_MIN_COLS + PERCENT_COLS);
    LABEL_COLS.max(text_w / 3).min(beside_gauge)
}

/// How wide the labels are around each row. Rows between two dividers or headings share a width.
fn label_widths(rows: &[CardRow], max: usize) -> Vec<usize> {
    let splits = |row: &CardRow| matches!(row, CardRow::Divider | CardRow::Heading(_));
    let mut widths = Vec::new();
    for group in rows.chunk_by(|a, b| !splits(a) && !splits(b)) {
        let label = |row: &CardRow| match row {
            CardRow::Field { label, .. } | CardRow::Gauge { label, .. } => label.text.width(),
            _ => 0,
        };
        let widest = group.iter().map(label).max().unwrap_or(0);
        widths.extend(group.iter().map(|_| widest.min(max)));
    }
    widths
}

/// The columns that a row would like to have.
fn natural_width(row: &CardRow, label_w: usize) -> usize {
    match row {
        CardRow::Divider => 0,
        CardRow::Heading(text) => text.width(),
        CardRow::Text(pieces) => width_of(pieces),
        CardRow::Field { value, .. } => label_w + LABEL_GAP + width_of(value),
        CardRow::Gauge { note, .. } => {
            let note_w = if note.is_empty() { 0 } else { 2 + note.width() };
            label_w + LABEL_GAP + GAUGE_NATURAL_COLS + PERCENT_COLS + note_w
        }
    }
}

fn gauge_spans(percent: f64, cols: usize, color: Color, t: &Theme) -> Vec<Span<'static>> {
    const PARTS: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let eighths = match percent > 0.0 {
        true => ((percent / 100.0 * (cols * 8) as f64).round() as usize).clamp(1, cols * 8),
        false => 0,
    };
    let mut filled = "█".repeat(eighths / 8);
    if eighths % 8 > 0 {
        filled.push(PARTS[eighths % 8]);
    }
    let empty = "░".repeat(cols - eighths.div_ceil(8));
    vec![
        Span::styled(filled, Style::default().fg(color)),
        Span::styled(empty, Style::default().fg(t.empty_bar)),
        Span::styled(
            format!(" {percent:>3.0}%"),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
    ]
}

/// The lines of a row, without what stands at their left. They are at most `width` columns wide.
fn row_lines(
    row: &CardRow,
    label_w: usize,
    gauge_w: usize,
    width: usize,
    t: &Theme,
) -> Vec<Vec<Span<'static>>> {
    let fg = |color| Style::default().fg(color);
    let labelled = |label: &Piece, color| {
        let text = truncate_display(&label.text, label_w);
        let pad = " ".repeat(label_w.saturating_sub(text.width()) + LABEL_GAP);
        let own = t.style(&label.style).unwrap_or_default();
        Span::styled(format!("{text}{pad}"), fg(color).patch(own))
    };
    // What goes over the end of a line continues below its start.
    let below = |start: Span<'static>, rest: Vec<Span<'static>>| {
        let indent = start.content.width();
        let mut lines = wrap_styled_spans(rest, width.saturating_sub(indent).max(1));
        for (at, line) in lines.iter_mut().enumerate() {
            let pad = Span::raw(" ".repeat(indent));
            line.insert(0, if at == 0 { start.clone() } else { pad });
        }
        lines
    };
    match row {
        CardRow::Divider => vec![vec![Span::styled("─".repeat(width), fg(t.border))]],
        CardRow::Heading(text) => {
            let style = fg(t.cyan).add_modifier(Modifier::BOLD);
            wrap_styled_spans(vec![Span::styled(text.clone(), style)], width)
        }
        CardRow::Text(pieces) if pieces.is_empty() => vec![Vec::new()],
        CardRow::Text(pieces) => wrap_styled_spans(styled(pieces, fg(t.fg), t), width),
        CardRow::Field { label, value } => {
            below(labelled(label, t.muted), styled(value, fg(t.fg), t))
        }
        CardRow::Gauge {
            label,
            percent,
            note,
            color,
        } => {
            let color = t.color(color).unwrap_or(match *percent {
                p if p >= ALERT_PERCENT => t.red,
                p if p >= WARN_PERCENT => t.yellow,
                _ => t.green,
            });
            let mut line = vec![labelled(label, t.fg)];
            line.extend(gauge_spans(*percent, gauge_w, color, t));
            if note.is_empty() {
                return vec![line];
            }
            let used: usize = line.iter().map(|span| span.content.width()).sum();
            let note = Span::styled(note.clone(), fg(t.muted));
            if used + 2 + note.content.width() <= width {
                line.extend([Span::raw("  "), note]);
                return vec![line];
            }
            let indent = Span::raw(" ".repeat(label_w + LABEL_GAP));
            let mut lines = below(indent, vec![note]);
            lines.insert(0, line);
            lines
        }
    }
}

fn tab_width(tab: &CardTab) -> usize {
    2 + if tab.active { 2 } else { 0 } + tab.label.width()
}

const PREV_TAB: &str = " ◀ ";
const NEXT_TAB: &str = " ▶ ";

/// Columns of the tab strip if all tabs show.
fn tabs_width(tabs: &[CardTab]) -> usize {
    let tabs_w: usize = tabs.iter().map(|tab| tab_width(tab) + 1).sum();
    PREV_TAB.width() + tabs_w + NEXT_TAB.width()
}

fn render_tabs(frame: &mut Frame, area: Rect, tabs: &[CardTab], t: &Theme) -> Vec<HitRegion> {
    let mut hits = Vec::new();
    let mut spans = Vec::new();
    let mut x = area.x;
    let mut put = |text: Vec<Span<'static>>, input: Option<CardInput>| {
        let width: usize = text.iter().map(|span| span.content.width()).sum();
        if let Some(input) = input {
            let place = Rect::new(x, area.y, width as u16, 1);
            push_clamped_hit(&mut hits, area, place, UiHit::PluginCard(input));
        }
        x = x.saturating_add(width as u16);
        spans.extend(text);
    };
    let plain = Style::default().bg(t.surface);
    let space = |cols: usize| vec![Span::styled(" ".repeat(cols), plain)];
    let bold = |color| Style::default().fg(color).add_modifier(Modifier::BOLD);

    put(
        vec![Span::styled(PREV_TAB, bold(t.accent))],
        Some(CardInput::StepTab(-1)),
    );
    let ends = PREV_TAB.width() + NEXT_TAB.width();
    let room = usize::from(area.width).saturating_sub(ends);
    let selected = tabs.iter().position(|tab| tab.selected);
    if tabs_width(tabs) <= usize::from(area.width) {
        // Those at the right end come after the gap.
        let mut order: Vec<usize> = (0..tabs.len()).collect();
        order.sort_by_key(|at| tabs[*at].right);
        let mut gap = room - tabs.iter().map(|tab| tab_width(tab) + 1).sum::<usize>();
        for at in order {
            let tab = &tabs[at];
            if tab.right {
                put(space(std::mem::take(&mut gap)), None);
            }
            let bg = match tab.selected && !t.is_ansi {
                true => t.surface_alt,
                false => t.surface,
            };
            let mut text = vec![Span::styled(" ", Style::default().bg(bg))];
            if tab.active {
                text.push(Span::styled("● ", bold(t.green).bg(bg)));
            }
            let style = match (tab.selected, tab.active) {
                (true, _) => bold(t.cyan),
                (_, true) => Style::default().fg(t.fg_soft),
                _ => Style::default().fg(t.muted),
            };
            text.push(Span::styled(format!("{} ", tab.label), style.bg(bg)));
            put(text, Some(CardInput::Tab(at)));
            put(space(1), None);
        }
        put(space(gap), None);
    } else {
        // One at the right end is not counted, as the arrows pass it by.
        let count = tabs.iter().filter(|tab| !tab.right).count();
        let label = selected.map_or(String::new(), |at| match tabs[at].right {
            true => tabs[at].label.clone(),
            false => {
                let before = tabs[..at].iter().filter(|tab| !tab.right).count();
                format!("{} ({}/{count})", tabs[at].label, before + 1)
            }
        });
        let color = match selected.is_some_and(|at| tabs[at].right) {
            true => t.cyan,
            false => t.fg_bright,
        };
        let label = truncate_display(&label, room);
        let before = (room - label.width()) / 2;
        let after = room - label.width() - before;
        put(space(before), None);
        put(vec![Span::styled(label, bold(color))], None);
        put(space(after), None);
    }
    put(
        vec![Span::styled(NEXT_TAB, bold(t.accent))],
        Some(CardInput::StepTab(1)),
    );
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    hits
}

fn action_label(key: &str, label: &str) -> String {
    match (key.is_empty(), label.is_empty()) {
        (true, _) => format!("[{label}]"),
        (_, true) => format!("[{key}]"),
        _ => format!("[{key} {label}]"),
    }
}

/// The hints after the actions, short where there is little room.
fn footer_hint(card: &PluginCard, scrolls: bool, room: usize) -> String {
    let mut parts = Vec::new();
    if !card.tabs.is_empty() {
        parts.push("←/→");
    }
    if !card.picks.is_empty() {
        parts.push("↑↓ ↵");
    } else if scrolls {
        parts.push("↑↓ scroll");
    }
    parts.push("Esc close");
    let long = parts.join(" · ");
    parts.pop();
    parts.push("Esc");
    let hints = [long, parts.join(" · "), "Esc".into()];
    let fits = hints.into_iter().find(|hint| hint.width() <= room);
    fits.unwrap_or_default()
}

pub(super) fn render_plugin_card(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let Some(card) = &app.plugins.card else {
        return OverlayLayout::default();
    };
    let t = &app.theme;
    let max_w = ((u32::from(full.width) * 74 / 100) as u16).clamp(44, MAX_WIDTH);
    let widest = compact_modal_width(full, usize::MAX, MIN_WIDTH, max_w);
    let max_label = max_label_width(usize::from(widest).saturating_sub(4));
    let label_widths = label_widths(&card.rows, max_label);
    let actions: Vec<String> = card
        .actions
        .iter()
        .map(|action| action_label(&action.key, &action.label))
        .collect();
    let actions_w: usize = actions.iter().map(|label| label.width() + 1).sum();

    let rows = card.rows.iter().zip(&label_widths);
    // A rail or a space at the left, and a space at the right.
    let widest = rows.map(|(row, label_w)| natural_width(row, *label_w) + 2);
    let mut content_w = widest.max().unwrap_or(0);
    content_w = content_w.max(card.title.width() + card.badge.text.width() + 8);
    content_w = content_w.max(1 + actions_w + footer_hint(card, true, usize::MAX).width());
    if !card.tabs.is_empty() {
        content_w = content_w.max(tabs_width(&card.tabs));
    }
    let w = compact_modal_width(full, content_w, MIN_WIDTH, max_w);
    let text_w = usize::from(w).saturating_sub(4).max(1);

    // What stands beside the gauges, and what does if the notes go below them.
    let (mut taken, mut taken_least) = (0, 0);
    for (row, label_w) in card.rows.iter().zip(&label_widths) {
        if let CardRow::Gauge { note, .. } = row {
            let least = label_w + LABEL_GAP + PERCENT_COLS;
            let note_w = if note.is_empty() { 0 } else { 2 + note.width() };
            taken = taken.max(least + note_w);
            taken_least = taken_least.max(least);
        }
    }
    let gauge_w = text_w.saturating_sub(taken);
    let gauge_w = gauge_w.clamp(*GAUGE_COLS.start(), *GAUGE_COLS.end());
    let gauge_w = gauge_w.min(text_w.saturating_sub(taken_least)).max(1);

    let selected = card.picks.get(app.overlay_selected).copied();
    let mut lines = Vec::new();
    // Which of the rows that can be picked is on a line.
    let mut picked_by_line = Vec::new();
    for (at, row) in card.rows.iter().enumerate() {
        let is_selected = selected == Some(at);
        let chrome = modal_row_chrome(is_selected, false, t.accent, t);
        let pick = card.picks.binary_search(&at).ok();
        for mut line in row_lines(row, label_widths[at], gauge_w, text_w, t) {
            line.insert(0, Span::raw(" "));
            if is_selected {
                let rail = Span::styled("┃", chrome.rail.style);
                line[0] = rail;
                let used: usize = line.iter().map(|span| span.content.width()).sum();
                line.push(Span::raw(" ".repeat((text_w + 2).saturating_sub(used))));
                for span in &mut line {
                    span.style = span.style.patch(chrome.bg_style);
                }
            }
            lines.push(Line::from(line));
            picked_by_line.push(pick);
        }
    }

    let header_rows = u16::from(!card.tabs.is_empty());
    let chrome_rows = 2 + usize::from(header_rows) * 2;
    let max_h = ((u32::from(full.height) * 82 / 100) as u16).max(8);
    let h = compact_modal_height(full, lines.len() + chrome_rows, 7, max_h);
    let title_w = usize::from(w).saturating_sub(card.badge.text.width() + 8);
    let badge_color = t.color(&card.badge.style).unwrap_or(t.muted);
    let shell = render_modal_shell(
        frame,
        centered_fixed_rect(full, w, h),
        ModalShellSpec {
            title: &truncate_display(&card.title, title_w),
            badge: (!card.badge.text.is_empty()).then_some((&card.badge.text, badge_color)),
            border_color: t.cyan,
            header_rows,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );
    let mut hits = match shell.header {
        Some(area) => render_tabs(frame, area, &card.tabs, t),
        None => Vec::new(),
    };

    let body = shell.body;
    let height = usize::from(body.height);
    let max_scroll = lines.len().saturating_sub(height);
    let max_scroll = max_scroll.min(usize::from(u16::MAX)) as u16;
    app.card_max_scroll.set(max_scroll);
    let is_selected =
        |pick: &Option<usize>| selected.is_some() && *pick == Some(app.overlay_selected);
    let first = picked_by_line.iter().position(is_selected);
    let last = picked_by_line.iter().rposition(is_selected);
    let scroll = match (first, last) {
        // No row that can be picked comes after it, so this is the way to see what does.
        (Some(first), _) if app.overlay_selected + 1 == card.picks.len() => {
            max_scroll.min(first as u16)
        }
        // Down to the row that is selected, with what is above it.
        (Some(first), Some(last)) => (last + 1).saturating_sub(height).min(first) as u16,
        _ => app.card_scroll.min(max_scroll),
    };
    let total = lines.len();
    let start = usize::from(scroll);
    let visible: Vec<Line<'static>> = lines.into_iter().skip(start).take(height).collect();
    frame.render_widget(Paragraph::new(visible), body);
    for (row, pick) in picked_by_line.iter().skip(start).take(height).enumerate() {
        if let Some(pick) = pick {
            let place = Rect::new(body.x, body.y + row as u16, body.width, 1);
            push_clamped_hit(&mut hits, body, place, UiHit::OverlayItem(*pick));
        }
    }

    if let Some(foot) = shell.footer {
        let mut spans = vec![Span::raw(" ")];
        let mut x = foot.x + 1;
        for (at, label) in actions.into_iter().enumerate() {
            let label_w = label.width() as u16;
            let hit = UiHit::PluginCard(CardInput::Action(at));
            push_clamped_hit(&mut hits, foot, Rect::new(x, foot.y, label_w, 1), hit);
            x = x.saturating_add(label_w + 1);
            let style = Style::default().fg(t.cyan);
            spans.push(Span::styled(
                label,
                style.add_modifier(Modifier::UNDERLINED),
            ));
            spans.push(Span::raw(" "));
        }
        let room = usize::from(foot.right().saturating_sub(x));
        let hint = footer_hint(card, max_scroll > 0, room);
        spans.push(Span::styled(hint, Style::default().fg(t.muted)));
        let pos = (max_scroll > 0).then_some(ModalScrollPos {
            selected_1b: start + 1,
            total,
            has_up: scroll > 0,
            has_down: scroll < max_scroll,
        });
        render_modal_footer_spans(frame, foot, spans, pos, t);
    }
    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}
