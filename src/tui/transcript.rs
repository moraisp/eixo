//! Text exports of a conversation.

use super::*;
use crate::state::app::WorkTimelineEntry;

/// The daemon takes no line above 16 MB, and no model a conversation this long.
const MAX_HANDOFF_BYTES: usize = 6 * 1024 * 1024;
/// The daemon keeps what this many of the latest tools returned.
const MAX_FETCHED_DETAILS: usize = 256;

pub(super) fn format_status_plain_text(app: &AppState) -> String {
    let mut out = String::new();
    let total_turns = app.turns.len() + app.hidden_earlier_turns;
    out.push_str(&format!("Title: {}\n", app.title));
    out.push_str(&format!("Session: {}\n", app.session_id));
    if let Some(ref nt) = app.native_thread_id {
        out.push_str(&format!("Native Thread: {nt}\n"));
    }
    out.push_str(&format!("Harness: {} ({})\n", app.display_name, app.driver));
    out.push_str(&format!("Model: {}\n", app.model));
    out.push_str(&format!(
        "Traits/Mode: effort={} speed={} mode={}{}\n",
        app.effort.as_deref().unwrap_or("default"),
        app.speed.as_deref().unwrap_or("normal"),
        app.permission_mode().label(),
        if app.is_lifted() {
            " (bypass for all)"
        } else {
            ""
        }
    ));
    out.push_str(&format!("Workspace: {}", app.cwd));
    if let Some(ref br) = app.git_branch {
        if !br.is_empty() {
            out.push_str(&format!(" ({br})"));
        }
    }
    out.push('\n');
    out.push_str(&format!(
        "State: {} ({total_turns} turns)\n",
        app.conn_status
    ));
    if let (Some(u), Some(w)) = (app.used_tokens, app.context_window) {
        if w > 0 {
            out.push_str(&format!(
                "Context: {} / {} ({:.0}%)\n",
                format_tok_short(u),
                format_tok_short(w),
                (u as f64 / w as f64 * 100.0).min(100.0)
            ));
        }
    }
    if let Some(status) = app
        .overlay_data
        .get("auth")
        .and_then(|a| a.get("auth"))
        .and_then(|a| a.get("status"))
        .and_then(|v| v.as_str())
    {
        out.push_str(&format!("Auth: {status}\n"));
    }
    if let Some(pid) = app.daemon_pid {
        out.push_str(&format!("Daemon PID: {pid}\n"));
    }
    out
}

pub(super) fn extract_last_code_block(markdown: &str) -> Option<String> {
    let mut in_fence: Option<(char, usize)> = None;
    let mut current = String::new();
    let mut last_block: Option<String> = None;

    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some((fc, flen)) = in_fence {
            let count = trimmed.chars().take_while(|&c| c == fc).count();
            if count >= flen && trimmed[count..].trim().is_empty() {
                let block = current.trim_end_matches('\n').to_string();
                if !block.trim().is_empty() {
                    last_block = Some(block);
                }
                current.clear();
                in_fence = None;
            } else {
                current.push_str(line);
                current.push('\n');
            }
        } else {
            let first = trimmed.chars().next();
            if matches!(first, Some('`') | Some('~')) {
                let fc = first.unwrap();
                let count = trimmed.chars().take_while(|&c| c == fc).count();
                if count >= 3 {
                    in_fence = Some((fc, count));
                    current.clear();
                }
            }
        }
    }
    if in_fence.is_some() {
        let block = current.trim_end_matches('\n').to_string();
        if !block.trim().is_empty() {
            last_block = Some(block);
        }
    }
    last_block
}

pub(super) fn load_all_session_turns(app: &AppState) -> Vec<TurnState> {
    if app.hidden_earlier_turns > 0 && !app.session_id.is_empty() {
        let mut all = history::load_hidden_prefix(&app.session_id, app.hidden_earlier_turns);
        all.extend(app.turns.iter().cloned());
        all
    } else {
        app.turns.clone()
    }
}

