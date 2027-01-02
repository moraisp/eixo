use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::state::app::{ActivityState, AppState, PopupItem, ToolItemState};
use crate::team::report::bare_command;
use crate::ui::bar::composer_corner;
use crate::ui::markdown::render_diff_line_in;
use crate::ui::overlays::{HitRegion, UiHit};
use crate::ui::text::{
    char_columns, command_row, one_line, path_in, plain_tool_label, sanitize_terminal_output,
    sanitize_terminal_text, truncate_display, wrap_hanging,
};
use crate::ui::theme::Theme;

#[derive(Debug, Clone)]
pub struct ComposerVisualLine {
    pub text: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub is_first_of_text: bool,
}

#[derive(Debug, Clone)]
pub struct ComposerVisualLayout {
    pub lines: Vec<ComposerVisualLine>,
    pub cursor_row: usize,
    pub cursor_col: usize,
}

fn clamp_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

pub fn layout_composer_visual_lines(
    text: &str,
    cursor_byte: usize,
    text_width: usize,
) -> ComposerVisualLayout {
    let max_w = text_width.max(1);
    let cursor = clamp_char_boundary(text, cursor_byte);
    let mut lines: Vec<ComposerVisualLine> = Vec::new();
    let mut global_offset = 0usize;
    let mut is_first_global = true;

    for raw_line in text.split('\n') {
        let line_start = global_offset;
        let line_end = line_start + raw_line.len();
        if raw_line.is_empty() {
            lines.push(ComposerVisualLine {
                text: String::new(),
                byte_start: line_start,
                byte_end: line_end,
                is_first_of_text: is_first_global,
            });
            is_first_global = false;
        } else {
            let mut seg_start = 0usize;
            let mut cur_w = 0usize;
            let mut last_break_end: Option<usize> = None;
            let mut has_non_space = false;

            for (idx, ch, cw) in char_columns(raw_line) {
                let ch_end = idx + ch.len_utf8();
                while cur_w + cw > max_w && idx > seg_start && cw > 0 {
                    let break_at = if let Some(bp) = last_break_end.filter(|&b| b > seg_start) {
                        bp
                    } else {
                        idx
                    };
                    lines.push(ComposerVisualLine {
                        text: raw_line[seg_start..break_at].to_string(),
                        byte_start: line_start + seg_start,
                        byte_end: line_start + break_at,
                        is_first_of_text: is_first_global,
                    });
                    is_first_global = false;
                    seg_start = break_at;
                    cur_w = raw_line[seg_start..idx].width();
                    last_break_end = None;
                    has_non_space = raw_line[seg_start..idx].chars().any(|c| !c.is_whitespace());
                }
                if ch.is_whitespace() {
                    if has_non_space {
                        last_break_end = Some(ch_end);
                    }
                } else {
                    has_non_space = true;
                }
                cur_w += cw;
            }
            lines.push(ComposerVisualLine {
                text: raw_line[seg_start..].to_string(),
                byte_start: line_start + seg_start,
                byte_end: line_end,
                is_first_of_text: is_first_global,
            });
            is_first_global = false;
        }
        global_offset = line_end + 1;
    }

    if lines.is_empty() {
        lines.push(ComposerVisualLine {
            text: String::new(),
            byte_start: 0,
            byte_end: 0,
            is_first_of_text: true,
        });
    }

    // Locate cursor: prefer the start of the next wrapped visual line over the overflowed end of the previous one.
    let mut cursor_row = lines.len() - 1;
    let mut cursor_col = 0usize;
    for (r, vl) in lines.iter().enumerate() {
        if cursor < vl.byte_start {
            break;
        }
        if cursor < vl.byte_end {
            cursor_row = r;
            let rel = (cursor - vl.byte_start).min(vl.text.len());
            cursor_col = vl.text[..rel].width();
            break;
        }
        if cursor == vl.byte_end {
            let next_continues = lines
                .get(r + 1)
                .is_some_and(|n| n.byte_start == vl.byte_end);
            if next_continues {
                cursor_row = r + 1;
                cursor_col = 0;
            } else {
                cursor_row = r;
                cursor_col = vl.text.width();
            }
            break;
        }
    }

    ComposerVisualLayout {
        lines,
        cursor_row,
        cursor_col,
    }
}

fn byte_at_visual_col(vl: &ComposerVisualLine, target_col: usize, allow_end: bool) -> usize {
    let mut w = 0usize;
    let mut last_idx = 0usize;
    for (idx, _, cw) in char_columns(&vl.text) {
        if w + cw > target_col {
            return vl.byte_start + idx;
        }
        if cw > 0 {
            last_idx = idx;
        }
        w += cw;
    }
    if allow_end {
        vl.byte_end
    } else {
        let fallback = vl
            .text
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        vl.byte_start + last_idx.min(fallback)
    }
}

pub fn move_cursor_vertical(
    text: &str,
    cursor_byte: usize,
    text_width: usize,
    delta: isize,
) -> Option<usize> {
    let vis = layout_composer_visual_lines(text, cursor_byte, text_width);
    let target = vis.cursor_row as isize + delta;
    if target < 0 || target as usize >= vis.lines.len() {
        return None;
    }
    let row = target as usize;
    let allow_end = !vis
        .lines
        .get(row + 1)
        .is_some_and(|n| n.byte_start == vis.lines[row].byte_end);
    Some(byte_at_visual_col(
        &vis.lines[row],
        vis.cursor_col,
        allow_end,
    ))
}

pub fn cursor_byte_at_visual_pos(text: &str, text_width: usize, row: usize, col: usize) -> usize {
    let vis = layout_composer_visual_lines(text, 0, text_width);
    let idx = if row < vis.lines.len() {
        row
    } else {
        match vis.lines.len().checked_sub(1) {
            Some(last) => last,
            None => return 0,
        }
    };
    let allow_end = !vis
        .lines
        .get(idx + 1)
        .is_some_and(|n| n.byte_start == vis.lines[idx].byte_end);
    byte_at_visual_col(&vis.lines[idx], col, allow_end)
}

pub fn word_byte_range_at(text: &str, byte_pos: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let pos = clamp_char_boundary(text, byte_pos);
    let chars: Vec<(usize, usize, char)> = text
        .char_indices()
        .map(|(i, c)| (i, i + c.len_utf8(), c))
        .collect();
    let idx = chars
        .iter()
        .position(|&(s, e, _)| pos >= s && pos < e)
        .unwrap_or_else(|| chars.len() - 1);
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-' || c.width() == Some(0);
    let is_horiz_ws = |c: char| c.is_whitespace() && c != '\n';
    let target_word = is_word(chars[idx].2);
    let target_ws = is_horiz_ws(chars[idx].2);
    let target_nl = chars[idx].2 == '\n';
    let mut start = idx;
    while start > 0 {
        let ch = chars[start - 1].2;
        if (ch == '\n') == target_nl && is_word(ch) == target_word && is_horiz_ws(ch) == target_ws {
            start -= 1;
        } else {
            break;
        }
    }
    let mut end = idx;
    while end + 1 < chars.len() {
        let ch = chars[end + 1].2;
        if (ch == '\n') == target_nl && is_word(ch) == target_word && is_horiz_ws(ch) == target_ws {
            end += 1;
        } else {
            break;
        }
    }
    (chars[start].0, chars[end].1)
}

pub fn line_byte_range_at(text: &str, byte_pos: usize) -> (usize, usize) {
    let pos = clamp_char_boundary(text, byte_pos);
    let start = text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let end = text[pos..]
        .find('\n')
        .map(|off| pos + off)
        .unwrap_or(text.len());
    (start, end)
}

pub fn activity_color(act: ActivityState, t: &Theme) -> ratatui::style::Color {
    match act {
        ActivityState::Thinking => t.magenta,
        ActivityState::Writing | ActivityState::Tool => t.orange,
        ActivityState::Reading | ActivityState::Searching | ActivityState::Web => t.cyan,
        ActivityState::Deleting | ActivityState::Error => t.red,
        ActivityState::Running
        | ActivityState::Compacting
        | ActivityState::Connecting
        | ActivityState::Waiting => t.yellow,
        ActivityState::Responding | ActivityState::Idle => t.green,
        ActivityState::Reaped => t.muted,
    }
}

struct StatusBarSummary {
    act: ActivityState,
    label: &'static str,
    detail: Option<String>,
    detail_italic: bool,
    extra_count: usize,
    expandable: bool,
}

fn format_status_path(path: &str, cwd: &str) -> String {
    path_in(&one_line(path), cwd).to_string()
}

fn tool_status_label_and_detail(tool: &ToolItemState, cwd: &str) -> (&'static str, String) {
    let clean_label = one_line(plain_tool_label(&tool.label));
    match tool.action_kind.as_str() {
        "read" => (
            "Reading",
            tool.file_path
                .as_deref()
                .map(|fp| format_status_path(fp, cwd))
                .unwrap_or(clean_label),
        ),
        "edit" => {
            let verb = if clean_label.starts_with("Created ") {
                "Creating"
            } else {
                "Editing"
            };
            let target = tool
                .file_path
                .as_deref()
                .map(|fp| format_status_path(fp, cwd))
                .unwrap_or_else(|| {
                    clean_label
                        .strip_prefix("Created ")
                        .or_else(|| clean_label.strip_prefix("Edited "))
                        .unwrap_or(&clean_label)
                        .to_string()
                });
            (verb, target)
        }
        "delete" => (
            "Deleting",
            tool.file_path
                .as_deref()
                .map(|fp| format_status_path(fp, cwd))
                .unwrap_or_else(|| {
                    clean_label
                        .strip_prefix("Deleted ")
                        .unwrap_or(&clean_label)
                        .to_string()
                }),
        ),
        "command" => {
            let cmd = tool
                .command
                .as_deref()
                .map(command_row)
                .filter(|row| !row.is_empty())
                .unwrap_or(clean_label);
            ("Running", cmd)
        }
        "search" => {
            let target = clean_label
                .strip_prefix("Search ")
                .unwrap_or(&clean_label)
                .to_string();
            ("Searching", target)
        }
        "web" => {
            let target = clean_label
                .strip_prefix("Web: ")
                .unwrap_or(&clean_label)
                .to_string();
            ("Fetching", target)
        }
        "compaction" => {
            let trimmed = clean_label.trim();
            let target = trimmed
                .strip_prefix("Compacting ")
                .or_else(|| trimmed.strip_prefix("compacting "))
                .unwrap_or(trimmed)
                .trim();
            let target = if target.is_empty() || target.eq_ignore_ascii_case("compacting") {
                "context".to_string()
            } else {
                target.to_string()
            };
            ("Compacting", target)
        }
        "error" => ("Error", clean_label),
        _ => {
            let target = if let Some(fp) = tool.file_path.as_deref() {
                let rel = format_status_path(fp, cwd);
                let tool_name = clean_label
                    .split_whitespace()
                    .next()
                    .unwrap_or(&clean_label);
                if tool_name.is_empty() || rel.contains(tool_name) {
                    rel
                } else {
                    format!("{tool_name} {rel}")
                }
            } else {
                clean_label
            };
            ("Tool", target)
        }
    }
}

