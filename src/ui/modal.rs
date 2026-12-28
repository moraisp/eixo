//! Reusable Modal Design System for `eixo`.
//!
//! Every interactive overlay in `src/ui/overlays.rs` composes these primitives so
//! borders, typography, search bars, hairline dividers, selection rails, harness
//! icons (Kitty PNG + Unicode fallback), and scroll footers stay consistent.
//!
//! See `docs/modals.md` for full guidelines and recipes.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::ui::kitty_media::{harness_icon_png, inline_icon_cols};
use crate::ui::layout::harness_icon;
use crate::ui::text::{
    apply_col_highlights_to_spans, end_that_fits, find_query_col_ranges, truncate_display,
};
use crate::ui::theme::Theme;
use crate::ui::timeline::{VisibleMediaKind, VisibleMediaSlot};

/// Specification for rendering a consistent rounded modal shell.
pub struct ModalShellSpec<'a> {
    pub title: &'a str,
    pub badge: Option<(&'a str, Color)>,
    pub border_color: Color,
    /// Rows reserved at the top (e.g. `1` for search bar, `2` for tabs + search, `0` for none).
    pub header_rows: u16,
    /// Rows reserved at the bottom (e.g. `1` for hint bar, `2` for controls + hint, `0` for none).
    pub footer_rows: u16,
    /// Automatically draw subtle `─` hairline dividers below `header` and above `footer` when space allows.
    pub dividers: bool,
}

/// Regions produced by [`render_modal_shell`].
#[derive(Debug, Clone, Copy)]
pub struct ModalShell {
    pub modal: Rect,
    pub inner: Rect,
    pub header: Option<Rect>,
    pub body: Rect,
    pub footer: Option<Rect>,
}

/// Outer modal width sized to `content_w` plus borders (+2) and horizontal
/// breathing margin (+2), clamped to `[min_w..=max_w]` and available width.
pub fn compact_modal_width(full: Rect, content_w: usize, min_w: u16, max_w: u16) -> u16 {
    let avail_w = full.width.saturating_sub(2).max(1);
    let eff_max = max_w.min(avail_w).max(1);
    let eff_min = min_w.min(eff_max);
    let desired = content_w.saturating_add(4).min(u16::MAX as usize) as u16;
    desired.clamp(eff_min, eff_max)
}

/// Outer modal height sized to `inner_h` plus top/bottom borders (+2), clamped
/// to `[min_h..=max_h]` and available height.
pub fn compact_modal_height(full: Rect, inner_h: usize, min_h: u16, max_h: u16) -> u16 {
    let avail_h = full.height.saturating_sub(2).max(1);
    let eff_max = max_h.min(avail_h).max(1);
    let eff_min = min_h.min(eff_max);
    let desired = inner_h.saturating_add(2).min(u16::MAX as usize) as u16;
    desired.clamp(eff_min, eff_max)
}

