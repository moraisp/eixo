//! The bar above the composer with background tasks and subagents, and their output panels.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::state::app::{
    ActivityState, AppState, BackgroundTaskItem, SubagentEntry, SubagentState,
};
use crate::state::settings::{clamp_bg_terminal_max_lines, clamp_max_visible_bg_tasks};
use crate::team::report::bare_command;
use crate::ui::composer::{activity_color, push_drawer_wrapped_spans};
use crate::ui::markdown::render_markdown_with_theme;
use crate::ui::overlays::{HitRegion, UiHit};
use crate::ui::text::{
    command_row, one_line, path_tail, plain_tool_label, sanitize_terminal_output,
    sanitize_terminal_text, truncate_display, wrap_hanging,
};

enum BgBarEntry {
    Subagent {
        sa: SubagentState,
        ended: Option<String>,
    },
    Task {
        task: BackgroundTaskItem,
        ended: Option<String>,
    },
}

fn collect_bg_bar_entries(app: &AppState) -> Vec<BgBarEntry> {
    let mut entries: Vec<BgBarEntry> = Vec::new();
    let mut seen_subagent_keys: std::collections::HashSet<String> =
        std::collections::HashSet::new();

    let open_sa_id = app.open_subagent_id.as_deref();
    for sa in &app.subagents {
        seen_subagent_keys.insert(sa.id.clone());
        if let Some(ref nt) = sa.native_task_id {
            seen_subagent_keys.insert(nt.clone());
        }
        if let Some(ref ct) = sa.child_thread_id {
            seen_subagent_keys.insert(ct.clone());
        }
        let is_open_ended = !sa.in_bar() && open_sa_id == Some(sa.id.as_str());
        if sa.in_bar() || is_open_ended {
            // An executor stays until it is closed.
            let ended = (!sa.is_active() && !sa.worker).then(|| sa.status.clone());
            entries.push(BgBarEntry::Subagent {
                sa: sa.clone(),
                ended,
            });
        }
    }

    for task in &app.background_tasks {
        if task.kind == "subagent" && seen_subagent_keys.contains(&task.task_id) {
            continue;
        }
        entries.push(BgBarEntry::Task {
            task: task.clone(),
            ended: None,
        });
    }

    if let Some((snap_task, Some(ended))) = app.active_open_bg_task() {
        entries.push(BgBarEntry::Task {
            task: snap_task.clone(),
            ended: Some(ended.to_string()),
        });
    }

    // There is not room for all of them. Executors that have nothing to do come last.
    entries.sort_by_key(
        |entry| matches!(entry, BgBarEntry::Subagent { sa, .. } if sa.worker && !sa.is_active()),
    );
    entries
}

fn is_redundant_subagent_ack(text: &str, has_report: bool) -> bool {
    if !has_report {
        return false;
    }
    let trimmed = text.trim();
    if trimmed.len() >= 160 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.contains("sent")
        || lower.contains("summary")
        || lower.contains("caller")
        || lower.contains("parent")
}

fn format_subagent_entry_verb_target(entry: &SubagentEntry) -> (&'static str, String) {
    let running = matches!(entry.status.as_str(), "running" | "pending");
    let short_fp = entry.file_path.as_deref().map(path_tail);
    let clean_title = one_line(plain_tool_label(&entry.title));
    let action_kind = entry
        .action_kind
        .as_deref()
        .unwrap_or(if entry.kind == "command" {
            "command"
        } else if entry.kind == "report" {
            "report"
        } else if entry.kind == "error" {
            "error"
        } else {
            "tool"
        });
    match action_kind {
        "read" => {
            let verb = if running { "Reading" } else { "Read" };
            (verb, short_fp.unwrap_or(clean_title))
        }
        "edit" => {
            let is_create = clean_title.starts_with("Created ");
            let verb = if is_create {
                if running {
                    "Creating"
                } else {
                    "Created"
                }
            } else if running {
                "Editing"
            } else {
                "Edited"
            };
            let target = short_fp.unwrap_or_else(|| {
                clean_title
                    .strip_prefix("Created ")
                    .or_else(|| clean_title.strip_prefix("Edited "))
                    .unwrap_or(&clean_title)
                    .to_string()
            });
            (verb, target)
        }
        "delete" => {
            let verb = if running { "Deleting" } else { "Deleted" };
            let target = short_fp.unwrap_or_else(|| {
                clean_title
                    .strip_prefix("Deleted ")
                    .unwrap_or(&clean_title)
                    .to_string()
            });
            (verb, target)
        }
        "search" => {
            let verb = if running { "Searching" } else { "Searched" };
            let target = clean_title
                .strip_prefix("Search ")
                .unwrap_or(&clean_title)
                .to_string();
            (verb, target)
        }
        "web" => {
            let verb = if running { "Fetching" } else { "Web" };
            let target = clean_title
                .strip_prefix("Web: ")
                .unwrap_or(&clean_title)
                .to_string();
            (verb, target)
        }
        "command" => {
            let verb = if running { "Running" } else { "Ran" };
            (verb, command_row(&entry.title))
        }
        "report" => {
            let verb = if running {
                "Sending report"
            } else {
                "Sent report"
            };
            (verb, String::new())
        }
        "error" => {
            let fallback = sanitize_terminal_text(
                entry
                    .text
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or(""),
            );
            let target = if clean_title.is_empty() {
                fallback
            } else {
                clean_title
            };
            ("Error", target)
        }
        _ => {
            if let Some(fp) = short_fp {
                if clean_title.is_empty() {
                    ("Tool", fp)
                } else {
                    ("Tool", format!("{clean_title} {fp}"))
                }
            } else {
                ("Tool", clean_title)
            }
        }
    }
}

fn push_drawer_line_with_rail(
    out: &mut Vec<Line<'static>>,
    rail_color: ratatui::style::Color,
    spans: Vec<Span<'static>>,
    body_w: usize,
) {
    let wrapped = wrap_hanging(spans, body_w);
    if wrapped.is_empty() {
        out.push(Line::from(Span::styled(
            "▎ ",
            Style::default().fg(rail_color),
        )));
    } else {
        for seg in wrapped {
            let mut row = Vec::with_capacity(seg.len() + 1);
            row.push(Span::styled("▎ ", Style::default().fg(rail_color)));
            row.extend(seg);
            out.push(Line::from(row));
        }
    }
}