pub(super) fn format_conversation_markdown(app: &AppState, turns: &[TurnState]) -> String {
    let mut md = String::new();
    let heading = if app.title.trim().is_empty() || app.title == "eixo" {
        "eixo Conversation"
    } else {
        app.title.trim()
    };
    md.push_str(&format!("# {heading}\n\n"));
    md.push_str(&format!(
        "- **Harness:** {} (`{}`)\n",
        app.display_name, app.driver
    ));
    md.push_str(&format!("- **Model:** `{}`", app.model));
    if let Some(ref eff) = app.effort {
        md.push_str(&format!(" (effort: `{eff}`)"));
    }
    md.push('\n');
    md.push_str(&format!("- **Workspace:** `{}`\n", app.cwd));
    if !app.session_id.is_empty() {
        md.push_str(&format!("- **Session ID:** `{}`\n", app.session_id));
    }
    md.push_str(&format!("- **Turns:** {}\n\n---\n\n", turns.len()));

    for (idx, turn) in turns.iter().enumerate() {
        md.push_str(&format!("## Turn {}\n\n", idx + 1));
        md.push_str("### User\n\n");
        if !turn.user_prompt.trim().is_empty() {
            md.push_str(turn.user_prompt.trim());
            md.push_str("\n\n");
        }
        if !turn.attachments.is_empty() {
            let names: Vec<String> = turn
                .attachments
                .iter()
                .map(|a| format!("`{}`", a.name))
                .collect();
            md.push_str(&format!("_Attachments: {}_\n\n", names.join(", ")));
        }
        for (steer_text, steer_atts) in turn.steer_messages() {
            md.push_str("### User (steer)\n\n");
            if !steer_text.trim().is_empty() {
                md.push_str(steer_text.trim());
                md.push_str("\n\n");
            }
            if !steer_atts.is_empty() {
                let names: Vec<String> =
                    steer_atts.iter().map(|a| format!("`{}`", a.name)).collect();
                md.push_str(&format!("_Attachments: {}_\n\n", names.join(", ")));
            }
        }

        let reply = turn.visible_assistant_text(false);
        if !reply.trim().is_empty() || turn.proposed_plan.is_some() || turn.error.is_some() {
            md.push_str("### Assistant\n\n");
            if !turn.tools.is_empty() {
                let summary = if !turn.group_summary.is_empty() {
                    turn.group_summary.clone()
                } else {
                    format!("{} tool call(s)", turn.tools.len())
                };
                md.push_str(&format!("_Tools: {summary}_\n\n"));
            }
            if !reply.trim().is_empty() {
                md.push_str(reply.trim());
                md.push_str("\n\n");
            }
            if let Some(ref plan) = turn.proposed_plan {
                if !plan.trim().is_empty() {
                    md.push_str("#### Proposed Plan\n\n");
                    md.push_str(plan.trim());
                    md.push_str("\n\n");
                }
            }
            if let Some(ref err) = turn.error {
                md.push_str(&format!("> **Error:** {err}\n\n"));
            }
        }
    }
    md
}

pub(super) fn default_export_filename(title: &str, session_id: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let base = if slug.is_empty() || slug == "eixo" {
        if session_id.is_empty() {
            "eixo-export"
        } else {
            session_id
        }
    } else {
        slug
    };
    format!("{base}.md")
}

/// A saved session as a whole, for when its harness no longer has it.
pub(crate) fn transcript_handoff(session_id: &str, settings: &Settings) -> Option<String> {
    let turns = history::load_turn_range(session_id, 0, usize::MAX).ok()?;
    build_transcript_handoff(&turns, settings.handoff_output_chars)
}

/// The session on screen as a whole, for when its harness no longer has it.
pub(super) fn session_handoff(app: &AppState) -> Option<String> {
    build_transcript_handoff(
        &load_all_session_turns(app),
        app.settings.handoff_output_chars,
    )
}

/// The conversation for another harness, with the tool output that nobody unfolded here yet.
pub(super) async fn full_transcript_handoff(
    client: &BridgeClient,
    session_id: &str,
    mut turns: Vec<TurnState>,
    output_chars: usize,
) -> Option<String> {
    if output_chars > 0 {
        let tools = turns
            .iter_mut()
            .rev()
            .flat_map(|t| t.tools.iter_mut().rev());
        for tool in tools.take(MAX_FETCHED_DETAILS) {
            if !tool.has_detail || tool.expanded_output.is_some() || tool.expanded_diff.is_some() {
                continue;
            }
            if let Some(detail) = fetch_item_detail(client, session_id, &tool.id).await {
                tool.expanded_output = detail.output;
                tool.expanded_diff = detail.diff;
            }
        }
    }
    build_transcript_handoff(&turns, output_chars)
}