/// Centers a fixed `w × h` modal rect inside `full`.
pub fn centered_fixed_rect(full: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(full.width).max(1);
    let h = h.min(full.height).max(1);
    let x = full.x + (full.width.saturating_sub(w)) / 2;
    let y = full.y + (full.height.saturating_sub(h)) / 2;
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

/// Renders the shared rounded modal frame (`Clear` + `BorderType::Rounded` block +
/// bold title + optional right-aligned badge + optional header/footer hairline dividers)
/// and returns the computed layout slots.
pub fn render_modal_shell(
    frame: &mut Frame,
    area: Rect,
    spec: ModalShellSpec<'_>,
    t: &Theme,
) -> ModalShell {
    render_modal_shell_with_bg(frame, area, spec, t, t.surface)
}

pub fn render_modal_shell_with_bg(
    frame: &mut Frame,
    area: Rect,
    spec: ModalShellSpec<'_>,
    t: &Theme,
    bg: Color,
) -> ModalShell {
    frame.render_widget(Clear, area);

    let title_str = if spec.title.starts_with(' ') && spec.title.ends_with(' ') {
        spec.title.to_string()
    } else {
        format!(" {} ", spec.title.trim())
    };
    let mut block = Block::default()
        .title_top(Line::from(Span::styled(
            title_str,
            Style::default()
                .fg(t.fg_bright)
                .add_modifier(Modifier::BOLD),
        )))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(bg))
        .border_style(Style::default().fg(spec.border_color));
    if let Some((badge_txt, badge_fg)) = spec.badge {
        if !badge_txt.trim().is_empty() {
            let badge_str = if badge_txt.starts_with(' ') && badge_txt.ends_with(' ') {
                badge_txt.to_string()
            } else {
                format!(" {} ", badge_txt.trim())
            };
            block = block.title_top(
                Line::from(Span::styled(badge_str, Style::default().fg(badge_fg))).right_aligned(),
            );
        }
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let want_top_div = spec.dividers && spec.header_rows > 0;
    let want_bot_div = spec.dividers && spec.footer_rows > 0;
    let needed_with_divs = spec
        .header_rows
        .saturating_add(u16::from(want_top_div))
        .saturating_add(1) // min 1 body row
        .saturating_add(u16::from(want_bot_div))
        .saturating_add(spec.footer_rows);
    let show_top_div = want_top_div && inner.height >= needed_with_divs;
    let show_bot_div = want_bot_div && inner.height >= needed_with_divs;

    let mut constraints = Vec::with_capacity(5);
    if spec.header_rows > 0 {
        constraints.push(Constraint::Length(spec.header_rows));
    }
    if show_top_div {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(1));
    if show_bot_div {
        constraints.push(Constraint::Length(1));
    }
    if spec.footer_rows > 0 {
        constraints.push(Constraint::Length(spec.footer_rows));
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    let mut idx = 0usize;
    let header = if spec.header_rows > 0 {
        let r = chunks[idx];
        idx += 1;
        Some(r)
    } else {
        None
    };
    if show_top_div {
        render_modal_divider(frame, chunks[idx], t);
        idx += 1;
    }
    let body = chunks[idx];
    idx += 1;
    if show_bot_div {
        render_modal_divider(frame, chunks[idx], t);
        idx += 1;
    }
    let footer = if spec.footer_rows > 0 {
        Some(chunks[idx])
    } else {
        None
    };

    ModalShell {
        modal: area,
        inner,
        header,
        body,
        footer,
    }
}

/// Renders a subtle full-width horizontal hairline divider inside a modal.
pub fn render_modal_divider(frame: &mut Frame, area: Rect, t: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(area.width as usize),
            Style::default().fg(t.border),
        )),
        Rect { height: 1, ..area },
    );
}

/// Renders the consistent `  ⌕ ` filter/search input row with italic placeholder or `▏` cursor.
pub fn render_modal_search(
    frame: &mut Frame,
    area: Rect,
    query: &str,
    placeholder: &str,
    t: &Theme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let avail = (area.width as usize).saturating_sub(5);
    let line = if query.is_empty() {
        let ph = truncate_display(placeholder, avail);
        Line::from(vec![
            Span::styled(
                "  ⌕ ",
                Style::default().fg(t.orange).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                ph,
                Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
            ),
        ])
    } else {
        let q = end_that_fits(query, avail.saturating_sub(1)).to_string();
        Line::from(vec![
            Span::styled(
                "  ⌕ ",
                Style::default().fg(t.orange).add_modifier(Modifier::BOLD),
            ),
            Span::styled(q, Style::default().fg(t.fg_bright)),
            Span::styled("▏", Style::default().fg(t.orange)),
        ])
    };
    frame.render_widget(Paragraph::new(line), Rect { height: 1, ..area });
}

/// Renders a quiet, vertically centered empty/loading state message in a modal body.
pub fn render_modal_empty(frame: &mut Frame, area: Rect, msg: &str, t: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let y = area.y.saturating_add(area.height / 2);
    let clipped = truncate_display(msg, (area.width as usize).saturating_sub(4));
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("  {clipped}"),
            Style::default().fg(t.muted),
        ))),
        Rect {
            x: area.x,
            y,
            width: area.width,
            height: 1,
        },
    );
}

/// Scroll indicator metadata for the right side of a modal footer bar.
#[derive(Debug, Clone, Copy)]
pub struct ModalScrollPos {
    pub selected_1b: usize,
    pub total: usize,
    pub has_up: bool,
    pub has_down: bool,
}

impl ModalScrollPos {
    pub fn from_window(
        selected_0b: usize,
        total: usize,
        win_start: usize,
        win_end: usize,
    ) -> Option<Self> {
        if total == 0 {
            return None;
        }
        Some(Self {
            selected_1b: selected_0b.min(total.saturating_sub(1)) + 1,
            total,
            has_up: win_start > 0,
            has_down: win_end < total,
        })
    }
}