fn build_subagent_viewer_lines(
    app: &AppState,
    sa: &SubagentState,
    width: u16,
) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let t = &app.theme;
    let body_w = (width as usize).saturating_sub(3).max(8);
    let accent = if sa.is_active() {
        t.magenta
    } else if sa.status == "failed" || sa.status == "cancelled" || sa.status == "interrupted" {
        t.red
    } else {
        t.green
    };

    if !sa.entries.is_empty() {
        // 1. Compact task prompt header (max 2 non-empty lines).
        let prompt_lines: Vec<String> = sanitize_terminal_text(&sa.prompt)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .take(2)
            .map(|l| truncate_display(l, body_w.saturating_sub(2).max(6)))
            .collect();
        for pl in prompt_lines {
            out.push(Line::from(vec![
                Span::styled("▎ ", Style::default().fg(accent)),
                Span::styled(
                    "› ",
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    pl,
                    Style::default()
                        .fg(t.fg_soft)
                        .add_modifier(Modifier::ITALIC),
                ),
            ]));
        }

        // 2. Main-chat-style chronological work tree.
        let work_items: Vec<&SubagentEntry> = sa
            .entries
            .iter()
            .filter(|e| e.kind != "assistant")
            .collect();
        let spinner = app.spinner_glyph();
        for (idx, entry) in work_items.iter().enumerate() {
            let is_last = idx + 1 == work_items.len();
            let branch = if is_last { "└─ " } else { "├─ " };
            let inner_rail = if is_last { "   " } else { "│  " };
            let running = matches!(entry.status.as_str(), "running" | "pending");
            let failed =
                matches!(entry.status.as_str(), "failed" | "interrupted") || entry.kind == "error";

            if entry.kind == "reasoning" {
                let thought = entry
                    .summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| entry.text.lines().map(str::trim).find(|l| !l.is_empty()))
                    .unwrap_or("");
                if thought.is_empty() {
                    continue;
                }
                let icon = if running { spinner } else { "◇" };
                let icon_style = if running {
                    Style::default().fg(t.magenta).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(t.muted)
                };
                let hdr = if running { "Thinking" } else { "Thought" };
                let hdr_style = if running {
                    Style::default()
                        .fg(t.magenta)
                        .add_modifier(Modifier::ITALIC)
                } else {
                    Style::default().fg(t.muted).add_modifier(Modifier::ITALIC)
                };
                let prefix_w = branch.width() + icon.width() + 1 + hdr.width() + 2;
                let max_t_w = body_w.saturating_sub(prefix_w).max(6);
                let shown = truncate_display(&one_line(thought), max_t_w);
                out.push(Line::from(vec![
                    Span::styled("▎ ", Style::default().fg(t.border)),
                    Span::styled(branch, Style::default().fg(t.border)),
                    Span::styled(format!("{icon} "), icon_style),
                    Span::styled(format!("{hdr}: "), hdr_style),
                    Span::styled(
                        shown,
                        Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
                    ),
                ]));
                continue;
            }

            let action_kind = entry
                .action_kind
                .as_deref()
                .unwrap_or(if entry.kind == "command" {
                    "command"
                } else if entry.kind == "report" {
                    "report"
                } else if entry.kind == "error" {
                    "error"
                } else {
                    "tool"
                });
            let icon = if running {
                spinner
            } else if failed {
                "✗"
            } else {
                "✓"
            };
            let icon_color = if running {
                activity_color(ActivityState::from_action_kind(action_kind), t)
            } else if failed {
                t.red
            } else {
                t.green
            };
            let (verb, target) = format_subagent_entry_verb_target(entry);
            let exit_suffix = entry
                .exit_code
                .filter(|&c| c != 0)
                .map(|c| format!(" (exit {c})"));
            let exit_w = exit_suffix
                .as_deref()
                .map(UnicodeWidthStr::width)
                .unwrap_or(0);
            let fixed_w = branch.width() + icon.width() + 1 + verb.width() + exit_w + 1;
            let max_target_w = body_w.saturating_sub(fixed_w).max(6);
            let shown_target = if target.is_empty() {
                String::new()
            } else {
                truncate_display(&target, max_target_w)
            };

            let mut spans = vec![
                Span::styled("▎ ", Style::default().fg(t.border)),
                Span::styled(branch, Style::default().fg(t.border)),
                Span::styled(
                    format!("{icon} "),
                    Style::default()
                        .fg(icon_color)
                        .add_modifier(if running || failed {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(
                    verb,
                    Style::default()
                        .fg(if running {
                            t.fg_bright
                        } else if failed {
                            t.red
                        } else {
                            t.fg_soft
                        })
                        .add_modifier(if running {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
            ];
            if !shown_target.is_empty() {
                spans.push(Span::raw(" "));
                spans.push(Span::styled(
                    shown_target,
                    Style::default().fg(if running { t.fg } else { t.muted }),
                ));
            }
            if let Some(sfx) = exit_suffix {
                spans.push(Span::styled(sfx, Style::default().fg(t.red)));
            }
            out.push(Line::from(spans));

            let show_output = entry.kind == "error"
                || failed
                || (entry.kind == "command" && running && action_kind == "command");
            if show_output && !entry.text.trim().is_empty() {
                let clean_out = sanitize_terminal_output(&entry.text);
                let out_lines: Vec<&str> = clean_out.lines().collect();
                let start = out_lines.len().saturating_sub(4);
                let out_w = body_w.saturating_sub(inner_rail.width() + 2).max(6);
                for ol in &out_lines[start..] {
                    let style = if failed {
                        Style::default().fg(t.red)
                    } else {
                        Style::default().fg(t.muted)
                    };
                    out.push(Line::from(vec![
                        Span::styled("▎ ", Style::default().fg(t.border)),
                        Span::styled(inner_rail, Style::default().fg(t.border)),
                        Span::raw("  "),
                        Span::styled(truncate_display(ol, out_w), style),
                    ]));
                }
            }
        }

        // 3. Markdown-rendered report / non-redundant assistant reply.
        let has_report = sa
            .entries
            .iter()
            .any(|e| e.kind == "report" && !e.text.trim().is_empty());
        let mut bodies: Vec<String> = Vec::new();
        let mut seen_bodies = std::collections::HashSet::new();
        for entry in &sa.entries {
            if entry.kind != "report" && entry.kind != "assistant" {
                continue;
            }
            let trimmed = entry.text.trim();
            if trimmed.is_empty() {
                continue;
            }
            if entry.kind == "assistant" && is_redundant_subagent_ack(trimmed, has_report) {
                continue;
            }
            if seen_bodies.insert(trimmed.to_string()) {
                bodies.push(trimmed.to_string());
            }
        }
        if bodies.is_empty() {
            if let Some(ref sum) = sa.summary {
                let trimmed = sum.trim();
                if !trimmed.is_empty() {
                    bodies.push(trimmed.to_string());
                }
            }
        }
        for body in bodies {
            if !out.is_empty() {
                out.push(Line::from(Span::styled(
                    "▎ ",
                    Style::default().fg(t.border),
                )));
            }
            let clean_md = sanitize_terminal_text(&body);
            let md_lines = render_markdown_with_theme(&clean_md, Some(body_w), t);
            for ml in md_lines {
                push_drawer_line_with_rail(&mut out, t.border, ml.spans, body_w);
            }
        }
    } else {
        let mem_txt = (!sa.transcript.trim().is_empty()).then(|| sa.transcript.clone());
        let file_txt = sa
            .log_path
            .as_deref()
            .and_then(|p| read_bg_log_tail(p, 64 * 1024));
        let raw = match (mem_txt, file_txt) {
            (Some(m), Some(f)) => Some(if f.len() >= m.len() { f } else { m }),
            (Some(m), None) => Some(m),
            (None, Some(f)) => Some(f),
            (None, None) => None,
        };

        if let Some(raw_text) = raw {
            let clean = sanitize_terminal_output(&raw_text);
            let all_lines: Vec<&str> = clean.lines().collect();
            let tail_start = all_lines.len().saturating_sub(400);
            for line in &all_lines[tail_start..] {
                let trimmed = line.trim_start();
                if trimmed.starts_with("=== Subagent:") || trimmed.starts_with("● ") {
                    push_drawer_wrapped_spans(
                        &mut out,
                        accent,
                        vec![Span::styled(
                            (*line).to_string(),
                            Style::default()
                                .fg(t.fg_bright)
                                .add_modifier(Modifier::BOLD),
                        )],
                        body_w,
                    );
                } else if trimmed.starts_with("> ") || trimmed.starts_with("› ") {
                    push_drawer_wrapped_spans(
                        &mut out,
                        accent,
                        vec![Span::styled(
                            (*line).to_string(),
                            Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
                        )],
                        body_w,
                    );
                } else if trimmed.starts_with("├─ ") || trimmed.starts_with("└─ ") {
                    let style = if trimmed.contains("✗ ") {
                        Style::default().fg(t.red).add_modifier(Modifier::BOLD)
                    } else if trimmed.contains("⠋ ") {
                        Style::default().fg(t.cyan).add_modifier(Modifier::BOLD)
                    } else if trimmed.contains("◇ ") {
                        Style::default().fg(t.muted).add_modifier(Modifier::ITALIC)
                    } else if trimmed.contains("✓ ") {
                        Style::default().fg(t.green)
                    } else {
                        Style::default().fg(t.fg_soft)
                    };
                    push_drawer_wrapped_spans(
                        &mut out,
                        t.border,
                        vec![Span::styled((*line).to_string(), style)],
                        body_w,
                    );
                } else if trimmed.starts_with("◇ ") {
                    push_drawer_wrapped_spans(
                        &mut out,
                        t.magenta,
                        vec![Span::styled(
                            (*line).to_string(),
                            Style::default()
                                .fg(t.fg_soft)
                                .add_modifier(Modifier::ITALIC),
                        )],
                        body_w,
                    );
                } else if trimmed.starts_with("⠋ ") {
                    push_drawer_wrapped_spans(
                        &mut out,
                        t.cyan,
                        vec![Span::styled(
                            (*line).to_string(),
                            Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
                        )],
                        body_w,
                    );
                } else if trimmed.starts_with("✗ ") {
                    push_drawer_wrapped_spans(
                        &mut out,
                        t.red,
                        vec![Span::styled(
                            (*line).to_string(),
                            Style::default().fg(t.red).add_modifier(Modifier::BOLD),
                        )],
                        body_w,
                    );
                } else if trimmed.starts_with("✓ ") {
                    push_drawer_wrapped_spans(
                        &mut out,
                        t.green,
                        vec![Span::styled(
                            (*line).to_string(),
                            Style::default().fg(t.green),
                        )],
                        body_w,
                    );
                } else {
                    push_drawer_wrapped_spans(
                        &mut out,
                        t.border,
                        vec![Span::styled(
                            (*line).to_string(),
                            Style::default().fg(t.fg_soft),
                        )],
                        body_w,
                    );
                }
            }
        } else {
            if !sa.prompt.trim().is_empty() {
                for pl in sanitize_terminal_text(&sa.prompt).lines().take(6) {
                    push_drawer_wrapped_spans(
                        &mut out,
                        t.border,
                        vec![Span::styled(
                            format!("› {pl}"),
                            Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
                        )],
                        body_w,
                    );
                }
            }
            if let Some(ref sum) = sa.summary {
                if !sum.trim().is_empty() {
                    let clean_md = sanitize_terminal_text(sum);
                    for ml in render_markdown_with_theme(&clean_md, Some(body_w), t) {
                        push_drawer_line_with_rail(&mut out, t.border, ml.spans, body_w);
                    }
                }
            }
        }
    }

    if out.is_empty() {
        let placeholder = if sa.is_active() {
            "subagent starting…"
        } else {
            "(no subagent output captured)"
        };
        push_drawer_wrapped_spans(
            &mut out,
            t.border,
            vec![Span::styled(
                placeholder,
                Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
            )],
            body_w,
        );
    }

    out
}

pub fn bg_tasks_bar_height(app: &AppState, width: u16, total_height: u16) -> u16 {
    if total_height < 10 || width < 8 {
        return 0;
    }
    let entries = collect_bg_bar_entries(app);
    if entries.is_empty() {
        return 0;
    }
    let cfg_cap = clamp_max_visible_bg_tasks(app.settings.max_visible_bg_tasks);
    let vp_cap = ((total_height as usize) / 5).clamp(1, 12);
    let header_rows = entries.len().min(cfg_cap).min(vp_cap);

    let body_rows = if total_height >= 12 {
        let max_body = clamp_bg_terminal_max_lines(app.settings.bg_terminal_max_lines);
        let vp_max_body = ((total_height as usize) / 3).clamp(3, 30);
        if let Some(sa) = app.active_open_subagent() {
            let lines = build_subagent_viewer_lines(app, sa, width);
            lines.len().max(2).min(max_body).min(vp_max_body)
        } else if let Some((task, ended)) = app.active_open_bg_task() {
            let lines = build_bg_terminal_lines(app, task, ended, width);
            lines.len().max(2).min(max_body).min(vp_max_body)
        } else {
            0
        }
    } else {
        0
    };
    let max_total = (total_height as usize).saturating_sub(9).max(1);
    (header_rows + body_rows).min(max_total) as u16
}

fn read_bg_log_tail(path: &str, max_bytes: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len() as usize;
    if len == 0 {
        return None;
    }
    let to_read = len.min(max_bytes);
    if len > to_read {
        let _ = f.seek(SeekFrom::End(-(to_read as i64)));
    }
    let mut buf = Vec::with_capacity(to_read);
    f.take(to_read as u64).read_to_end(&mut buf).ok()?;
    let s = String::from_utf8_lossy(&buf).into_owned();
    if len > to_read {
        if let Some(pos) = s.find('\n') {
            return Some(s[pos + 1..].to_string());
        }
    }
    Some(s)
}

fn build_bg_terminal_lines(
    app: &AppState,
    task: &BackgroundTaskItem,
    ended_status: Option<&str>,
    width: u16,
) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let t = &app.theme;
    let body_w = (width as usize).saturating_sub(3).max(8);
    let rail_color = match ended_status {
        Some("terminated") => t.red,
        Some(_) => t.green,
        None => t.cyan,
    };

    if let Some(ref cmd) = task.command {
        let clean_cmd = sanitize_terminal_text(&bare_command(cmd));
        for (i, cl) in clean_cmd.lines().take(6).enumerate() {
            let prefix = if i == 0 { "$ " } else { "  " };
            push_drawer_wrapped_spans(
                &mut out,
                rail_color,
                vec![
                    Span::styled(
                        prefix,
                        Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        cl.to_string(),
                        Style::default()
                            .fg(t.fg_bright)
                            .add_modifier(Modifier::BOLD),
                    ),
                ],
                body_w,
            );
        }
    }

    let mem_output = app.bg_task_output_text(task);
    let file_output = task
        .log_path
        .as_deref()
        .and_then(|p| read_bg_log_tail(p, 64 * 1024));
    let raw_output = match (mem_output, file_output) {
        (Some(m), Some(f)) => {
            if f.len() >= m.len() {
                Some(f)
            } else {
                Some(m)
            }
        }
        (Some(m), None) => Some(m),
        (None, Some(f)) => Some(f),
        (None, None) => None,
    };

    if let Some(raw) = raw_output {
        let clean = sanitize_terminal_output(&raw);
        let mut all_lines: Vec<&str> = clean.lines().collect();
        // Avoid duplicating the `$ <cmd>` header if the log file already starts with it.
        if let Some(ref cmd) = task.command {
            let first_cmd = sanitize_terminal_text(&bare_command(cmd))
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if !first_cmd.is_empty()
                && all_lines
                    .first()
                    .is_some_and(|l| l.trim() == format!("$ {first_cmd}"))
            {
                all_lines.remove(0);
            }
        }
        let tail_start = all_lines.len().saturating_sub(400);
        for ol in &all_lines[tail_start..] {
            push_drawer_wrapped_spans(
                &mut out,
                t.border,
                vec![Span::styled(
                    (*ol).to_string(),
                    Style::default().fg(t.fg_soft),
                )],
                body_w,
            );
        }
    }

    if out.is_empty() || (out.len() == 1 && task.command.is_some()) {
        let placeholder = if ended_status.is_some() {
            "(no output captured)"
        } else {
            "waiting for output…"
        };
        push_drawer_wrapped_spans(
            &mut out,
            t.border,
            vec![Span::styled(
                placeholder,
                Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
            )],
            body_w,
        );
    }

    out
}

fn bg_task_elapsed_label(started_at_ms: u64) -> Option<String> {
    if started_at_ms == 0 {
        return None;
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    let dur = std::time::Duration::from_millis(now_ms.saturating_sub(started_at_ms));
    Some(AppState::format_elapsed_clock(dur))
}

pub fn render_bg_task_rows(
    frame: &mut Frame,
    area: Rect,
    app: &mut AppState,
) -> (Vec<HitRegion>, Rect) {
    let mut hits = Vec::new();
    let mut bg_terminal_rect = Rect::default();
    if area.height == 0 || area.width == 0 {
        app.bg_terminal_total_lines = 0;
        app.bg_terminal_viewport_height = 0;
        return (hits, bg_terminal_rect);
    }

    let all_entries = collect_bg_bar_entries(app);
    if all_entries.is_empty() {
        app.bg_terminal_total_lines = 0;
        app.bg_terminal_viewport_height = 0;
        return (hits, bg_terminal_rect);
    }

    let cfg_cap = clamp_max_visible_bg_tasks(app.settings.max_visible_bg_tasks);
    let visible_headers = all_entries.len().min(cfg_cap).min(area.height as usize);
    let overflow = all_entries.len().saturating_sub(visible_headers);
    let body_budget = (area.height as usize).saturating_sub(visible_headers);

    // Precompute expanded viewer lines & scroll state for whichever subagent or background task is open.
    enum OpenKey {
        Subagent(String),
        Task(String),
    }
    let mut expanded_state: Option<(OpenKey, Vec<Line<'static>>, u16, u16, Option<String>, bool)> =
        None;
    if body_budget > 0 {
        let open_build = if let Some(sa) = app.active_open_subagent().cloned() {
            let lines = build_subagent_viewer_lines(app, &sa, area.width);
            Some((OpenKey::Subagent(sa.id), lines))
        } else if let Some((task, ended)) = app.active_open_bg_task() {
            let task_c = task.clone();
            let ended_c = ended.map(str::to_string);
            let lines = build_bg_terminal_lines(app, &task_c, ended_c.as_deref(), area.width);
            Some((OpenKey::Task(task_c.task_id), lines))
        } else {
            None
        };
        if let Some((key, lines)) = open_build {
            let total = lines.len().min(u16::MAX as usize) as u16;
            let body_h = lines.len().max(2).min(body_budget) as u16;
            if !app.bg_terminal_follow_tail && app.bg_terminal_total_lines > 0 {
                // It counts from the bottom, where the new lines are.
                let new_lines = total.saturating_sub(app.bg_terminal_total_lines);
                app.bg_terminal_scroll = app.bg_terminal_scroll.saturating_add(new_lines);
            }
            app.bg_terminal_total_lines = total;
            app.bg_terminal_viewport_height = body_h;
            let max_scroll = total.saturating_sub(body_h);
            if app.bg_terminal_follow_tail {
                app.bg_terminal_scroll = 0;
            } else if app.bg_terminal_scroll > max_scroll {
                app.bg_terminal_scroll = max_scroll;
            }
            let scroll_y = max_scroll.saturating_sub(app.bg_terminal_scroll);
            let range_txt = if max_scroll > 0 && area.width >= 48 {
                let start_ln = scroll_y as usize + 1;
                let end_ln = (scroll_y as usize + body_h as usize).min(total as usize);
                Some(format!("[{start_ln}–{end_ln}/{total}]"))
            } else {
                None
            };
            let show_tail = max_scroll > 0 && !app.bg_terminal_follow_tail;
            expanded_state = Some((key, lines, body_h, scroll_y, range_txt, show_tail));
        }
    }
    if expanded_state.is_none() {
        app.bg_terminal_total_lines = 0;
        app.bg_terminal_viewport_height = 0;
    }

    let t = &app.theme;
    let total_w = area.width as usize;
    let spinner = app.spinner_glyph().to_string();

    let mut cur_y = area.y;
    let area_bottom = area.y.saturating_add(area.height);

    let mut visible_entries: Vec<BgBarEntry> = all_entries.into_iter().collect();
    if visible_headers > 0 && visible_entries.len() > visible_headers {
        let open_idx = expanded_state.as_ref().and_then(|(k, ..)| {
            visible_entries.iter().position(|e| match (k, e) {
                (OpenKey::Subagent(oid), BgBarEntry::Subagent { sa, .. }) => &sa.id == oid,
                (OpenKey::Task(oid), BgBarEntry::Task { task, .. }) => &task.task_id == oid,
                _ => false,
            })
        });
        if let Some(idx) = open_idx {
            if idx >= visible_headers {
                visible_entries.swap(visible_headers - 1, idx);
            }
        }
    }
    visible_entries.truncate(visible_headers);

    for (idx, entry) in visible_entries.into_iter().enumerate() {
        if cur_y >= area_bottom {
            break;
        }
        let show_overflow = overflow > 0 && idx + 1 == visible_headers;
        let row_rect = Rect {
            x: area.x,
            y: cur_y,
            width: area.width,
            height: 1,
        };

        let (
            is_open,
            pane_open,
            accent,
            kind_tag,
            ended_st,
            live_glyph,
            display_label,
            started_at_ms,
            row_hit,
            action_hit,
        ) = match entry {
            BgBarEntry::Subagent { sa, ended } => {
                let is_open = expanded_state
                    .as_ref()
                    .is_some_and(|(k, ..)| matches!(k, OpenKey::Subagent(id) if id == &sa.id));
                let pane_open =
                    !is_open && ended.is_none() && app.open_subagent_panes.contains(&sa.id);
                let is_blocked_waiting = ended.is_none()
                    && sa.status == "waiting"
                    && sa
                        .activity
                        .as_deref()
                        .is_some_and(|a| a.to_ascii_lowercase().contains("blocked"));
                let is_blocked_waiting = is_blocked_waiting || sa.status == "blocked";
                let is_idle_waiting = ended.is_none()
                    && !is_blocked_waiting
                    && (sa.status == "waiting" || (sa.worker && sa.status == "idle"));
                let accent = match ended.as_deref() {
                    None if sa.worker && sa.status == "failed" => t.red,
                    None if sa.worker && sa.status == "pending" => t.muted,
                    Some("failed" | "cancelled" | "interrupted") => t.red,
                    Some(_) => t.green,
                    None if is_blocked_waiting => t.yellow,
                    None if is_idle_waiting => t.green,
                    None => t.magenta,
                };
                let live_glyph = if is_blocked_waiting {
                    Some("◐")
                } else if is_idle_waiting {
                    Some("●")
                } else if sa.worker && sa.status == "failed" {
                    Some("✗")
                } else if sa.worker && sa.status == "pending" {
                    Some("○")
                } else {
                    None
                };
                let mut lbl = one_line(&sa.title);
                if let Some(ref act) = sa.activity {
                    let clean_act = one_line(act);
                    if !clean_act.is_empty() && clean_act != lbl {
                        lbl = format!("{lbl} · {clean_act}");
                    }
                } else if ended.is_some() && sa.step_count > 0 {
                    lbl = format!(
                        "{lbl} ({} step{})",
                        sa.step_count,
                        if sa.step_count == 1 { "" } else { "s" }
                    );
                }
                let row_hit = if ended.is_some() {
                    UiHit::CloseBgTerminal
                } else {
                    UiHit::OpenSubagent(sa.id.clone())
                };
                let action_hit = if ended.is_some() {
                    UiHit::CloseBgTerminal
                } else {
                    UiHit::KillSubagent(sa.id.clone())
                };
                let started_at_ms = if sa.worker && !sa.is_active() {
                    0
                } else {
                    sa.started_at_ms
                };
                (
                    is_open,
                    pane_open,
                    accent,
                    if sa.worker { "exec" } else { "agent" },
                    ended,
                    live_glyph,
                    lbl,
                    started_at_ms,
                    row_hit,
                    action_hit,
                )
            }
            BgBarEntry::Task { task, ended } => {
                let is_open = expanded_state
                    .as_ref()
                    .is_some_and(|(k, ..)| matches!(k, OpenKey::Task(id) if id == &task.task_id));
                let accent = match ended.as_deref() {
                    Some("terminated") => t.red,
                    Some(_) => t.green,
                    None => {
                        if task.needs_user_action {
                            t.yellow
                        } else {
                            t.cyan
                        }
                    }
                };
                let kind_tag = match task.kind.as_str() {
                    "subagent" => "agent",
                    "monitor" => "mon",
                    _ => "bg",
                };
                let row_hit = if ended.is_some() {
                    UiHit::CloseBgTerminal
                } else {
                    UiHit::OpenBackgroundTask(task.task_id.clone())
                };
                let action_hit = if ended.is_some() {
                    UiHit::CloseBgTerminal
                } else {
                    UiHit::KillBackgroundTask(task.task_id.clone())
                };
                (
                    is_open,
                    false,
                    accent,
                    kind_tag,
                    ended,
                    None,
                    command_row(&task.label),
                    task.started_at_ms,
                    row_hit,
                    action_hit,
                )
            }
        };

        let is_highlighted = is_open || pane_open;
        let row_bg = if is_highlighted {
            t.surface_alt
        } else {
            t.surface
        };
        hits.push(HitRegion {
            area: row_rect,
            hit: row_hit,
        });

        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut left_w = 0usize;

        if is_open {
            let lead_rail = "▎ ";
            let lead_chev = "▾ ";
            left_w += lead_rail.width() + lead_chev.width();
            spans.push(Span::styled(
                lead_rail,
                Style::default()
                    .fg(accent)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                lead_chev,
                Style::default().fg(accent).bg(row_bg),
            ));
        } else if pane_open {
            let lead_rail = "▎";
            let lead_chev = "▸ ";
            left_w += lead_rail.width() + lead_chev.width();
            spans.push(Span::styled(
                lead_rail,
                Style::default()
                    .fg(accent)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                lead_chev,
                Style::default().fg(accent).bg(row_bg),
            ));
        } else {
            let lead = " ▸ ";
            left_w += lead.width();
            spans.push(Span::styled(lead, Style::default().fg(t.muted).bg(row_bg)));
        }

        let head = match ended_st.as_deref() {
            Some("terminated" | "failed" | "cancelled" | "interrupted") => format!("✗ {kind_tag}"),
            Some(_) => format!("✓ {kind_tag}"),
            None => match live_glyph {
                Some(g) => format!("{g} {kind_tag}"),
                None => format!("{spinner} {kind_tag}"),
            },
        };
        left_w += head.width();
        spans.push(Span::styled(
            head,
            Style::default()
                .fg(accent)
                .bg(row_bg)
                .add_modifier(Modifier::BOLD),
        ));

        let range_txt = if is_open {
            expanded_state.as_ref().and_then(|s| s.4.clone())
        } else {
            None
        };
        let show_tail = is_open && expanded_state.as_ref().is_some_and(|s| s.5);
        let tail_lbl = "[↓]";
        let action_lbl = if ended_st.is_some() { "[×]" } else { "[x]" };
        let action_w = action_lbl.width();
        let elapsed_txt = if ended_st.is_none() && total_w >= 44 {
            bg_task_elapsed_label(started_at_ms).map(|e| format!(" {e} "))
        } else {
            None
        };
        let overflow_txt = if show_overflow {
            Some(format!(" (+{overflow})"))
        } else {
            None
        };

        let mut right_w = action_w + 2;
        if let Some(ref e) = elapsed_txt {
            right_w += e.width();
        }
        if show_tail {
            right_w += tail_lbl.width() + 1;
        }
        if let Some(ref r) = range_txt {
            right_w += r.width() + 1;
        }
        let overflow_w = overflow_txt.as_ref().map(|s| s.width()).unwrap_or(0);

        let avail_label = total_w.saturating_sub(left_w + right_w + overflow_w + 3);
        if avail_label >= 4 {
            let shown = truncate_display(&display_label, avail_label);
            let seg = format!(" · {shown}");
            left_w += seg.width();
            spans.push(Span::styled(
                seg,
                Style::default()
                    .fg(if is_highlighted { t.fg_bright } else { t.fg })
                    .bg(row_bg),
            ));
        }
        if let Some(ref ov) = overflow_txt {
            if left_w + ov.width() + right_w <= total_w {
                left_w += ov.width();
                spans.push(Span::styled(
                    ov.clone(),
                    Style::default().fg(t.muted).bg(row_bg),
                ));
            }
        }

        let gap = total_w.saturating_sub(left_w + right_w);
        if gap > 0 {
            spans.push(Span::styled(" ".repeat(gap), Style::default().bg(row_bg)));
            left_w += gap;
        }

        if let Some(ref r) = range_txt {
            if left_w + r.width() + 1 + action_w < total_w {
                spans.push(Span::styled(
                    format!(" {r}"),
                    Style::default().fg(t.muted).bg(row_bg),
                ));
                left_w += r.width() + 1;
            }
        }
        if show_tail && left_w + tail_lbl.width() + 1 + action_w < total_w {
            spans.push(Span::styled(" ", Style::default().bg(row_bg)));
            let tx = area.x.saturating_add((left_w + 1) as u16);
            spans.push(Span::styled(
                tail_lbl,
                Style::default()
                    .fg(t.cyan)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ));
            hits.push(HitRegion {
                area: Rect {
                    x: tx,
                    y: cur_y,
                    width: tail_lbl.width() as u16,
                    height: 1,
                },
                hit: UiHit::ScrollBgTerminalTail,
            });
            left_w += tail_lbl.width() + 1;
        }
        if let Some(ref e) = elapsed_txt {
            if left_w + e.width() + action_w + 2 <= total_w {
                spans.push(Span::styled(
                    e.clone(),
                    Style::default().fg(t.muted).bg(row_bg),
                ));
                left_w += e.width();
            }
        }
        if left_w + action_w < total_w {
            spans.push(Span::styled(" ", Style::default().bg(row_bg)));
            let ax = area.x.saturating_add((left_w + 1) as u16);
            let act_style = if ended_st.is_some() {
                Style::default().fg(t.muted).bg(row_bg)
            } else {
                Style::default()
                    .fg(t.red)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD)
            };
            spans.push(Span::styled(action_lbl, act_style));
            let trailing = total_w.saturating_sub(left_w + 1 + action_w);
            if trailing > 0 {
                spans.push(Span::styled(
                    " ".repeat(trailing),
                    Style::default().bg(row_bg),
                ));
            }
            hits.push(HitRegion {
                area: Rect {
                    x: ax,
                    y: cur_y,
                    width: (action_w as u16)
                        .min(area.x.saturating_add(area.width).saturating_sub(ax)),
                    height: 1,
                },
                hit: action_hit,
            });
        }

        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(row_bg)),
            row_rect,
        );
        cur_y = cur_y.saturating_add(1);

        if is_open {
            if let Some((_, lines, body_h, scroll_y, _, _)) = expanded_state.take() {
                let avail_h = area_bottom.saturating_sub(cur_y);
                let draw_h = body_h.min(avail_h);
                if draw_h > 0 {
                    let body_rect = Rect {
                        x: area.x,
                        y: cur_y,
                        width: area.width,
                        height: draw_h,
                    };
                    frame.render_widget(
                        Paragraph::new(lines)
                            .scroll((scroll_y, 0))
                            .style(Style::default().bg(t.surface)),
                        body_rect,
                    );
                    bg_terminal_rect = body_rect;
                    cur_y = cur_y.saturating_add(draw_h);
                }
            }
        }
    }

    (hits, bg_terminal_rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn bg_task_rows_and_bottom_terminal_render_and_expose_hits_wide_and_narrow() {
        let mut app = AppState::new("/repo".into(), "claudeAgent".into(), "claude".into());
        app.session_id = "s-bg".into();
        app.background_tasks = vec![
            BackgroundTaskItem {
                task_id: "bg-1".into(),
                kind: "command".into(),
                item_id: Some("item-1".into()),
                native_item_id: None,
                command: Some("npm run dev".into()),
                description: None,
                label: "npm run dev".into(),
                awaited: false,
                needs_user_action: false,
                started_at_ms: 0,
                log_path: None,
            },
            BackgroundTaskItem {
                task_id: "bg-2".into(),
                kind: "monitor".into(),
                item_id: Some("item-2".into()),
                native_item_id: None,
                command: Some("cargo watch -x test".into()),
                description: Some("Watch tests".into()),
                label: "Watch tests".into(),
                awaited: true,
                needs_user_action: false,
                started_at_ms: 0,
                log_path: None,
            },
        ];
        app.bg_task_outputs.insert(
            "item-1".into(),
            crate::state::app::BgTaskOutputBuffer {
                output: (1..=30)
                    .map(|i| format!("line {i}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                running: true,
                truncated: false,
            },
        );
        app.open_bg_terminal("bg-1".into());
        app.bg_terminal_follow_tail = false;
        app.bg_terminal_scroll = 5;

        for (w, h) in [(160u16, 50u16), (40u16, 24u16)] {
            let mut kitty = crate::ui::kitty_media::KittyMediaManager::new(false);
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut areas_out = None;
            term.draw(|f| {
                areas_out = Some(crate::ui::layout::render_app(f, &mut app, &mut kitty));
            })
            .unwrap();
            let areas = areas_out.expect("layout areas");
            assert!(
                areas.bg_terminal.height >= 2,
                "bg terminal should expand open at {w}x{h}"
            );
            assert!(
                areas.bg_terminal.y + areas.bg_terminal.height <= areas.composer.y,
                "bg terminal must expand upward ABOVE composer at {w}x{h}"
            );
            // Must have Open and Kill hits for both tasks
            let open_hits: Vec<_> = areas
                .ui_hits
                .iter()
                .filter(|hr| matches!(hr.hit, UiHit::OpenBackgroundTask(_)))
                .collect();
            let kill_hits: Vec<_> = areas
                .ui_hits
                .iter()
                .filter(|hr| matches!(hr.hit, UiHit::KillBackgroundTask(_)))
                .collect();
            assert_eq!(
                open_hits.len(),
                2,
                "expected 2 bg task open hits at {w}x{h}"
            );
            assert!(kill_hits.len() >= 2, "expected kill [x] hits at {w}x{h}");
            assert!(
                areas
                    .ui_hits
                    .iter()
                    .any(|hr| hr.hit == UiHit::ScrollBgTerminalTail),
                "expected ScrollBgTerminalTail hit when scrolled up at {w}x{h}"
            );
            // Verify reverse hit-testing gives Kill priority over Open on the [x] column
            let row0_kill = kill_hits
                .iter()
                .find(|hr| hr.hit == UiHit::KillBackgroundTask("bg-1".into()))
                .expect("bg-1 kill hit");
            let resolved = areas
                .ui_hits
                .iter()
                .rev()
                .find(|hr| hr.contains(row0_kill.area.x, row0_kill.area.y))
                .map(|hr| hr.hit.clone());
            assert_eq!(resolved, Some(UiHit::KillBackgroundTask("bg-1".into())));

            let screen: String = term
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(
                screen.contains("[x]"),
                "expected [x] kill button at {w}x{h}"
            );
            assert!(
                screen.contains("npm run dev"),
                "expected task label at {w}x{h}"
            );
        }
    }

    #[test]
    fn subagent_row_deduplicates_bg_entry_and_expands_readonly_viewer_upward() {
        let mut app = AppState::new("/repo".into(), "claudeAgent".into(), "claude".into());
        app.session_id = "s-sa".into();
        app.subagents = vec![SubagentState {
            id: "sa-1".into(),
            child_thread_id: Some("thread:child-1".into()),
            native_task_id: Some("native-sa-1".into()),
            title: "Codebase Researcher".into(),
            prompt: "Inspect subagent events".into(),
            model: Some("claude-sonnet".into()),
            status: "running".into(),
            summary: None,
            activity: Some("Reading src/tui.rs".into()),
            step_count: 3,
            started_at: None,
            started_at_ms: 0,
            log_path: None,
            external: false,
            command: None,
            entries: Vec::new(),
            transcript: "=== Subagent: Codebase Researcher (claude-sonnet) [running] ===\n> Inspect subagent events\n\n◇ Looking at bridge\n⠋ $ cargo test\n  running 98 tests\n".into(),
            osc_app: None,
            worker: false,
        }];
        // Matching subagent entry in background_tasks must be deduplicated (no double row)
        app.background_tasks = vec![BackgroundTaskItem {
            task_id: "native-sa-1".into(),
            kind: "subagent".into(),
            item_id: None,
            native_item_id: None,
            command: None,
            description: Some("Codebase Researcher".into()),
            label: "Codebase Researcher".into(),
            awaited: true,
            needs_user_action: false,
            started_at_ms: 0,
            log_path: None,
        }];
        app.open_subagent_viewer("sa-1".into());

        for (w, h) in [(160u16, 50u16), (40u16, 24u16)] {
            let mut kitty = crate::ui::kitty_media::KittyMediaManager::new(false);
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut areas_out = None;
            term.draw(|f| {
                areas_out = Some(crate::ui::layout::render_app(f, &mut app, &mut kitty));
            })
            .unwrap();
            let areas = areas_out.expect("layout areas");
            assert!(
                areas.bg_terminal.height >= 2,
                "subagent viewer should expand at {w}x{h}"
            );
            assert!(
                areas.bg_terminal.y + areas.bg_terminal.height <= areas.composer.y,
                "subagent viewer must expand upward above composer at {w}x{h}"
            );
            let sa_open_hits: Vec<_> = areas
                .ui_hits
                .iter()
                .filter(|hr| matches!(hr.hit, UiHit::OpenSubagent(_)))
                .collect();
            let bg_open_hits: Vec<_> = areas
                .ui_hits
                .iter()
                .filter(|hr| matches!(hr.hit, UiHit::OpenBackgroundTask(_)))
                .collect();
            assert_eq!(sa_open_hits.len(), 1, "expected 1 subagent row at {w}x{h}");
            assert_eq!(
                bg_open_hits.len(),
                0,
                "duplicate bg subagent entry should be deduplicated at {w}x{h}"
            );
            let kill_hit = areas
                .ui_hits
                .iter()
                .find(|hr| hr.hit == UiHit::KillSubagent("sa-1".into()))
                .expect("expected KillSubagent hit");
            let resolved = areas
                .ui_hits
                .iter()
                .rev()
                .find(|hr| hr.contains(kill_hit.area.x, kill_hit.area.y))
                .map(|hr| hr.hit.clone());
            assert_eq!(resolved, Some(UiHit::KillSubagent("sa-1".into())));

            let screen: String = term
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(
                screen.contains("Codebase Researcher"),
                "missing subagent title at {w}x{h}"
            );
            assert!(
                screen.contains("cargo test"),
                "missing subagent transcript content at {w}x{h}"
            );
        }
    }

    #[test]
    fn subagent_bar_marks_open_side_pane_subtly_with_rail_and_surface() {
        let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
        app.subagents = vec![
            SubagentState {
                id: "w-open".into(),
                child_thread_id: None,
                native_task_id: None,
                title: "Opened Worker".into(),
                prompt: "Work".into(),
                model: None,
                status: "idle".into(),
                summary: None,
                activity: None,
                step_count: 1,
                started_at: None,
                started_at_ms: 0,
                log_path: None,
                external: false,
                command: None,
                entries: Vec::new(),
                transcript: String::new(),
                osc_app: None,
                worker: true,
            },
            SubagentState {
                id: "w-closed".into(),
                child_thread_id: None,
                native_task_id: None,
                title: "Parked Worker".into(),
                prompt: "Work".into(),
                model: None,
                status: "idle".into(),
                summary: None,
                activity: None,
                step_count: 1,
                started_at: None,
                started_at_ms: 0,
                log_path: None,
                external: false,
                command: None,
                entries: Vec::new(),
                transcript: String::new(),
                osc_app: None,
                worker: true,
            },
        ];
        app.open_subagent_panes.insert("w-open".into());

        for (w, h) in [(160u16, 50u16), (40u16, 24u16)] {
            let mut kitty = crate::ui::kitty_media::KittyMediaManager::new(false);
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut areas_out = None;
            term.draw(|f| {
                areas_out = Some(crate::ui::layout::render_app(f, &mut app, &mut kitty));
            })
            .unwrap();
            let areas = areas_out.expect("layout areas");
            let buf = term.backend().buffer();
            let row_text = |y: u16| -> String { (0..w).map(|x| buf[(x, y)].symbol()).collect() };
            let open_hit = areas
                .ui_hits
                .iter()
                .find(|hr| hr.hit == UiHit::OpenSubagent("w-open".into()))
                .expect("w-open hit");
            let closed_hit = areas
                .ui_hits
                .iter()
                .find(|hr| hr.hit == UiHit::OpenSubagent("w-closed".into()))
                .expect("w-closed hit");
            let open_line = row_text(open_hit.area.y);
            let closed_line = row_text(closed_hit.area.y);
            assert!(
                open_line.starts_with("▎▸ "),
                "open side pane row should show accent rail at {w}x{h}: {open_line:?}"
            );
            assert!(
                closed_line.starts_with(" ▸ "),
                "closed row should keep plain muted chevron at {w}x{h}: {closed_line:?}"
            );
            assert_eq!(buf[(0, open_hit.area.y)].bg, app.theme.surface_alt);
            assert_eq!(buf[(0, closed_hit.area.y)].bg, app.theme.surface);
        }
    }

    #[test]
    fn collect_bg_bar_entries_hides_and_dedups_idle_subagent() {
        let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
        app.subagents.push(SubagentState {
            id: "sa-idle".into(),
            child_thread_id: Some("thread:child-idle".into()),
            native_task_id: Some("task-idle".into()),
            title: "Finished Auditor".into(),
            prompt: "Audit".into(),
            model: None,
            status: "idle".into(),
            summary: None,
            activity: None,
            step_count: 3,
            started_at: None,
            started_at_ms: 1000,
            log_path: None,
            external: false,
            command: None,
            entries: Vec::new(),
            transcript: String::new(),
            osc_app: None,
            worker: false,
        });
        app.background_tasks.push(BackgroundTaskItem {
            task_id: "task-idle".into(),
            kind: "subagent".into(),
            item_id: None,
            native_item_id: None,
            command: None,
            description: None,
            label: "Finished Auditor".into(),
            awaited: false,
            needs_user_action: false,
            started_at_ms: 1000,
            log_path: None,
        });
        let entries = collect_bg_bar_entries(&app);
        assert!(
            entries.is_empty(),
            "idle unopened subagent must be hidden and deduplicated against background_tasks"
        );

        let idle = SubagentState {
            worker: true,
            ..app.subagents.remove(0)
        };
        let working = SubagentState {
            id: "sa-working".into(),
            status: "running".into(),
            ..idle.clone()
        };
        app.subagents = vec![idle, working];
        let order: Vec<String> = collect_bg_bar_entries(&app)
            .into_iter()
            .map(|entry| match entry {
                BgBarEntry::Subagent { sa, .. } => sa.id,
                BgBarEntry::Task { task, .. } => task.task_id,
            })
            .collect();
        assert_eq!(order, ["sa-working", "sa-idle"]);
    }

    #[test]
    fn subagent_viewer_renders_structured_work_tree_and_markdown_report() {
        let mut app = AppState::new("/repo".into(), "antigravity".into(), "antigravity".into());
        let sa = SubagentState {
            id: "sa-rich".into(),
            child_thread_id: Some("thread:c-rich".into()),
            native_task_id: None,
            title: "Protocol Auditor".into(),
            prompt: "Inspect OSC lifecycle\nSecond detail line\nThird ignored line".into(),
            model: Some("gemini-4-neon".into()),
            status: "completed".into(),
            summary: None,
            activity: None,
            step_count: 4,
            started_at: None,
            started_at_ms: 0,
            log_path: None,
            external: false,
            command: None,
            entries: vec![
                SubagentEntry {
                    id: "r1".into(),
                    kind: "reasoning".into(),
                    action_kind: None,
                    title: "Thinking".into(),
                    file_path: None,
                    summary: Some("Checking OSC clearing paths".into()),
                    text: "Checking OSC clearing paths\nExtra noisy thought line".into(),
                    status: "completed".into(),
                    exit_code: None,
                },
                SubagentEntry {
                    id: "t1".into(),
                    kind: "tool".into(),
                    action_kind: Some("read".into()),
                    title: "read_file settings.rs".into(),
                    file_path: Some("/repo/src/state/settings.rs".into()),
                    summary: None,
                    text: String::new(),
                    status: "completed".into(),
                    exit_code: None,
                },
                SubagentEntry {
                    id: "c1".into(),
                    kind: "command".into(),
                    action_kind: Some("search".into()),
                    title: "grep -n subagent src/tui.rs".into(),
                    file_path: None,
                    summary: None,
                    text: "123:noisy raw stdout dump".into(),
                    status: "completed".into(),
                    exit_code: Some(0),
                },
                SubagentEntry {
                    id: "rep1".into(),
                    kind: "report".into(),
                    action_kind: Some("report".into()),
                    title: "Sent report".into(),
                    file_path: None,
                    summary: None,
                    text: "**Summary**\n- OSC clears cleanly on turn end.".into(),
                    status: "completed".into(),
                    exit_code: None,
                },
                SubagentEntry {
                    id: "ack1".into(),
                    kind: "assistant".into(),
                    action_kind: None,
                    title: "Response".into(),
                    file_path: None,
                    summary: None,
                    text: "Audit summary sent to caller agent.".into(),
                    status: "completed".into(),
                    exit_code: None,
                },
            ],
            transcript: String::new(),
            osc_app: None,
            worker: false,
        };
        app.subagents.push(sa.clone());
        app.open_subagent_viewer("sa-rich".into());

        for (w, h) in [(160u16, 50u16), (40u16, 24u16)] {
            let lines = build_subagent_viewer_lines(&app, &sa, w);
            let joined: String = lines
                .iter()
                .map(|l| {
                    l.spans
                        .iter()
                        .map(|s| s.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                joined.contains("├─"),
                "missing tree branch at {w}x{h}: {joined}"
            );
            assert!(
                joined.contains("└─"),
                "missing tree end branch at {w}x{h}: {joined}"
            );
            assert!(
                joined.contains("Thought:"),
                "missing 1-line thought header at {w}x{h}: {joined}"
            );
            assert!(
                !joined.contains("Extra noisy thought line"),
                "multi-line thought should not dump at {w}x{h}: {joined}"
            );
            assert!(
                joined.contains("Read state/settings.rs") || joined.contains("Read state/setting"),
                "expected clean Read verb + path tail at {w}x{h}: {joined}"
            );
            assert!(
                !joined.contains("noisy raw stdout dump"),
                "finished grep stdout must not dump at {w}x{h}: {joined}"
            );
            assert!(
                joined.contains("Summary") && joined.contains("OSC clears"),
                "expected rendered Markdown report at {w}x{h}: {joined}"
            );
            assert!(
                !joined.contains("Audit summary sent to caller agent."),
                "redundant meta-ack must be skipped at {w}x{h}: {joined}"
            );
        }
    }
}