fn resolve_status_bar_summary(app: &AppState) -> StatusBarSummary {
    let act = app.effective_activity();
    let last_turn = app.turns.last();
    let running_tools: Vec<&ToolItemState> = last_turn
        .map(|turn| {
            turn.tools
                .iter()
                .filter(|tl| tl.status == "running")
                .collect()
        })
        .unwrap_or_default();
    let has_thought = last_turn.is_some_and(|turn| turn.has_any_thought());
    let has_error = last_turn
        .and_then(|turn| turn.error.as_deref())
        .is_some_and(|e| !e.trim().is_empty());
    let fallback_tool = last_turn.and_then(|turn| {
        turn.tools
            .iter()
            .rev()
            .find(|tl| tl.status == "failed")
            .or_else(|| turn.tools.last())
    });

    match act {
        ActivityState::Waiting => {
            let req_title = app
                .pending_requests
                .first()
                .map(|r| one_line(&r.title))
                .filter(|s| !s.is_empty());
            let recovery_label = app
                .pending_recovery
                .as_ref()
                .map(|rec| format!("{} · /continue now · Esc cancel", rec.countdown_label()));
            let detail = req_title.or(recovery_label).or_else(|| {
                app.activity_detail
                    .as_deref()
                    .map(one_line)
                    .filter(|s| !s.is_empty())
            });
            let req_has_prompt = app
                .pending_requests
                .first()
                .is_some_and(|r| !r.prompt.trim().is_empty());
            StatusBarSummary {
                act,
                label: if app.pending_requests.is_empty() && app.pending_recovery.is_some() {
                    "Recovering"
                } else {
                    act.label()
                },
                detail,
                detail_italic: false,
                extra_count: 0,
                expandable: has_thought || req_has_prompt,
            }
        }
        ActivityState::Thinking => {
            let detail = last_turn
                .and_then(|turn| turn.latest_thought_preview())
                .map(|s| one_line(&s))
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    app.activity_detail
                        .as_deref()
                        .map(one_line)
                        .filter(|s| !s.is_empty())
                });
            StatusBarSummary {
                act,
                label: act.label(),
                detail,
                detail_italic: true,
                extra_count: 0,
                expandable: has_thought,
            }
        }
        ActivityState::Reading
        | ActivityState::Writing
        | ActivityState::Deleting
        | ActivityState::Running
        | ActivityState::Searching
        | ActivityState::Web
        | ActivityState::Tool => {
            if let Some(tool) = running_tools.last().copied() {
                let (label, target) = tool_status_label_and_detail(tool, &app.cwd);
                StatusBarSummary {
                    act,
                    label,
                    detail: (!target.is_empty()).then_some(target),
                    detail_italic: false,
                    extra_count: running_tools.len().saturating_sub(1),
                    expandable: true,
                }
            } else {
                let detail = app
                    .activity_detail
                    .as_deref()
                    .map(one_line)
                    .filter(|s| !s.is_empty());
                StatusBarSummary {
                    act,
                    label: act.label(),
                    detail,
                    detail_italic: false,
                    extra_count: 0,
                    expandable: has_thought || fallback_tool.is_some(),
                }
            }
        }
        ActivityState::Responding => {
            let detail = app
                .activity_detail
                .as_deref()
                .map(one_line)
                .filter(|s| !s.is_empty());
            StatusBarSummary {
                act,
                label: act.label(),
                detail,
                detail_italic: false,
                extra_count: 0,
                expandable: has_thought,
            }
        }
        ActivityState::Compacting => StatusBarSummary {
            act,
            label: act.label(),
            detail: app
                .activity_detail
                .as_deref()
                .map(one_line)
                .filter(|s| !s.is_empty())
                .or_else(|| Some("context".into())),
            detail_italic: false,
            extra_count: 0,
            expandable: false,
        },
        ActivityState::Error => {
            let detail = last_turn
                .and_then(|turn| turn.error.as_deref())
                .and_then(|e| {
                    sanitize_terminal_text(e)
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .map(str::to_string)
                })
                .or_else(|| {
                    app.activity_detail
                        .as_deref()
                        .map(one_line)
                        .filter(|s| !s.is_empty())
                });
            StatusBarSummary {
                act,
                label: act.label(),
                detail,
                detail_italic: false,
                extra_count: 0,
                expandable: has_error || has_thought || fallback_tool.is_some(),
            }
        }
        ActivityState::Idle => StatusBarSummary {
            act,
            label: act.label(),
            detail: None,
            detail_italic: false,
            extra_count: 0,
            expandable: false,
        },
        ActivityState::Connecting | ActivityState::Reaped => StatusBarSummary {
            act,
            label: if act == ActivityState::Reaped && app.conn_status == "Cold" {
                "Cold"
            } else {
                act.label()
            },
            detail: app
                .activity_detail
                .as_deref()
                .map(one_line)
                .filter(|s| !s.is_empty()),
            detail_italic: false,
            extra_count: 0,
            expandable: false,
        },
    }
}

pub fn has_status_drawer_content(app: &AppState) -> bool {
    resolve_status_bar_summary(app).expandable
}

pub(super) fn push_drawer_wrapped_spans(
    out: &mut Vec<Line<'static>>,
    rail_color: ratatui::style::Color,
    spans: Vec<Span<'static>>,
    body_w: usize,
) {
    let wrapped = wrap_hanging(spans, body_w.max(1));
    for seg in wrapped {
        let mut line = Vec::with_capacity(seg.len() + 1);
        line.push(Span::styled("▎ ", Style::default().fg(rail_color)));
        line.extend(seg);
        out.push(Line::from(line));
    }
}