/// Renders a footer line with custom left spans and an optional right-aligned `▲ cur / total ▼` badge.
pub fn render_modal_footer_spans(
    frame: &mut Frame,
    area: Rect,
    mut left_spans: Vec<Span<'static>>,
    scroll: Option<ModalScrollPos>,
    t: &Theme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    if let Some(pos) = scroll {
        let left_w: usize = left_spans.iter().map(|s| s.content.as_ref().width()).sum();
        let pos_txt = format!("{} / {}", pos.selected_1b, pos.total);
        let right_w =
            usize::from(pos.has_up) * 2 + pos_txt.width() + usize::from(pos.has_down) * 2 + 1;
        let foot_w = area.width as usize;
        if left_w + 2 + right_w <= foot_w {
            let gap = foot_w.saturating_sub(left_w + right_w);
            left_spans.push(Span::raw(" ".repeat(gap)));
            if pos.has_up {
                left_spans.push(Span::styled("▲ ", Style::default().fg(t.accent)));
            }
            left_spans.push(Span::styled(pos_txt, Style::default().fg(t.muted)));
            if pos.has_down {
                left_spans.push(Span::styled(" ▼", Style::default().fg(t.accent)));
            }
            left_spans.push(Span::raw(" "));
        }
    }
    frame.render_widget(
        Paragraph::new(Line::from(left_spans)),
        Rect { height: 1, ..area },
    );
}

/// Renders a muted hint string on the left and optional scroll position on the right.
pub fn render_modal_footer_hint(
    frame: &mut Frame,
    area: Rect,
    hint: &str,
    scroll: Option<ModalScrollPos>,
    t: &Theme,
) {
    render_modal_footer_spans(
        frame,
        area,
        vec![Span::styled(hint.to_string(), Style::default().fg(t.muted))],
        scroll,
        t,
    );
}

/// Styling chrome for a selectable list/card row using the modern accent-rail pattern.
///
/// Selected rows use a crisp `┃ ` left rail plus subtle `t.surface_alt` background
/// (never a harsh solid accent fill), keeping transparent Kitty PNG icons legible
/// and preserving semantic foreground colors inside the row.
#[derive(Debug, Clone)]
pub struct ModalRowChrome {
    pub bg: Color,
    pub bg_style: Style,
    pub rail: Span<'static>,
}

/// Terminals draw this glyph two columns wide, over the first space.
pub fn checkbox(is_on: bool) -> &'static str {
    if is_on {
        "☑  "
    } else {
        "☐  "
    }
}

pub fn modal_row_chrome(
    is_selected: bool,
    is_active: bool,
    accent_color: Color,
    t: &Theme,
) -> ModalRowChrome {
    let bg = if is_selected && !t.is_ansi {
        t.surface_alt
    } else {
        t.surface
    };
    let bg_style = Style::default().bg(bg);
    let rail = if is_selected {
        Span::styled(
            "┃ ",
            Style::default()
                .fg(accent_color)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        )
    } else if is_active {
        Span::styled("│ ", Style::default().fg(t.green).bg(bg))
    } else {
        Span::styled("  ", bg_style)
    };
    ModalRowChrome { bg, bg_style, rail }
}

/// Renders a single row and pads any remaining columns to `area.width` with `bg`
/// so elevated row/card highlights span edge-to-edge cleanly.
pub fn render_padded_row(frame: &mut Frame, area: Rect, mut spans: Vec<Span<'static>>, bg: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let used: usize = spans.iter().map(|s| s.content.as_ref().width()).sum();
    let pad = (area.width as usize).saturating_sub(used);
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)),
        Rect { height: 1, ..area },
    );
}

/// Highlights every case-insensitive occurrence of `query` in `spans`, skipping the first
/// `skip_spans` chrome spans (such as the left rail or harness icon).
pub fn highlight_modal_spans(
    spans: Vec<Span<'static>>,
    skip_spans: usize,
    query: &str,
    t: &Theme,
) -> Vec<Span<'static>> {
    let q = query.trim().to_lowercase();
    if q.is_empty() || spans.len() <= skip_spans {
        return spans;
    }
    let mut head = spans;
    let tail = head.split_off(skip_spans);
    let plain: String = tail.iter().map(|s| s.content.as_ref()).collect();
    let ranges = find_query_col_ranges(&plain, &q);
    if ranges.is_empty() {
        head.extend(tail);
        return head;
    }
    let style = t.modal_search_match_style();
    let styled: Vec<(usize, usize, Style)> =
        ranges.into_iter().map(|(s, e)| (s, e, style)).collect();
    head.extend(apply_col_highlights_to_spans(tail, &styled));
    head
}