/// Everything that was said and done, in order, for a harness that does not have the conversation:
/// messages, commands and edits in full, and up to `output_chars` of what each tool returned.
/// Thoughts stay behind, as harnesses drop them from their own context too. The daemon compacts what
/// the next model cannot hold, and looks for the `## Turn` and `<output>` lines to do so.
pub(super) fn build_transcript_handoff(turns: &[TurnState], output_chars: usize) -> Option<String> {
    let parts: Vec<String> = turns
        .iter()
        .enumerate()
        .map(|(i, turn)| format_handoff_turn(i + 1, turn, output_chars))
        .collect();
    let mut size: usize = parts.iter().map(String::len).sum();
    let mut left_out = 0;
    while size > MAX_HANDOFF_BYTES && left_out + 1 < parts.len() {
        size -= parts[left_out].len();
        left_out += 1;
    }
    let mut text = parts[left_out..].concat();
    if left_out > 0 {
        text.insert_str(
            0,
            &format!("(The first {left_out} turns are left out.)\n\n"),
        );
    }
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn format_handoff_turn(number: usize, turn: &TurnState, output_chars: usize) -> String {
    let mut out = format!("## Turn {number}\n\n");
    let mut say = |who: &str, text: &str, attachments: &[Attachment]| {
        if text.trim().is_empty() && attachments.is_empty() {
            return;
        }
        out.push_str(&format!("{who}: {}\n", text.trim()));
        for a in attachments {
            out.push_str(&format!("(attached {}: {})\n", a.name, a.stored_path));
        }
        out.push('\n');
    };
    say("User", &turn.user_prompt, &turn.attachments);
    say("Reports of the executors", &turn.team_reports, &[]);

    // Turns from before the timeline kept everything have tools and messages that are not in it.
    let mut tools: Vec<&ToolItemState> = turn.tools.iter().collect();
    let mut messages: Vec<&(String, String)> = turn.assistant_items.iter().collect();
    for entry in &turn.work_timeline {
        match entry {
            WorkTimelineEntry::Steer {
                text, attachments, ..
            } => say("User (steer)", text, attachments),
            WorkTimelineEntry::Assistant { item_id, .. } => {
                if let Some(at) = messages.iter().position(|(id, _)| id == item_id) {
                    say("Assistant", &messages.remove(at).1, &[]);
                }
            }
            WorkTimelineEntry::Tool { tool_id, .. } => {
                if let Some(at) = tools.iter().position(|t| &t.id == tool_id) {
                    say(
                        "Tool",
                        &format_handoff_tool(tools.remove(at), output_chars),
                        &[],
                    );
                }
            }
            WorkTimelineEntry::Thought { .. } => {}
        }
    }
    for tool in tools {
        say("Tool", &format_handoff_tool(tool, output_chars), &[]);
    }
    for (_, text) in messages {
        say("Assistant", text, &[]);
    }
    say("Plan", turn.proposed_plan.as_deref().unwrap_or(""), &[]);
    say("Error", turn.error.as_deref().unwrap_or(""), &[]);
    if turn.status == "interrupted" {
        say("Note", "the user stopped this turn", &[]);
    }
    out
}

fn format_handoff_tool(tool: &ToolItemState, output_chars: usize) -> String {
    if tool.action_kind == "compaction" {
        return String::new();
    }
    let mut out = match (&tool.command, &tool.file_path) {
        (Some(command), _) => command.trim().to_string(),
        (None, Some(path)) if !tool.label.contains(path.as_str()) => {
            format!("{} ({path})", tool.label)
        }
        _ => tool.label.clone(),
    };
    match tool.exit_code {
        Some(code) if code != 0 => out.push_str(&format!(" → exit code {code}")),
        _ if tool.status != "completed" => out.push_str(&format!(" → {}", tool.status)),
        _ => {}
    }
    let output = tool
        .expanded_diff
        .as_deref()
        .or(tool.expanded_output.as_deref())
        .or(tool.detail_preview.as_deref())
        .map(sanitize_terminal_text)
        .unwrap_or_default();
    if output_chars > 0 && !output.trim().is_empty() {
        let output = clip_middle(output.trim_end(), output_chars);
        out.push_str(&format!("\n<output>\n{output}\n</output>"));
    }
    out
}

/// Keeps `max` characters: more of the end, where commands say how it went, than of the start.
fn clip_middle(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let head = max / 3;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - (max - head)).collect();
    format!("{start}\n[… {} characters left out …]\n{end}", count - max)
}