fn push_tool_detail_into_drawer(
    out: &mut Vec<Line<'static>>,
    tool: &ToolItemState,
    app: &AppState,
    rail_color: ratatui::style::Color,
    body_w: usize,
) {
    let t = &app.theme;
    let failed = tool.status == "failed";
    let running = tool.status == "running";

    if let Some(ref cmd) = tool.command {
        let clean_cmd = sanitize_terminal_text(&bare_command(cmd));
        let cmd_lines: Vec<&str> = clean_cmd.lines().collect();
        for (i, cl) in cmd_lines.iter().take(12).enumerate() {
            let prefix = if i == 0 { "$ " } else { "  " };
            push_drawer_wrapped_spans(
                out,
                rail_color,
                vec![
                    Span::styled(
                        prefix,
                        Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        (*cl).to_string(),
                        Style::default()
                            .fg(t.fg_bright)
                            .add_modifier(Modifier::BOLD),
                    ),
                ],
                body_w,
            );
        }
        if cmd_lines.len() > 12 {
            push_drawer_wrapped_spans(
                out,
                t.border,
                vec![Span::styled(
                    format!("  … +{} more command line(s)", cmd_lines.len() - 12),
                    Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
                )],
                body_w,
            );
        }
    } else if let Some(ref fp) = tool.file_path {
        let rel = format_status_path(fp, &app.cwd);
        let (verb, _) = tool_status_label_and_detail(tool, &app.cwd);
        push_drawer_wrapped_spans(
            out,
            rail_color,
            vec![
                Span::styled(
                    format!("{verb} "),
                    Style::default().fg(rail_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(rel, Style::default().fg(t.fg_bright)),
            ],
            body_w,
        );
    } else {
        let (verb, target) = tool_status_label_and_detail(tool, &app.cwd);
        push_drawer_wrapped_spans(
            out,
            rail_color,
            vec![
                Span::styled(
                    format!("{verb} "),
                    Style::default().fg(rail_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(target, Style::default().fg(t.fg_bright)),
            ],
            body_w,
        );
    }

    if let Some(code) = tool.exit_code {
        if code != 0 {
            push_drawer_wrapped_spans(
                out,
                t.red,
                vec![Span::styled(
                    format!("exit code {code}"),
                    Style::default().fg(t.red).add_modifier(Modifier::BOLD),
                )],
                body_w,
            );
        }
    }

    if let Some(ref inp) = tool.expanded_input {
        let clean_in = sanitize_terminal_text(inp);
        let skip_dup = tool
            .command
            .as_deref()
            .is_some_and(|c| sanitize_terminal_text(c).trim() == clean_in.trim());
        if !skip_dup && !clean_in.trim().is_empty() {
            for il in clean_in.lines().take(12) {
                push_drawer_wrapped_spans(
                    out,
                    t.border,
                    vec![Span::styled(
                        format!("  {il}"),
                        Style::default().fg(t.muted),
                    )],
                    body_w,
                );
            }
        }
    }

    if !tool.live_output.is_empty() {
        let clean = sanitize_terminal_output(&tool.live_output);
        let all_lines: Vec<&str> = clean.lines().collect();
        let tail_start = all_lines.len().saturating_sub(80);
        for ol in &all_lines[tail_start..] {
            push_drawer_wrapped_spans(
                out,
                t.border,
                vec![Span::styled(
                    format!("  {ol}"),
                    Style::default().fg(if failed { t.red } else { t.fg_soft }),
                )],
                body_w,
            );
        }
    } else if let Some(ref diff) = tool.expanded_diff {
        let clean = sanitize_terminal_text(diff);
        for dl in clean.lines().take(60) {
            let d = render_diff_line_in(dl, &app.cwd, t);
            push_drawer_wrapped_spans(out, t.border, d.spans, body_w);
        }
    } else if let Some(ref output) = tool.expanded_output {
        let clean = sanitize_terminal_output(output);
        let all_lines: Vec<&str> = clean.lines().collect();
        let tail_start = all_lines.len().saturating_sub(80);
        for ol in &all_lines[tail_start..] {
            push_drawer_wrapped_spans(
                out,
                t.border,
                vec![Span::styled(
                    format!("  {ol}"),
                    Style::default().fg(if failed { t.red } else { t.fg_soft }),
                )],
                body_w,
            );
        }
    } else if let Some(ref prev) = tool.detail_preview {
        if !prev.trim().is_empty() {
            push_drawer_wrapped_spans(
                out,
                t.border,
                vec![Span::styled(
                    format!("  {}", one_line(prev)),
                    Style::default().fg(if failed { t.red } else { t.muted }),
                )],
                body_w,
            );
        }
    } else if running && tool.command.is_some() {
        push_drawer_wrapped_spans(
            out,
            t.border,
            vec![Span::styled(
                "  running…",
                Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
            )],
            body_w,
        );
    }
}

fn build_status_drawer_lines(app: &AppState, width: u16) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let t = &app.theme;
    let act = app.effective_activity();
    let rail_color = activity_color(act, t);
    let body_w = (width as usize).saturating_sub(3).max(8);
    let last_turn = app.turns.last();
    let running_tools: Vec<&ToolItemState> = last_turn
        .map(|turn| {
            turn.tools
                .iter()
                .filter(|tl| tl.status == "running")
                .collect()
        })
        .unwrap_or_default();

    let is_tool_act = matches!(
        act,
        ActivityState::Reading
            | ActivityState::Writing
            | ActivityState::Deleting
            | ActivityState::Running
            | ActivityState::Searching
            | ActivityState::Web
            | ActivityState::Tool
    );

    if is_tool_act && !running_tools.is_empty() {
        let primary = running_tools[running_tools.len() - 1];
        push_tool_detail_into_drawer(&mut out, primary, app, rail_color, body_w);
        if running_tools.len() > 1 {
            for other in &running_tools[..running_tools.len() - 1] {
                let (verb, target) = tool_status_label_and_detail(other, &app.cwd);
                push_drawer_wrapped_spans(
                    &mut out,
                    t.border,
                    vec![Span::styled(
                        format!("+ {verb} {target}"),
                        Style::default().fg(t.muted),
                    )],
                    body_w,
                );
            }
        }
        return out;
    }

    if act == ActivityState::Thinking {
        if let Some(thought) = last_turn.and_then(|turn| turn.active_thought_text()) {
            let clean = sanitize_terminal_text(&thought);
            for line in clean.lines() {
                if line.trim().is_empty() {
                    out.push(Line::from(Span::styled(
                        "▎ ",
                        Style::default().fg(t.border),
                    )));
                } else {
                    push_drawer_wrapped_spans(
                        &mut out,
                        rail_color,
                        vec![Span::styled(
                            line.to_string(),
                            Style::default()
                                .fg(t.fg_soft)
                                .add_modifier(Modifier::ITALIC),
                        )],
                        body_w,
                    );
                }
            }
        }
        return out;
    }

    if act == ActivityState::Error {
        if let Some(err) = last_turn.and_then(|turn| turn.error.as_deref()) {
            let clean = sanitize_terminal_text(err);
            for line in clean.lines() {
                push_drawer_wrapped_spans(
                    &mut out,
                    t.red,
                    vec![Span::styled(line.to_string(), Style::default().fg(t.red))],
                    body_w,
                );
            }
        }
        if let Some(failed_tool) =
            last_turn.and_then(|turn| turn.tools.iter().rev().find(|tl| tl.status == "failed"))
        {
            push_tool_detail_into_drawer(&mut out, failed_tool, app, t.red, body_w);
        }
        return out;
    }

    if act == ActivityState::Waiting {
        if let Some(thought) = last_turn.and_then(|turn| turn.active_thought_text()) {
            let clean = sanitize_terminal_text(&thought);
            for line in clean.lines() {
                if line.trim().is_empty() {
                    out.push(Line::from(Span::styled(
                        "▎ ",
                        Style::default().fg(t.border),
                    )));
                } else {
                    push_drawer_wrapped_spans(
                        &mut out,
                        t.magenta,
                        vec![Span::styled(
                            line.to_string(),
                            Style::default()
                                .fg(t.fg_soft)
                                .add_modifier(Modifier::ITALIC),
                        )],
                        body_w,
                    );
                }
            }
            return out;
        }
        if let Some(req) = app.pending_requests.first() {
            if !req.prompt.trim().is_empty() {
                for line in sanitize_terminal_text(&req.prompt).lines() {
                    push_drawer_wrapped_spans(
                        &mut out,
                        t.yellow,
                        vec![Span::styled(
                            line.to_string(),
                            Style::default().fg(t.fg_soft),
                        )],
                        body_w,
                    );
                }
            }
        }
        return out;
    }

    // Idle / Responding / fallback: show ONLY thinking if present; otherwise latest/failed tool details.
    if let Some(thought) = last_turn.and_then(|turn| turn.all_thoughts_text()) {
        let clean = sanitize_terminal_text(&thought);
        for line in clean.lines() {
            if line.trim().is_empty() {
                out.push(Line::from(Span::styled(
                    "▎ ",
                    Style::default().fg(t.border),
                )));
            } else {
                push_drawer_wrapped_spans(
                    &mut out,
                    t.magenta,
                    vec![Span::styled(
                        line.to_string(),
                        Style::default()
                            .fg(t.fg_soft)
                            .add_modifier(Modifier::ITALIC),
                    )],
                    body_w,
                );
            }
        }
        return out;
    }

    if let Some(tool) = last_turn.and_then(|turn| {
        turn.tools
            .iter()
            .rev()
            .find(|tl| tl.status == "failed")
            .or_else(|| turn.tools.last())
    }) {
        push_tool_detail_into_drawer(&mut out, tool, app, rail_color, body_w);
    }
    out
}

pub fn status_drawer_body_height(app: &AppState, width: u16, total_height: u16) -> u16 {
    if !app.status_bar_expanded || total_height < 12 {
        return 0;
    }
    let lines = build_status_drawer_lines(app, width);
    if lines.is_empty() {
        return 0;
    }
    let max_rows = ((total_height as usize) / 3).clamp(3, 12);
    lines.len().min(max_rows) as u16
}

pub fn composer_height(app: &AppState, width: u16, total_height: u16) -> u16 {
    let locked_h: u16 = u16::from(!app.queued_prompts.is_empty());
    let min_needed = locked_h.saturating_add(3);
    let max_total: u16 = ((total_height as u32) / 3)
        .clamp(3 + locked_h as u32, 10)
        .min(total_height.saturating_sub(3).max(3) as u32) as u16;
    let inner_w = width.saturating_sub(2).max(1) as usize;
    let text_w = inner_w.saturating_sub(2).max(1);
    let lines = layout_composer_visual_lines(&app.composer_text, app.composer_cursor, text_w)
        .lines
        .len()
        .max(1);
    let box_h = (lines.saturating_add(2).min(u16::MAX as usize) as u16).max(3);
    let base_total = locked_h
        .saturating_add(box_h)
        .clamp(min_needed.min(max_total), max_total);
    let raw_drawer_h = status_drawer_body_height(app, width, total_height);
    let max_drawer = total_height.saturating_sub(base_total.saturating_add(6));
    let drawer_h = raw_drawer_h.min(max_drawer);
    base_total.saturating_add(drawer_h)
}

pub fn todos_height(app: &AppState, total_height: u16) -> u16 {
    if app.todos.is_empty() {
        return 0;
    }
    if !app.todos_is_expanded() || total_height < 18 {
        return 1;
    }
    let max_items = ((total_height as usize) / 4).clamp(3, 7);
    let visible = app.todos.len().min(max_items);
    let has_overflow = usize::from(app.todos.len() > visible);
    (1 + visible + has_overflow) as u16
}

pub fn render_todos(frame: &mut Frame, area: Rect, app: &AppState) -> Vec<HitRegion> {
    let mut hits = Vec::new();
    if area.height == 0 || area.width == 0 {
        return hits;
    }
    let t = &app.theme;
    if !app.todos.is_empty() {
        let total = app.todos.len();
        let done = app
            .todos
            .iter()
            .filter(|td| matches!(td.status.as_str(), "completed" | "done"))
            .count();
        let all_done = app.are_todos_all_done();
        let expanded = app.todos_is_expanded() && area.height > 1;
        let waiting_bg = !app.is_running && !all_done && app.pending_background_tasks > 0;
        let has_paused = app.todos.iter().any(|td| {
            td.status == "paused"
                || (!app.is_running && matches!(td.status.as_str(), "in_progress" | "running"))
        });
        let accent = if all_done {
            t.green
        } else if waiting_bg {
            t.cyan
        } else if has_paused && !app.has_active_running_todo() {
            t.yellow
        } else {
            t.cyan
        };
        let bar_w = 8usize;
        let filled = ((done * bar_w + total / 2) / total.max(1)).min(bar_w);
        let prog_filled = "█".repeat(filled);
        let prog_empty = "░".repeat(bar_w.saturating_sub(filled));

        let mut lines: Vec<Line<'static>> = Vec::with_capacity(area.height as usize);
        let chev = if expanded { "▾" } else { "▸" };
        let right_hint = if area.width >= 48 {
            if expanded {
                " click to collapse "
            } else {
                " click to expand "
            }
        } else if expanded {
            " [−] "
        } else {
            " [+] "
        };
        let mut hspans = vec![
            Span::styled(
                "▎ ",
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{chev} "), Style::default().fg(accent)),
            Span::styled(
                "Tasks",
                Style::default()
                    .fg(t.fg_bright)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {done}/{total} "), Style::default().fg(t.muted)),
            Span::styled(prog_filled, Style::default().fg(accent)),
            Span::styled(prog_empty, Style::default().fg(t.empty_bar)),
        ];
        let mut used_w: usize = hspans.iter().map(|s| s.content.as_ref().width()).sum();
        let right_w = right_hint.width();
        let avail_mid = (area.width as usize).saturating_sub(used_w + right_w + 1);
        if !expanded && avail_mid >= 8 {
            let suffix = if all_done {
                Some((" · All done".to_string(), Style::default().fg(t.green)))
            } else if app.is_running {
                if let Some(act) = app
                    .todos
                    .iter()
                    .find(|td| matches!(td.status.as_str(), "in_progress" | "running"))
                {
                    let lbl = truncate_display(&one_line(&act.text), avail_mid.saturating_sub(5));
                    Some((
                        format!(" · {} {lbl}", app.spinner_glyph()),
                        Style::default().fg(t.fg_soft),
                    ))
                } else if let Some(paused) = app.todos.iter().find(|td| td.status == "paused") {
                    let lbl =
                        truncate_display(&one_line(&paused.text), avail_mid.saturating_sub(5));
                    Some((format!(" · ⏸ {lbl}"), Style::default().fg(t.yellow)))
                } else {
                    app.todos
                        .iter()
                        .find(|td| {
                            !matches!(
                                td.status.as_str(),
                                "completed" | "done" | "skipped" | "cancelled"
                            )
                        })
                        .or_else(|| app.todos.first())
                        .map(|first| {
                            let lbl = truncate_display(
                                &one_line(&first.text),
                                avail_mid.saturating_sub(5),
                            );
                            (format!(" · ○ {lbl}"), Style::default().fg(t.muted))
                        })
                }
            } else if waiting_bg {
                let target = app
                    .todos
                    .iter()
                    .find(|td| matches!(td.status.as_str(), "paused" | "in_progress" | "running"))
                    .or_else(|| {
                        app.todos.iter().find(|td| {
                            !matches!(
                                td.status.as_str(),
                                "completed" | "done" | "skipped" | "cancelled"
                            )
                        })
                    });
                let suffix_txt = if let Some(td) = target {
                    let lbl = truncate_display(&one_line(&td.text), avail_mid.saturating_sub(14));
                    format!(" · ⏳ {lbl} (bg)")
                } else {
                    " · ⏳ waiting on bg task".to_string()
                };
                Some((suffix_txt, Style::default().fg(t.cyan)))
            } else if let Some(paused) = app
                .todos
                .iter()
                .find(|td| matches!(td.status.as_str(), "paused" | "in_progress" | "running"))
            {
                let lbl = truncate_display(&one_line(&paused.text), avail_mid.saturating_sub(5));
                Some((format!(" · ⏸ {lbl}"), Style::default().fg(t.yellow)))
            } else {
                app.todos
                    .iter()
                    .find(|td| {
                        !matches!(
                            td.status.as_str(),
                            "completed" | "done" | "skipped" | "cancelled"
                        )
                    })
                    .or_else(|| app.todos.first())
                    .map(|first| {
                        let lbl =
                            truncate_display(&one_line(&first.text), avail_mid.saturating_sub(5));
                        (format!(" · ○ {lbl}"), Style::default().fg(t.muted))
                    })
            };
            if let Some((txt, st)) = suffix {
                used_w += txt.width();
                hspans.push(Span::styled(txt, st));
            }
        }
        let gap = (area.width as usize).saturating_sub(used_w + right_w);
        if gap > 0 {
            hspans.push(Span::raw(" ".repeat(gap)));
        }
        if used_w + right_w <= area.width as usize {
            hspans.push(Span::styled(right_hint, Style::default().fg(t.muted)));
        }
        lines.push(Line::from(hspans));
        hits.push(HitRegion {
            area: Rect {
                x: area.x,
                y: area.y,
                width: area.width,
                height: 1,
            },
            hit: UiHit::ToggleTodos,
        });

        if expanded {
            let avail_rows = area.height.saturating_sub(1) as usize;
            let needs_overflow = total > avail_rows && avail_rows >= 2;
            let list_cap = if needs_overflow {
                avail_rows - 1
            } else {
                avail_rows
            };
            let focus_idx = app
                .todos
                .iter()
                .position(|td| matches!(td.status.as_str(), "in_progress" | "running" | "paused"))
                .or_else(|| {
                    app.todos.iter().position(|td| {
                        !matches!(
                            td.status.as_str(),
                            "completed" | "done" | "skipped" | "cancelled"
                        )
                    })
                })
                .unwrap_or_else(|| total.saturating_sub(1));
            let half = list_cap / 2;
            let mut start = focus_idx.saturating_sub(half);
            if start + list_cap > total {
                start = total.saturating_sub(list_cap);
            }
            let end = (start + list_cap).min(total);
            let text_budget = (area.width as usize).saturating_sub(7).max(6);

            for todo in &app.todos[start..end] {
                let clean = one_line(&todo.text);
                let shown = truncate_display(&clean, text_budget);
                let (rail_col, icon, icon_style, txt_style) = match todo.status.as_str() {
                    "completed" | "done" => (
                        t.border,
                        "✓",
                        Style::default().fg(t.green),
                        Style::default()
                            .fg(t.muted)
                            .add_modifier(Modifier::CROSSED_OUT),
                    ),
                    "in_progress" | "running" if app.is_running => (
                        t.cyan,
                        app.spinner_glyph(),
                        Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
                        Style::default()
                            .fg(t.fg_bright)
                            .add_modifier(Modifier::BOLD),
                    ),
                    "in_progress" | "running" | "paused" if waiting_bg => (
                        t.cyan,
                        "⏳",
                        Style::default().fg(t.cyan),
                        Style::default().fg(t.fg_soft),
                    ),
                    "in_progress" | "running" | "paused" => (
                        t.yellow,
                        "⏸",
                        Style::default().fg(t.yellow),
                        Style::default().fg(t.fg_soft),
                    ),
                    "failed" | "error" => (
                        t.red,
                        "✗",
                        Style::default().fg(t.red).add_modifier(Modifier::BOLD),
                        Style::default().fg(t.red),
                    ),
                    "skipped" | "cancelled" => (
                        t.border,
                        "–",
                        Style::default().fg(t.muted),
                        Style::default()
                            .fg(t.muted)
                            .add_modifier(Modifier::CROSSED_OUT),
                    ),
                    _ => (
                        t.border,
                        "○",
                        Style::default().fg(t.muted),
                        Style::default().fg(t.fg_soft),
                    ),
                };
                lines.push(Line::from(vec![
                    Span::styled("▎ ", Style::default().fg(rail_col)),
                    Span::styled(format!("  {icon} "), icon_style),
                    Span::styled(shown, txt_style),
                ]));
            }
            if needs_overflow {
                let hidden = total.saturating_sub(end - start);
                lines.push(Line::from(vec![
                    Span::styled("▎ ", Style::default().fg(t.border)),
                    Span::styled(
                        format!(
                            "    … +{hidden} more step{}",
                            if hidden == 1 { "" } else { "s" }
                        ),
                        Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
                    ),
                ]));
            }
        }
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(t.surface)),
            area,
        );
    }
    hits
}

pub fn render_composer(
    frame: &mut Frame,
    area: Rect,
    app: &mut AppState,
    selected_chars: usize,
) -> (Vec<HitRegion>, Rect, Rect) {
    let mut hits = Vec::new();
    let t = &app.theme;
    if area.height == 0 || area.width == 0 {
        app.status_drawer_total_lines = 0;
        app.status_drawer_viewport_height = 0;
        return (hits, Rect::default(), Rect::default());
    }

    let locked_h: u16 = u16::from(!app.queued_prompts.is_empty() && area.height >= 4);
    let has_top_bar = area.height >= locked_h + 3 && area.width >= 6;
    let (bar_x, bar_w) = if area.width >= 4 {
        (area.x.saturating_add(1), area.width.saturating_sub(2))
    } else {
        (area.x, area.width)
    };
    let drawer_lines = if has_top_bar && app.status_bar_expanded {
        build_status_drawer_lines(app, bar_w)
    } else {
        Vec::new()
    };
    let max_drawer_h = area.height.saturating_sub(locked_h + 3);
    let drawer_h: u16 = if drawer_lines.is_empty() {
        0
    } else {
        (drawer_lines.len().min(u16::MAX as usize) as u16).min(max_drawer_h)
    };
    let drawer_rect = Rect {
        x: bar_x,
        y: area.y,
        width: bar_w,
        height: drawer_h,
    };
    let locked_rect = Rect {
        x: bar_x,
        y: area.y.saturating_add(drawer_h),
        width: bar_w,
        height: locked_h,
    };
    let box_y = area.y.saturating_add(drawer_h + locked_h);
    let box_rect = Rect {
        x: area.x,
        y: box_y,
        width: area.width,
        height: area.height.saturating_sub(drawer_h + locked_h),
    };
    let bar_rect = Rect {
        x: bar_x,
        y: box_rect.y,
        width: bar_w,
        height: u16::from(has_top_bar),
    };

    let inner_w = box_rect.width.saturating_sub(2).max(1) as usize;
    let text_w = inner_w.saturating_sub(2).max(1);
    let inner_h = box_rect.height.saturating_sub(2) as usize;
    let text_view_h = inner_h.max(1);

    let vis = layout_composer_visual_lines(&app.composer_text, app.composer_cursor, text_w);
    let total_vis = vis.lines.len().max(1);
    app.composer_total_lines = total_vis.min(u16::MAX as usize) as u16;
    app.composer_viewport_height = text_view_h.min(u16::MAX as usize) as u16;
    let max_scroll = total_vis.saturating_sub(text_view_h).min(u16::MAX as usize) as u16;

    if app.composer_follow_cursor {
        let cur_r = vis.cursor_row.min(u16::MAX as usize) as u16;
        let view_h_u16 = text_view_h as u16;
        if cur_r < app.composer_scroll {
            app.composer_scroll = cur_r;
        } else if cur_r >= app.composer_scroll.saturating_add(view_h_u16) {
            app.composer_scroll = cur_r.saturating_add(1).saturating_sub(view_h_u16);
        }
    }
    if app.composer_scroll > max_scroll {
        app.composer_scroll = max_scroll;
    }
    let scroll = app.composer_scroll as usize;

    // 1) Organized Composer Status Bar + Optional Expandable Detail Drawer
    let drawer_showing = drawer_rect.height > 0 && !drawer_lines.is_empty();
    let mut drawer_scroll_badge: Option<String> = None;
    if drawer_showing {
        let total = drawer_lines.len().min(u16::MAX as usize) as u16;
        let vp = drawer_rect.height;
        if !app.status_drawer_follow_tail && app.status_drawer_total_lines > 0 {
            // It counts from the bottom, where the new lines are.
            let new_lines = total.saturating_sub(app.status_drawer_total_lines);
            app.status_drawer_scroll = app.status_drawer_scroll.saturating_add(new_lines);
        }
        app.status_drawer_total_lines = total;
        app.status_drawer_viewport_height = vp;
        let max_dscroll = total.saturating_sub(vp);
        if app.status_drawer_follow_tail {
            app.status_drawer_scroll = 0;
        } else if app.status_drawer_scroll > max_dscroll {
            app.status_drawer_scroll = max_dscroll;
        }
        let d_scroll_y = max_dscroll.saturating_sub(app.status_drawer_scroll);
        if max_dscroll > 0 {
            let start_ln = d_scroll_y as usize + 1;
            let end_ln = (d_scroll_y as usize + vp as usize).min(total as usize);
            drawer_scroll_badge = Some(format!(" [{start_ln}–{end_ln}/{total}]"));
        }
        frame.render_widget(
            Paragraph::new(drawer_lines)
                .scroll((d_scroll_y, 0))
                .style(Style::default().bg(t.surface)),
            drawer_rect,
        );
    } else {
        app.status_drawer_total_lines = 0;
        app.status_drawer_viewport_height = 0;
    }

    let act = app.effective_activity();
    let border_color = if act == ActivityState::Waiting {
        t.yellow
    } else if app.has_selection() {
        t.orange
    } else if app.is_running {
        activity_color(act, t)
    } else {
        t.border
    };

    let mut status_top_line: Option<Line<'static>> = None;
    if bar_rect.height == 1 {
        let summary = resolve_status_bar_summary(app);
        let act = summary.act;
        let act_color = activity_color(act, t);
        let can_toggle = summary.expandable || app.status_bar_expanded;
        if can_toggle {
            // Register bar toggle hit FIRST so middle pills (Copy/Clear) registered later take
            // precedence under reverse hit-testing.
            hits.push(HitRegion {
                area: bar_rect,
                hit: UiHit::ToggleStatusDrawer,
            });
        }
        let glyph = match act {
            ActivityState::Waiting => "◆",
            ActivityState::Idle => "●",
            ActivityState::Reaped => "○",
            ActivityState::Error => "✗",
            _ => app.spinner_glyph(),
        };
        let mut bar_spans: Vec<Span<'static>> = Vec::new();
        let mut left_w = 0usize;
        if drawer_showing {
            let lead = " ▾ ";
            left_w += lead.width();
            bar_spans.push(Span::styled(lead, Style::default().fg(act_color)));
        } else if can_toggle {
            let lead = " ▴ ";
            left_w += lead.width();
            bar_spans.push(Span::styled(lead, Style::default().fg(t.muted)));
        } else {
            left_w += 1;
            bar_spans.push(Span::raw(" "));
        }
        let status_txt = format!("{glyph} {}", summary.label);
        left_w += status_txt.width();
        bar_spans.push(Span::styled(
            status_txt,
            Style::default().fg(act_color).add_modifier(
                if act == ActivityState::Idle || act == ActivityState::Reaped {
                    Modifier::empty()
                } else {
                    Modifier::BOLD
                },
            ),
        ));

        // Right zone: optional drawer scroll badge + collapse hint + live elapsed clock / duration
        let mut right_spans: Vec<Span<'static>> = Vec::new();
        let mut right_w = 0usize;
        let bar_total_w = bar_rect.width as usize;

        if let Some(ref badge) = drawer_scroll_badge {
            if bar_total_w >= 48 {
                right_w += badge.width();
                right_spans.push(Span::styled(badge.clone(), Style::default().fg(t.muted)));
            }
        }
        if drawer_showing && bar_total_w >= 64 {
            let hint = " click to collapse";
            right_w += hint.width();
            right_spans.push(Span::styled(hint, Style::default().fg(t.muted)));
        }
        let clock_txt: Option<(String, Style)> = if let Some(started) = app.turn_started_at {
            if app.is_running || act == ActivityState::Waiting {
                Some((
                    format!(" {} ", AppState::format_elapsed_clock(started.elapsed())),
                    Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
                ))
            } else {
                None
            }
        } else {
            app.last_turn_duration.map(|d| {
                let mark = if act == ActivityState::Error {
                    ""
                } else {
                    "✓ "
                };
                (
                    format!(" {mark}{} ", AppState::format_elapsed_compact(d)),
                    Style::default().fg(t.muted),
                )
            })
        };
        if let Some((ct, cs)) = clock_txt {
            right_w += ct.width();
            right_spans.push(Span::styled(ct, cs));
        }

        // Optional middle contextual pills (highest priority: active selection copy/clear)
        let mut mid_spans: Vec<Span<'static>> = Vec::new();
        let mut mid_hits: Vec<(usize, usize, UiHit)> = Vec::new();
        let mut mid_w = 0usize;
        if selected_chars > 0 {
            let copy_lbl = if bar_total_w < 54 {
                format!("[Copy {selected_chars}]")
            } else {
                format!(
                    "[Copy {selected_chars} char{}]",
                    if selected_chars == 1 { "" } else { "s" }
                )
            };
            let clear_lbl = "[×]";
            let cw = copy_lbl.width();
            let xw = clear_lbl.width();
            if left_w + 2 + cw + 1 + xw + right_w <= bar_total_w {
                mid_hits.push((0, cw, UiHit::CopySelection));
                mid_hits.push((cw + 1, xw, UiHit::ClearSelection));
                mid_spans.push(Span::styled(
                    copy_lbl,
                    Style::default()
                        .fg(t.accent_fg)
                        .bg(t.accent)
                        .add_modifier(Modifier::BOLD),
                ));
                mid_spans.push(Span::raw(" "));
                mid_spans.push(Span::styled(clear_lbl, Style::default().fg(t.muted)));
                mid_w = cw + 1 + xw;
            }
        } else if max_scroll > 0 {
            let rng = format!(
                "[{}–{}/{}]",
                scroll + 1,
                (scroll + text_view_h).min(total_vis),
                total_vis
            );
            if left_w + 2 + rng.width() + right_w <= bar_total_w {
                mid_w = rng.width();
                mid_spans.push(Span::styled(rng, Style::default().fg(t.muted)));
            }
        } else if !app.pasted_blocks.is_empty() {
            let hint = if bar_total_w < 56 {
                "tap paste chip"
            } else {
                "click paste chip to expand"
            };
            if left_w + 2 + hint.width() + right_w <= bar_total_w {
                mid_w = hint.width();
                mid_spans.push(Span::styled(hint, Style::default().fg(t.muted)));
            }
        } else if app.stashed_draft.is_some() {
            let stash = if bar_total_w < 52 {
                "[stashed]"
            } else {
                "[stashed · Ctrl+S]"
            };
            if left_w + 2 + stash.width() + right_w <= bar_total_w {
                mid_w = stash.width();
                mid_spans.push(Span::styled(stash, Style::default().fg(t.cyan)));
            }
        }

        // Fit rich status detail (live truncated thinking, file path, script/command, tool, etc.)
        // using the full remaining bar width rather than a tiny hard cap.
        let extra_suffix = if summary.extra_count > 0 {
            format!(" (+{})", summary.extra_count)
        } else {
            String::new()
        };
        let extra_w = extra_suffix.width();
        let reserved = left_w + right_w + if mid_w > 0 { mid_w + 2 } else { 0 } + 4 + extra_w;
        let avail_for_detail = bar_total_w.saturating_sub(reserved);
        if !drawer_showing || !summary.detail_italic {
            if avail_for_detail >= 6 {
                if let Some(ref detail) = summary.detail {
                    if !detail.is_empty() {
                        let truncated = truncate_display(detail, avail_for_detail);
                        let seg = format!(" · {truncated}");
                        left_w += seg.width();
                        let style = if summary.detail_italic {
                            Style::default().fg(t.muted).add_modifier(Modifier::ITALIC)
                        } else {
                            Style::default().fg(t.muted)
                        };
                        bar_spans.push(Span::styled(seg, style));
                        if extra_w > 0 {
                            left_w += extra_w;
                            bar_spans.push(Span::styled(extra_suffix, Style::default().fg(t.cyan)));
                        }
                    }
                }
            } else if extra_w > 0
                && left_w + extra_w + if mid_w > 0 { mid_w + 2 } else { 0 } + right_w + 2
                    <= bar_total_w
            {
                left_w += extra_w;
                bar_spans.push(Span::styled(extra_suffix, Style::default().fg(t.cyan)));
            }
        } else if act == ActivityState::Idle {
            let tag = " · Thought";
            if left_w + tag.width() + if mid_w > 0 { mid_w + 2 } else { 0 } + right_w + 2
                <= bar_total_w
            {
                left_w += tag.width();
                bar_spans.push(Span::styled(
                    tag,
                    Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
                ));
            }
        }

        let push_border_gap =
            |spans: &mut Vec<Span<'static>>, gap: usize, pad_left: bool, pad_right: bool| {
                if gap == 0 {
                    return;
                }
                let pl = usize::from(pad_left && gap >= 2);
                let pr = usize::from(pad_right && gap >= pl + 2);
                let line_w = gap.saturating_sub(pl + pr);
                if pl > 0 {
                    spans.push(Span::raw(" "));
                }
                if line_w > 0 {
                    spans.push(Span::styled(
                        "─".repeat(line_w),
                        Style::default().fg(border_color),
                    ));
                }
                if pr > 0 {
                    spans.push(Span::raw(" "));
                }
            };

        if mid_w > 0 {
            let space_left = bar_total_w.saturating_sub(left_w + mid_w + right_w);
            let pad_before = (space_left / 2).max(1).min(space_left);
            let mid_start_col = left_w + pad_before;
            push_border_gap(&mut bar_spans, pad_before, true, true);
            bar_spans.extend(mid_spans);
            for (rel_x, w, hit) in mid_hits {
                hits.push(HitRegion {
                    area: Rect {
                        x: bar_rect.x.saturating_add((mid_start_col + rel_x) as u16),
                        y: bar_rect.y,
                        width: w as u16,
                        height: 1,
                    },
                    hit,
                });
            }
            left_w = mid_start_col + mid_w;
        }

        let gap_right = bar_total_w.saturating_sub(left_w + right_w);
        push_border_gap(&mut bar_spans, gap_right, true, false);
        bar_spans.extend(right_spans);

        status_top_line = Some(Line::from(bar_spans));
    }

    // 2) Locked Follow-Up Bar (visible whenever a message is queued/locked in the bar)
    if locked_rect.height == 1 {
        let q0 = &app.queued_prompts[0];
        let q_count = app.queued_prompts.len();
        let prefix_txt = if q_count > 1 {
            format!("Queued ({q_count}): ")
        } else {
            "Queued: ".to_string()
        };
        let files_tag = if q0.attachments.is_empty() {
            String::new()
        } else {
            let n = q0.attachments.len();
            format!(" [+{n} file{}]", if n == 1 { "" } else { "s" })
        };
        let raw_first = sanitize_terminal_text(&q0.text)
            .lines()
            .next()
            .unwrap_or("")
            .to_string();

        let total_w = locked_rect.width as usize;
        let steer_lbl = if app.is_running {
            if total_w < 58 {
                "[↵ Steer]"
            } else {
                "[Enter Steer]"
            }
        } else if total_w < 58 {
            "[↵ Send]"
        } else {
            "[Enter Send]"
        };
        let edit_lbl = "[Esc Edit]";
        let steer_w = steer_lbl.width();
        let edit_w = edit_lbl.width();
        let actions_w = steer_w + 1 + edit_w + 1;
        let lead_w = 2 + prefix_txt.width();
        let preview_budget = total_w.saturating_sub(lead_w + actions_w + 1 + files_tag.width());
        let preview = if raw_first.is_empty() {
            String::new()
        } else {
            truncate_display(&raw_first, preview_budget)
        };
        let mut lspans = vec![
            Span::styled(
                "▎ ",
                Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                prefix_txt,
                Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
            ),
        ];
        if !preview.is_empty() {
            lspans.push(Span::styled(
                preview.clone(),
                Style::default().fg(t.fg_bright),
            ));
        }
        if !files_tag.is_empty() {
            lspans.push(Span::styled(files_tag.clone(), Style::default().fg(t.cyan)));
        }
        let used_left = lead_w + preview.width() + files_tag.width();
        let gap = total_w.saturating_sub(used_left + actions_w);
        if gap > 0 {
            lspans.push(Span::raw(" ".repeat(gap)));
        }
        let steer_x = locked_rect.x.saturating_add((used_left + gap) as u16);
        let edit_x = steer_x.saturating_add((steer_w + 1) as u16);
        let steer_style = if app.is_running {
            Style::default()
                .fg(t.accent_fg)
                .bg(t.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(t.green)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        };
        lspans.push(Span::styled(steer_lbl, steer_style));
        lspans.push(Span::raw(" "));
        lspans.push(Span::styled(
            edit_lbl,
            Style::default()
                .fg(t.yellow)
                .add_modifier(Modifier::UNDERLINED),
        ));
        lspans.push(Span::raw(" "));

        hits.push(HitRegion {
            area: Rect {
                x: steer_x,
                y: locked_rect.y,
                width: (steer_w as u16).min(
                    locked_rect
                        .x
                        .saturating_add(locked_rect.width)
                        .saturating_sub(steer_x),
                ),
                height: 1,
            },
            hit: UiHit::SteerQueued,
        });
        hits.push(HitRegion {
            area: Rect {
                x: edit_x,
                y: locked_rect.y,
                width: (edit_w as u16).min(
                    locked_rect
                        .x
                        .saturating_add(locked_rect.width)
                        .saturating_sub(edit_x),
                ),
                height: 1,
            },
            hit: UiHit::EditQueued,
        });
        frame.render_widget(
            Paragraph::new(Line::from(lspans)).style(Style::default().bg(t.surface_alt)),
            locked_rect,
        );
    }

    // 3) Bordered Input Box
    let mut token_ranges: Vec<(usize, usize, u32)> = Vec::new();
    for block in &app.pasted_blocks {
        if let Some(pos) = app.composer_text.find(&block.token) {
            token_ranges.push((pos, pos + block.token.len(), block.id));
        }
    }
    token_ranges.sort_by_key(|&(s, _, _)| s);
    let comp_sel = app.composer_selection_range();

    let mut lines: Vec<Line<'static>> = Vec::new();
    if app.composer_text.is_empty() {
        let placeholder = if let Some(ref ghost) = app.prompt_suggestion {
            Span::styled(
                format!("{ghost} (Tab to accept)"),
                Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
            )
        } else if !app.queued_prompts.is_empty() && app.is_running {
            let msg = if box_rect.width < 64 {
                "Enter steer · Esc edit"
            } else {
                "Enter to steer now · Esc to edit · waits for turn otherwise"
            };
            Span::styled(msg, Style::default().fg(t.muted))
        } else if app.is_running {
            let msg = if app.pending_quick_return.is_some() {
                if box_rect.width < 56 {
                    "Returning message…"
                } else {
                    "Interrupting & returning message to composer…"
                }
            } else if app.can_quick_return_active_turn() {
                if box_rect.width < 56 {
                    "Enter locks follow-up · Esc returns"
                } else {
                    "Type a follow-up (Enter locks in bar) · Esc returns"
                }
            } else if box_rect.width < 56 {
                "Enter locks follow-up · Esc stops"
            } else {
                "Type a follow-up (Enter locks in bar) · Esc stops"
            };
            Span::styled(msg, Style::default().fg(t.muted))
        } else {
            let msg = if box_rect.width < 42 {
                "Ask anything..."
            } else if box_rect.width < 66 {
                "Ask anything... (/ cmd · @ file)"
            } else {
                "Ask anything... (Shift+Enter newline · / commands · @ files)"
            };
            Span::styled(msg, Style::default().fg(t.muted))
        };
        lines.push(Line::from(vec![
            Span::styled(
                "› ",
                Style::default().fg(t.orange).add_modifier(Modifier::BOLD),
            ),
            placeholder,
        ]));
    } else {
        let inner_right = box_rect.x.saturating_add(box_rect.width.saturating_sub(1));
        let end = (scroll + text_view_h).min(vis.lines.len());
        let plain_style = Style::default().fg(t.fg_bright);
        let chip_style = Style::default()
            .fg(t.cyan)
            .bg(t.surface_alt)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        let sel_style = Style::default().bg(t.accent).fg(t.accent_fg);
        for (disp_idx, vl) in vis.lines[scroll..end].iter().enumerate() {
            let prefix = if vl.is_first_of_text { "› " } else { "  " };
            let mut spans = vec![Span::styled(
                prefix,
                Style::default().fg(t.orange).add_modifier(Modifier::BOLD),
            )];
            let screen_y = box_rect.y.saturating_add(1 + disp_idx as u16);

            // Emit pasted-chip hit regions for any chip overlapping this visual line.
            for &(ts, te, bid) in &token_ranges {
                if te <= vl.byte_start || ts >= vl.byte_end {
                    continue;
                }
                let ov_s = clamp_char_boundary(&vl.text, ts.saturating_sub(vl.byte_start));
                let ov_e = clamp_char_boundary(&vl.text, te.saturating_sub(vl.byte_start));
                if ov_s >= ov_e {
                    continue;
                }
                let before_w = vl.text[..ov_s].width() as u16;
                let chip_w = vl.text[ov_s..ov_e].width() as u16;
                let hx = box_rect.x.saturating_add(3).saturating_add(before_w);
                if chip_w > 0
                    && hx < inner_right
                    && screen_y < box_rect.y.saturating_add(box_rect.height.saturating_sub(1))
                {
                    hits.push(HitRegion {
                        area: Rect {
                            x: hx,
                            y: screen_y,
                            width: chip_w.min(inner_right.saturating_sub(hx)),
                            height: 1,
                        },
                        hit: UiHit::ExpandPastedBlock(bid),
                    });
                }
            }

            if token_ranges.is_empty() && comp_sel.is_none() {
                spans.push(Span::styled(vl.text.clone(), plain_style));
            } else {
                // Collect sorted segment boundaries inside [vl.byte_start, vl.byte_end] for chips & selection.
                let mut bounds: Vec<usize> = vec![vl.byte_start, vl.byte_end];
                for &(ts, te, _) in &token_ranges {
                    if ts > vl.byte_start && ts < vl.byte_end {
                        bounds.push(ts);
                    }
                    if te > vl.byte_start && te < vl.byte_end {
                        bounds.push(te);
                    }
                }
                if let Some((ss, se)) = comp_sel {
                    if ss > vl.byte_start && ss < vl.byte_end {
                        bounds.push(ss);
                    }
                    if se > vl.byte_start && se < vl.byte_end {
                        bounds.push(se);
                    }
                }
                bounds.sort_unstable();
                bounds.dedup();
                for pair in bounds.windows(2) {
                    let gs = pair[0];
                    let ge = pair[1];
                    if gs >= ge {
                        continue;
                    }
                    let rs = clamp_char_boundary(&vl.text, gs.saturating_sub(vl.byte_start));
                    let re = clamp_char_boundary(&vl.text, ge.saturating_sub(vl.byte_start));
                    if rs >= re {
                        continue;
                    }
                    let in_chip = token_ranges.iter().any(|&(ts, te, _)| gs >= ts && ge <= te);
                    let in_sel = comp_sel.is_some_and(|(ss, se)| gs >= ss && ge <= se);
                    let mut st = if in_chip { chip_style } else { plain_style };
                    if in_sel {
                        st = st.patch(sel_style);
                    }
                    spans.push(Span::styled(vl.text[rs..re].to_string(), st));
                }
                // Show a subtle selection marker on an empty logical line spanned by a multi-line selection.
                if vl.text.is_empty()
                    && comp_sel.is_some_and(|(ss, se)| ss <= vl.byte_start && se > vl.byte_start)
                {
                    spans.push(Span::styled(" ", sel_style));
                }
            }
            lines.push(Line::from(spans));
        }
        if let (Some(hint), Some(line)) = (app.harness_command_hint(), lines.last_mut()) {
            let hint = one_line(hint);
            line.push_span(Span::styled(hint, Style::default().fg(t.muted)));
        }
    }

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color));
    frame.render_widget(Paragraph::new(lines).block(block), box_rect);
    if let Some(top_line) = status_top_line {
        frame.render_widget(Paragraph::new(top_line), bar_rect);
    }

    if has_top_bar {
        if let Some((mut label, clicks)) = composer_corner(app, area.width) {
            label.spans.insert(0, Span::raw(" "));
            label.push_span(" ");
            let width = bar_w.min(label.width() as u16);
            let place = Rect::new(bar_rect.right() - width, box_rect.bottom() - 1, width, 1);
            frame.render_widget(Paragraph::new(label), place);
            for (x, part_w, hit) in clicks {
                // The spaces at its ends belong to what is next to them.
                let start = if x == 0 { 0 } else { x + 1 };
                let end = x + 1 + part_w;
                let end = if end + 1 >= width { width } else { end };
                let part = Rect::new(place.x + start, place.y, end - start, 1);
                let area = part.intersection(place);
                hits.push(HitRegion { area, hit });
            }
        }
    }

    // Draw a subtle proportional thumb on the right border when composer text overflows vertically.
    if max_scroll > 0 && inner_h >= 1 && box_rect.width >= 2 {
        let thumb_h = ((text_view_h * inner_h) / total_vis).max(1).min(inner_h);
        let max_top = inner_h.saturating_sub(thumb_h);
        let thumb_top = ((scroll * max_top) / max_scroll as usize).min(max_top);
        let rail_x = box_rect.x + box_rect.width - 1;
        for row in thumb_top..(thumb_top + thumb_h) {
            let cell = Rect {
                x: rail_x,
                y: box_rect.y + 1 + row as u16,
                width: 1,
                height: 1,
            };
            frame.render_widget(
                Paragraph::new(Span::styled("█", Style::default().fg(t.accent))),
                cell,
            );
        }
    }

    let text_rect = Rect {
        x: box_rect.x.saturating_add(3),
        y: box_rect.y.saturating_add(1),
        width: text_w.min(u16::MAX as usize) as u16,
        height: text_view_h.min(u16::MAX as usize) as u16,
    };

    // Position terminal cursor inside composer when visible and no modal hides it.
    if matches!(app.overlay, crate::state::app::Overlay::None)
        && app.pending_requests.is_empty()
        && vis.cursor_row >= scroll
        && vis.cursor_row < scroll + text_view_h
    {
        let inner_x = box_rect.x + 1;
        let inner_y = box_rect.y + 1;
        let max_col = inner_w.saturating_sub(1);
        let col_offset = (2 + vis.cursor_col).min(max_col) as u16;
        let row_offset = (vis.cursor_row - scroll) as u16;
        let cx = inner_x.saturating_add(col_offset);
        let cy = inner_y.saturating_add(row_offset);
        if cx < box_rect.x.saturating_add(box_rect.width.saturating_sub(1))
            && cy < box_rect.y.saturating_add(box_rect.height.saturating_sub(1))
        {
            frame.set_cursor_position((cx, cy));
        }
    }
    (hits, text_rect, drawer_rect)
}

pub fn render_popup(
    frame: &mut Frame,
    composer_area: Rect,
    items: &[PopupItem],
    selected: usize,
    title: &str,
    theme: &Theme,
) -> Option<(Rect, Vec<crate::ui::overlays::HitRegion>)> {
    if items.is_empty() || composer_area.y < 3 {
        return None;
    }
    let height = (items.len().min(8) + 2) as u16;
    let y = composer_area.y.saturating_sub(height);
    let area = Rect {
        x: composer_area.x,
        y,
        width: composer_area.width.min(90),
        height: height.min(composer_area.y),
    };
    let (start, end) = crate::ui::overlays::window_slice(
        items.len(),
        selected,
        area.height.saturating_sub(2) as usize,
    );
    let mut hits = Vec::new();
    let list_items: Vec<ListItem> = items[start..end]
        .iter()
        .enumerate()
        .map(|(offset, item)| {
            let i = start + offset;
            let row_y = area.y.saturating_add(1 + offset as u16);
            if row_y + 1 < area.y.saturating_add(area.height) {
                hits.push(crate::ui::overlays::HitRegion {
                    area: Rect {
                        x: area.x.saturating_add(1),
                        y: row_y,
                        width: area.width.saturating_sub(2),
                        height: 1,
                    },
                    hit: crate::ui::overlays::UiHit::PopupItem(i),
                });
            }
            let style = if i == selected {
                Style::default()
                    .fg(theme.accent_fg)
                    .bg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg)
            };
            let badge = item
                .badge
                .as_deref()
                .map(|b| format!(" [{b}]"))
                .unwrap_or_default();
            let desc = item
                .description
                .as_deref()
                .map(|d| format!(" — {d}"))
                .unwrap_or_default();
            ListItem::new(Line::from(Span::styled(
                one_line(&format!(" {}{badge}{desc}", item.label)),
                style,
            )))
        })
        .collect();
    frame.render_widget(Clear, area);
    frame.render_widget(
        List::new(list_items).block(
            Block::default()
                .title(format!(" {title} "))
                .borders(Borders::ALL)
                .style(Style::default().bg(theme.surface))
                .border_style(Style::default().fg(theme.accent)),
        ),
        area,
    );
    Some((area, hits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn composer_soft_wraps_tracks_cursor_and_scrolls() {
        let long = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";
        let vis = layout_composer_visual_lines(long, long.len(), 16);
        assert!(
            vis.lines.len() >= 4,
            "expected soft wrap, got {}",
            vis.lines.len()
        );
        assert_eq!(vis.cursor_row, vis.lines.len() - 1);
        for vl in &vis.lines {
            assert!(
                vl.text.width() <= 16,
                "wrapped composer line overflowed 16: {:?}",
                vl.text
            );
        }

        // Vertical cursor movement steps cleanly inside wrapped lines and returns None at bounds.
        let up = move_cursor_vertical(long, long.len(), 16, -1).expect("expected move up");
        assert!(up < long.len());
        assert!(move_cursor_vertical(long, 0, 16, -1).is_none());
        assert!(move_cursor_vertical(long, long.len(), 16, 1).is_none());

        // Click mapping resolves exact byte offset within wrapped visual lines.
        let clicked = cursor_byte_at_visual_pos(long, 16, 1, 2);
        assert!(clicked >= vis.lines[1].byte_start && clicked <= vis.lines[1].byte_end);

        // Composer height stays compact: starts at 3 total rows (status integrated in top border) and caps at 10.
        let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
        assert_eq!(composer_height(&app, 80, 30), 3);
        app.insert_str(
            &(0..30)
                .map(|i| format!("line {i}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let h = composer_height(&app, 80, 30);
        assert_eq!(h, 10);
        assert_eq!(composer_height(&app, 80, 40), 10);

        // Follow cursor scrolls bottom line into view; manual scroll stays clamped.
        let mut term = Terminal::new(TestBackend::new(60, h)).unwrap();
        term.draw(|f| {
            let _ = render_composer(f, f.area(), &mut app, 0);
        })
        .unwrap();
        assert_eq!(app.composer_total_lines, 30);
        assert!(app.composer_scroll > 0);
        let max_scroll = app.composer_total_lines - app.composer_viewport_height;
        app.composer_follow_cursor = false;
        app.composer_scroll = 999;
        term.draw(|f| {
            let _ = render_composer(f, f.area(), &mut app, 0);
        })
        .unwrap();
        assert_eq!(app.composer_scroll, max_scroll);
        let rendered: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            rendered.contains("/30]"),
            "expected scroll indicator in top bar: {rendered:?}"
        );

        // Collapsed paste block renders as clickable chip hit region.
        app.clear_composer();
        let pid = app.insert_pasted_block("a\nb\nc\nd\ne\nf".into());
        let mut chip_hits = Vec::new();
        term.draw(|f| {
            chip_hits = render_composer(f, f.area(), &mut app, 0).0;
        })
        .unwrap();
        assert!(chip_hits
            .iter()
            .any(|hr| hr.hit == UiHit::ExpandPastedBlock(pid)));
    }

    #[test]
    fn composer_top_bar_selection_copy_and_locked_queue_render() {
        let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
        app.conn_status = "Running".into();
        app.is_running = true;
        app.activity = ActivityState::Reading;
        app.activity_detail = Some("composer.rs".into());
        app.turn_started_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(18));
        app.queued_prompts.push(crate::state::app::QueuedPrompt {
            text: "Wait and also check tests".into(),
            raw_text: "Wait and also check tests".into(),
            pasted_blocks: Vec::new(),
            attachments: Vec::new(),
        });
        assert_eq!(word_byte_range_at("hello world_1!", 7), (6, 13));
        assert_eq!(line_byte_range_at("first\nsecond\nthird", 8), (6, 12));

        let mut term = Terminal::new(TestBackend::new(86, 6)).unwrap();
        let mut hits = Vec::new();
        term.draw(|f| {
            hits = render_composer(f, f.area(), &mut app, 12).0;
        })
        .unwrap();
        let rendered: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            rendered.contains("Reading"),
            "missing Reading state: {rendered:?}"
        );
        assert!(
            rendered.contains("composer.rs"),
            "missing detail: {rendered:?}"
        );
        assert!(
            rendered.contains("[Copy 12 chars]"),
            "missing copy pill: {rendered:?}"
        );
        assert!(rendered.contains("00:18"), "missing timer: {rendered:?}");
        assert!(
            rendered.contains("Queued:"),
            "missing locked queue bar: {rendered:?}"
        );
        assert!(
            !rendered.contains('🔒') && !rendered.contains('⏱'),
            "ambiguous emoji leaked into composer: {rendered:?}"
        );
        assert!(
            rendered.contains("[Enter Steer]"),
            "missing steer button: {rendered:?}"
        );
        assert!(
            rendered.contains("[Esc Edit]"),
            "missing edit button: {rendered:?}"
        );
        assert!(hits.iter().any(|h| h.hit == UiHit::CopySelection));
        assert!(hits.iter().any(|h| h.hit == UiHit::ClearSelection));
        assert!(hits.iter().any(|h| h.hit == UiHit::SteerQueued));
        assert!(hits.iter().any(|h| h.hit == UiHit::EditQueued));

        // Mobile width (52 cols) shows compact placeholder without clipping.
        let mut mob = Terminal::new(TestBackend::new(52, 5)).unwrap();
        mob.draw(|f| {
            let _ = render_composer(f, f.area(), &mut app, 0);
        })
        .unwrap();
        let mob_txt: String = mob
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            mob_txt.contains("Enter steer · Esc edit"),
            "mobile placeholder clipped: {mob_txt:?}"
        );
    }

    #[test]
    fn agy_vertical_checklist_renders_progress_toggles_and_auto_collapses() {
        let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
        app.todos = vec![
            crate::state::app::TodoItem {
                text: "Audit usage APIs".into(),
                status: "completed".into(),
            },
            crate::state::app::TodoItem {
                text: "Wire live tool collapse".into(),
                status: "in_progress".into(),
            },
            crate::state::app::TodoItem {
                text: "Add vertical checklist".into(),
                status: "pending".into(),
            },
            crate::state::app::TodoItem {
                text: "Capture PTY previews".into(),
                status: "pending".into(),
            },
        ];
        assert!(app.todos_is_expanded());
        let h = todos_height(&app, 28);
        assert_eq!(h, 5);
        assert_eq!(todos_height(&app, 16), 1);

        let mut term = Terminal::new(TestBackend::new(72, h)).unwrap();
        let mut hits = Vec::new();
        term.draw(|f| {
            hits = render_todos(f, f.area(), &app);
        })
        .unwrap();
        let txt: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(txt.contains("Tasks 1/4"), "missing Tasks header: {txt:?}");
        assert!(
            txt.contains("Audit usage APIs"),
            "missing completed item: {txt:?}"
        );
        assert!(
            txt.contains("Wire live tool collapse"),
            "missing active item: {txt:?}"
        );
        assert!(
            txt.contains("Add vertical checklist"),
            "missing pending item: {txt:?}"
        );
        assert!(hits.iter().any(|hr| hr.hit == UiHit::ToggleTodos));

        // Auto-collapses to 1 line when all items are completed.
        for td in &mut app.todos {
            td.status = "completed".into();
        }
        assert!(!app.todos_is_expanded());
        assert_eq!(todos_height(&app, 28), 1);
        let mut col = Terminal::new(TestBackend::new(72, 1)).unwrap();
        col.draw(|f| {
            let _ = render_todos(f, f.area(), &app);
        })
        .unwrap();
        let col_txt: String = col
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            col_txt.contains("Tasks 4/4") && col_txt.contains("All done"),
            "bad collapsed checklist: {col_txt:?}"
        );
    }

    #[test]
    fn paused_or_idle_checklist_keeps_items_without_spinner() {
        let mut app = AppState::new("/tmp".into(), "antigravity".into(), "antigravity".into());
        app.is_running = true;
        app.todos = vec![
            crate::state::app::TodoItem {
                text: "Inspect config".into(),
                status: "completed".into(),
            },
            crate::state::app::TodoItem {
                text: "Deploy to mac".into(),
                status: "in_progress".into(),
            },
            crate::state::app::TodoItem {
                text: "Verify sync".into(),
                status: "pending".into(),
            },
        ];
        let spinners = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

        // Active running turn shows a spinner glyph on the in_progress item.
        assert!(app.has_active_running_todo());
        let h = todos_height(&app, 28);
        let mut term = Terminal::new(TestBackend::new(72, h)).unwrap();
        term.draw(|f| {
            let _ = render_todos(f, f.area(), &app);
        })
        .unwrap();
        let running_txt: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            spinners.iter().any(|ch| running_txt.contains(*ch)),
            "expected spinner while running: {running_txt:?}"
        );

        // Interruption stops running and pauses active todos while preserving all items.
        app.is_running = false;
        app.pause_active_todos();
        assert_eq!(app.todos.len(), 3);
        assert_eq!(app.todos[0].status, "completed");
        assert_eq!(app.todos[1].status, "paused");
        assert_eq!(app.todos[2].status, "pending");
        assert!(!app.has_active_running_todo());

        // Expanded idle view: no spinner glyph, shows static paused icon and keeps tasks.
        let mut idle_term = Terminal::new(TestBackend::new(72, h)).unwrap();
        idle_term
            .draw(|f| {
                let _ = render_todos(f, f.area(), &app);
            })
            .unwrap();
        let idle_txt: String = idle_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            !spinners.iter().any(|ch| idle_txt.contains(*ch)),
            "spinner must not render when idle/paused: {idle_txt:?}"
        );
        assert!(
            idle_txt.contains("⏸"),
            "expected static paused icon: {idle_txt:?}"
        );
        assert!(
            idle_txt.contains("Deploy to mac"),
            "expected interrupted task kept: {idle_txt:?}"
        );

        // Collapsed idle view: also no spinner glyph, shows paused task.
        app.todos_expanded = Some(false);
        let mut col_term = Terminal::new(TestBackend::new(72, 1)).unwrap();
        col_term
            .draw(|f| {
                let _ = render_todos(f, f.area(), &app);
            })
            .unwrap();
        let col_txt: String = col_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            !spinners.iter().any(|ch| col_txt.contains(*ch)),
            "collapsed view must not render spinner when paused: {col_txt:?}"
        );
        assert!(
            col_txt.contains("⏸") && col_txt.contains("Deploy to mac"),
            "bad collapsed paused view: {col_txt:?}"
        );

        // Starting a new unrelated turn must NOT falsely resume spinning the paused item.
        app.is_running = true;
        app.todos_expanded = Some(true);
        assert!(!app.has_active_running_todo());
        let mut next_turn_term = Terminal::new(TestBackend::new(72, h)).unwrap();
        next_turn_term
            .draw(|f| {
                let _ = render_todos(f, f.area(), &app);
            })
            .unwrap();
        let next_txt: String = next_turn_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            !spinners.iter().any(|ch| next_txt.contains(*ch)),
            "paused item must stay paused on new turn until model updates it: {next_txt:?}"
        );
    }

    #[test]
    fn waiting_on_background_task_checklist_shows_hourglass_and_clears_completed_on_new_turn() {
        let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
        app.is_running = false;
        app.pending_background_tasks = 1;
        app.todos = vec![
            crate::state::app::TodoItem {
                text: "Open clean pane".into(),
                status: "completed".into(),
            },
            crate::state::app::TodoItem {
                text: "Test Santa image".into(),
                status: "paused".into(),
            },
            crate::state::app::TodoItem {
                text: "Test koala audio".into(),
                status: "pending".into(),
            },
        ];

        // Expanded view renders hourglass instead of stalled pause icon when awaiting background work.
        let h = todos_height(&app, 28);
        let mut exp_term = Terminal::new(TestBackend::new(72, h)).unwrap();
        exp_term
            .draw(|f| {
                let _ = render_todos(f, f.area(), &app);
            })
            .unwrap();
        let exp_txt: String = exp_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            exp_txt.contains("⏳") && !exp_txt.contains("⏸"),
            "expected bg-wait hourglass: {exp_txt:?}"
        );

        // Collapsed view surfaces bg wait badge.
        app.todos_expanded = Some(false);
        let mut col_term = Terminal::new(TestBackend::new(72, 1)).unwrap();
        col_term
            .draw(|f| {
                let _ = render_todos(f, f.area(), &app);
            })
            .unwrap();
        let col_txt: String = col_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            col_txt.contains("⏳") && col_txt.contains("(bg)"),
            "bad collapsed bg-wait view: {col_txt:?}"
        );

        // Unfinished todos must NOT auto-clear on new turn; all-done todos MUST auto-clear.
        app.clear_completed_todos_if_all_done();
        assert_eq!(app.todos.len(), 3);
        for td in &mut app.todos {
            td.status = "completed".into();
        }
        app.clear_completed_todos_if_all_done();
        assert!(app.todos.is_empty());
        assert_eq!(app.todos_expanded, None);
    }

    #[test]
    fn status_bar_shows_truncated_thinking_and_expands_only_thinking_or_running_tool_details() {
        let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
        app.conn_status = "Running".into();
        app.is_running = true;
        app.activity = ActivityState::Thinking;
        app.turn_started_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(7));
        let mut turn = crate::state::app::TurnState::new("st-1".into(), "fix bug".into());
        turn.record_reasoning(
            "r1",
            "",
            Some("Line 1 analyzing layout\nLine 2 inspecting composer status bar"),
            "Line 2 inspecting composer status bar",
            false,
            Some(1),
        );
        turn.tools.push(ToolItemState {
            id: "done-1".into(),
            item_type: "dynamic_tool".into(),
            status: "completed".into(),
            label: "read_file foo.rs".into(),
            action_kind: "read".into(),
            file_path: Some("/repo/src/foo.rs".into()),
            command: None,
            exit_code: None,
            viewed_image_path: None,
            viewed_image_size: None,
            has_detail: false,
            detail_preview: None,
            expanded_input: None,
            expanded_output: None,
            expanded_diff: None,
            live_output: String::new(),
            live_running: false,
            truncated: false,
        });
        app.turns.push(turn);

        // Collapsed status bar shows truncated thinking and exposes ToggleStatusDrawer hit.
        let h_col = composer_height(&app, 84, 30);
        assert_eq!(h_col, 3);
        let mut term = Terminal::new(TestBackend::new(84, h_col)).unwrap();
        let mut hits = Vec::new();
        term.draw(|f| {
            hits = render_composer(f, f.area(), &mut app, 0).0;
        })
        .unwrap();
        let col_txt: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            col_txt.contains("Thinking"),
            "missing Thinking label: {col_txt:?}"
        );
        assert!(
            col_txt.contains("Line 2 inspecting composer status bar"),
            "missing live thinking preview in status bar: {col_txt:?}"
        );
        assert!(hits.iter().any(|hr| hr.hit == UiHit::ToggleStatusDrawer));

        // Expanding while thinking shows ONLY the thinking text (not completed tool calls).
        app.status_bar_expanded = true;
        let h_exp = composer_height(&app, 84, 30);
        assert!(
            h_exp > h_col,
            "expanded status drawer should increase composer height"
        );
        let mut term_exp = Terminal::new(TestBackend::new(84, h_exp)).unwrap();
        let mut drawer_rect = Rect::default();
        term_exp
            .draw(|f| {
                drawer_rect = render_composer(f, f.area(), &mut app, 0).2;
            })
            .unwrap();
        assert!(drawer_rect.height >= 2);
        let exp_txt: String = term_exp
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            exp_txt.contains("Line 1 analyzing layout"),
            "missing full thinking line 1: {exp_txt:?}"
        );
        assert!(
            exp_txt.contains("Line 2 inspecting composer status bar"),
            "missing full thinking line 2: {exp_txt:?}"
        );
        assert!(
            !exp_txt.contains("foo.rs"),
            "expanded thinking drawer must show ONLY thinking: {exp_txt:?}"
        );

        // Switching to a running command shows command + live output in status bar & drawer.
        app.activity = ActivityState::Running;
        app.turns[0].tools.push(ToolItemState {
            id: "cmd-1".into(),
            item_type: "command_execution".into(),
            status: "running".into(),
            label: "cargo test --lib".into(),
            action_kind: "command".into(),
            file_path: None,
            command: Some("cargo test --lib ui::composer".into()),
            exit_code: None,
            viewed_image_path: None,
            viewed_image_size: None,
            has_detail: true,
            detail_preview: None,
            expanded_input: None,
            expanded_output: None,
            expanded_diff: None,
            live_output: "running 4 tests\ntest status_bar ... ok".into(),
            live_running: true,
            truncated: false,
        });
        let h_cmd = composer_height(&app, 84, 30);
        let mut term_cmd = Terminal::new(TestBackend::new(84, h_cmd)).unwrap();
        term_cmd
            .draw(|f| {
                let _ = render_composer(f, f.area(), &mut app, 0);
            })
            .unwrap();
        let cmd_txt: String = term_cmd
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            cmd_txt.contains("Running"),
            "missing Running label: {cmd_txt:?}"
        );
        assert!(
            cmd_txt.contains("$ cargo test --lib ui::composer"),
            "missing command in drawer: {cmd_txt:?}"
        );
        assert!(
            cmd_txt.contains("test status_bar ... ok"),
            "missing live output in drawer: {cmd_txt:?}"
        );

        // Parallel running file edit updates bar with cwd-relative path and (+1) indicator.
        app.activity = ActivityState::Writing;
        app.turns[0].tools.push(ToolItemState {
            id: "edit-1".into(),
            item_type: "file_change".into(),
            status: "running".into(),
            label: "Edited /repo/src/ui/composer.rs".into(),
            action_kind: "edit".into(),
            file_path: Some("/repo/src/ui/composer.rs".into()),
            command: None,
            exit_code: None,
            viewed_image_path: None,
            viewed_image_size: None,
            has_detail: true,
            detail_preview: None,
            expanded_input: None,
            expanded_output: None,
            expanded_diff: Some("-old line\n+new line".into()),
            live_output: String::new(),
            live_running: false,
            truncated: false,
        });
        let h_edit = composer_height(&app, 84, 30);
        let mut term_edit = Terminal::new(TestBackend::new(84, h_edit)).unwrap();
        term_edit
            .draw(|f| {
                let _ = render_composer(f, f.area(), &mut app, 0);
            })
            .unwrap();
        let edit_txt: String = term_edit
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            edit_txt.contains("Editing"),
            "missing Editing label: {edit_txt:?}"
        );
        assert!(
            edit_txt.contains("src/ui/composer.rs"),
            "missing cwd-relative path: {edit_txt:?}"
        );
        assert!(
            edit_txt.contains("(+1)"),
            "missing parallel tool count: {edit_txt:?}"
        );
        assert!(
            edit_txt.contains("+new line"),
            "missing diff preview in drawer: {edit_txt:?}"
        );
        assert!(
            edit_txt.contains("+ Running cargo test"),
            "missing secondary running tool: {edit_txt:?}"
        );
    }

    #[test]
    fn composer_placeholder_switches_between_esc_returns_and_esc_stops_at_15s() {
        let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
        app.session_id = "s-1".into();
        app.turns.push(crate::state::app::TurnState::new(
            "t-1".into(),
            "hello".into(),
        ));
        app.is_running = true;
        let recent = std::time::Instant::now() - std::time::Duration::from_secs(3);
        app.turn_started_at = Some(recent);
        app.quick_return_turn = Some(("t-1".into(), recent));

        let h = composer_height(&app, 84, 24);
        let mut term_early = Terminal::new(TestBackend::new(84, h)).unwrap();
        term_early
            .draw(|f| {
                let _ = render_composer(f, f.area(), &mut app, 0);
            })
            .unwrap();
        let early_txt: String = term_early
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            early_txt.contains("Esc returns"),
            "expected 'Esc returns' under 15s: {early_txt:?}"
        );

        let stale = std::time::Instant::now()
            - std::time::Duration::from_secs(crate::state::app::QUICK_RETURN_WINDOW_SECS + 1);
        app.turn_started_at = Some(stale);
        app.quick_return_turn = Some(("t-1".into(), stale));
        let mut term_late = Terminal::new(TestBackend::new(84, h)).unwrap();
        term_late
            .draw(|f| {
                let _ = render_composer(f, f.area(), &mut app, 0);
            })
            .unwrap();
        let late_txt: String = term_late
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            late_txt.contains("Esc stops"),
            "expected 'Esc stops' at 15s+: {late_txt:?}"
        );
    }

    #[test]
    fn cold_and_reaped_sessions_render_unloaded_status_bar() {
        let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
        app.conn_status = "Cold".into();
        app.activity = ActivityState::Reaped;
        let h = composer_height(&app, 80, 30);
        let mut term = Terminal::new(TestBackend::new(80, h)).unwrap();
        term.draw(|f| {
            let _ = render_composer(f, f.area(), &mut app, 0);
        })
        .unwrap();
        let cold_screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            cold_screen.contains("○ Cold"),
            "expected ○ Cold in status bar: {cold_screen:?}"
        );
        assert!(
            !cold_screen.contains("● Idle"),
            "cold session must not show ● Idle: {cold_screen:?}"
        );

        app.conn_status = "Reaped".into();
        term.draw(|f| {
            let _ = render_composer(f, f.area(), &mut app, 0);
        })
        .unwrap();
        let reaped_screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            reaped_screen.contains("○ Reaped"),
            "expected ○ Reaped in status bar: {reaped_screen:?}"
        );
        assert!(
            !reaped_screen.contains("● Idle"),
            "reaped session must not show ● Idle: {reaped_screen:?}"
        );
    }
}