/// Controls how a harness icon is placed inside a modal row/card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessIconMode {
    /// 1-row inline icon (e.g. Harness Switcher single-line rows).
    Inline1Row,
    /// 2-row vertically centered icon across a 2-line card (e.g. Resume Session cards).
    Centered2Row,
}

/// Width (in terminal columns) reserved for a harness icon slot.
pub fn harness_icon_slot_width(kitty_enabled: bool) -> usize {
    if kitty_enabled {
        inline_icon_cols() as usize
    } else {
        2
    }
}

/// Emits either a Kitty PNG [`VisibleMediaSlot`] (with blank reserved cells) or
/// a color-coded Unicode fallback glyph for a harness inside a modal.
#[allow(clippy::too_many_arguments)]
pub fn render_harness_icon_span(
    harness: &str,
    screen_row: u16,
    screen_col: u16,
    slot_w: usize,
    avail_after_col: usize,
    mode: HarnessIconMode,
    kitty_enabled: bool,
    is_selected: bool,
    bg: Color,
    t: &Theme,
    media: &mut Vec<VisibleMediaSlot>,
) -> Span<'static> {
    let png_asset = if kitty_enabled && avail_after_col >= slot_w {
        harness_icon_png(harness, t.is_light)
    } else {
        None
    };
    if let Some((key, png)) = png_asset {
        let centered_2row = mode == HarnessIconMode::Centered2Row;
        let icon_cols = (slot_w as u16).max(1);
        let icon_rows = if centered_2row { 2 } else { 1 };
        media.push(VisibleMediaSlot {
            screen_row,
            screen_col,
            cols: icon_cols,
            rows: icon_rows,
            total_cols: icon_cols,
            total_rows: icon_rows,
            crop_top_rows: 0,
            kind: VisibleMediaKind::InlinePng {
                key,
                png,
                centered_2row,
            },
            allow_when_overlay: true,
            redraw_tag: t.cache_key() ^ u64::from(is_selected),
        });
        Span::styled(" ".repeat(slot_w), Style::default().bg(bg))
    } else {
        let glyph = harness_icon(harness);
        let pad = slot_w.saturating_sub(glyph.width());
        Span::styled(
            format!("{glyph}{}", " ".repeat(pad)),
            Style::default()
                .fg(harness_accent_color(harness, t))
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        )
    }
}

pub fn harness_short_label(harness: &str) -> &str {
    match harness {
        "antigravity" | "agy" => "Antigravity",
        "claudeAgent" | "claude" => "Claude",
        "codex" => "Codex",
        "cursor" => "Cursor",
        "pi" => "Pi",
        "opencode" => "OpenCode",
        "kiro" => "Kiro",
        "muse" => "Muse",
        "fx" => "fx",
        "acpRegistry" | "acp" => "ACP",
        other => other,
    }
}

/// The color role of a harness.
pub fn harness_color_role(harness: &str) -> &'static str {
    match harness {
        "antigravity" | "agy" => "cyan",
        "claudeAgent" | "claude" => "orange",
        "codex" => "green",
        "cursor" => "blue",
        "pi" => "magenta",
        "opencode" => "yellow",
        "kiro" => "cyan",
        "muse" => "magenta",
        "fx" => "red",
        _ => "accent",
    }
}

pub fn harness_accent_color(harness: &str, t: &Theme) -> Color {
    t.role(harness_color_role(harness)).unwrap_or(t.accent)
}

pub fn format_relative_age(updated_at: u64, now_secs: u64) -> String {
    if updated_at == 0 {
        return String::new();
    }
    let diff = now_secs.saturating_sub(updated_at);
    if diff < 60 {
        "just now".into()
    } else if diff < 3_600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3_600)
    } else if diff < 7 * 86_400 {
        format!("{}d ago", diff / 86_400)
    } else if diff < 30 * 86_400 {
        format!("{}w ago", diff / (7 * 86_400))
    } else if diff < 365 * 86_400 {
        format!("{}mo ago", (diff / (30 * 86_400)).max(1))
    } else {
        format!("{}y ago", (diff / (365 * 86_400)).max(1))
    }
}

pub fn short_cwd_label(cwd: &str) -> &str {
    cwd.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(cwd)
}