pub(super) fn handle_copy_command(arg: &str, app: &mut AppState, proto: &TerminalProto) {
    let mode = arg.trim().to_ascii_lowercase();
    match mode.as_str() {
        "" | "last" | "reply" => {
            let reply = app
                .turns
                .iter()
                .rev()
                .map(|t| t.visible_assistant_text(false))
                .find(|s| !s.trim().is_empty());
            if let Some(text) = reply {
                let lines = text.lines().count();
                let chars = text.chars().count();
                copy_text_everywhere(&text, proto);
                app.set_toast(format!("Copied last reply ({lines} lines, {chars} chars)"));
            } else {
                app.set_toast("No assistant reply to copy yet");
            }
        }
        "code" => {
            let code = app
                .turns
                .iter()
                .rev()
                .map(|t| t.visible_assistant_text(false))
                .find_map(|s| extract_last_code_block(&s));
            if let Some(block) = code {
                let lines = block.lines().count();
                copy_text_everywhere(&block, proto);
                app.set_toast(format!("Copied last code block ({lines} lines)"));
            } else {
                app.set_toast("No fenced code block found in replies");
            }
        }
        "all" | "md" | "markdown" => {
            let turns = load_all_session_turns(app);
            if turns.is_empty() {
                app.set_toast("No conversation turns to copy yet");
                return;
            }
            let md = format_conversation_markdown(app, &turns);
            let lines = md.lines().count();
            copy_text_everywhere(&md, proto);
            app.set_toast(format!(
                "Copied {} turns as Markdown ({lines} lines)",
                turns.len()
            ));
        }
        _ => app.set_toast("Usage: /copy [code|all]"),
    }
}

pub(super) fn handle_export_command(arg: &str, app: &mut AppState) {
    let turns = load_all_session_turns(app);
    if turns.is_empty() {
        app.set_toast("No conversation turns to export yet");
        return;
    }
    let md = format_conversation_markdown(app, &turns);
    let mut dest = if arg.trim().is_empty() {
        PathBuf::from(&app.cwd).join(default_export_filename(&app.title, &app.session_id))
    } else {
        crate::ui::attachments::parse_single_path_arg(arg.trim(), &app.cwd)
    };
    if dest.is_dir() {
        dest = dest.join(default_export_filename(&app.title, &app.session_id));
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                app.set_toast(format!("Export failed: {e}"));
                return;
            }
        }
    }
    match crate::state::files::write_atomic(&dest, md.as_bytes()) {
        Ok(()) => {
            let display = dest
                .strip_prefix(&app.cwd)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| dest.display().to_string());
            app.set_toast(format!("Exported {} turns → {display}", turns.len()));
        }
        Err(e) => app.set_toast(format!("Export failed: {e}")),
    }
}

pub(super) fn handle_rename_command(
    arg: &str,
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let clean: String = arg
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect();
    if clean.is_empty() {
        let prefill = if !app.title.is_empty() && app.title != "eixo" {
            format!("/rename {}", app.title)
        } else {
            "/rename ".into()
        };
        app.set_composer_text(&prefill);
        app.set_toast("Edit session name and press Enter");
        return;
    }
    app.title = clean.clone();
    proto.update_status_title(&clean);
    persist_session(app);
    app.set_toast(format!("Renamed → {clean}"));
    if !app.session_id.is_empty() {
        let c = client.clone();
        let sid = app.session_id.clone();
        let txc = tx.clone();
        tokio::spawn(async move {
            if let Err(e) = c
                .call(
                    "session.rename",
                    Some(json!({ "sessionId": sid, "title": clean })),
                )
                .await
            {
                let _ = txc.send(InternalMsg::Toast(format!("Rename sync failed: {e}")));
            }
        });
    }
}
