//! Folding and loading tool output in the timeline.

use super::*;

pub(super) fn json_detail_string(val: &Value) -> Option<String> {
    match val {
        Value::Null => None,
        Value::String(s) => (!s.trim().is_empty()).then(|| s.clone()),
        other => serde_json::to_string_pretty(other).ok(),
    }
}

/// What a tool got and gave, which the daemon keeps for the latest tools of a session.
pub(super) struct ItemDetail {
    pub input: Option<String>,
    pub output: Option<String>,
    pub diff: Option<String>,
}

pub(super) async fn fetch_item_detail(
    client: &BridgeClient,
    session_id: &str,
    item_id: &str,
) -> Option<ItemDetail> {
    let params = json!({ "sessionId": session_id, "itemId": item_id });
    let val = client.call("item.detail", Some(params)).await.ok()?;
    let item = val.get("item");
    let input = item
        .and_then(|i| i.get("input"))
        .and_then(json_detail_string);
    let output = item
        .and_then(|i| i.get("output"))
        .and_then(json_detail_string);
    let diff = item
        .and_then(|i| i.get("diffStr"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .or_else(|| {
            let old_s = item.and_then(|i| i.get("oldStr")).and_then(|v| v.as_str());
            let new_s = item.and_then(|i| i.get("newStr")).and_then(|v| v.as_str());
            if old_s.is_none() && new_s.is_none() {
                return None;
            }
            let mut synth = String::new();
            if let Some(o) = old_s {
                for l in o.lines().take(30) {
                    synth.push('-');
                    synth.push_str(l);
                    synth.push('\n');
                }
            }
            if let Some(n) = new_s {
                for l in n.lines().take(30) {
                    synth.push('+');
                    synth.push_str(l);
                    synth.push('\n');
                }
            }
            (!synth.is_empty()).then_some(synth)
        });
    Some(ItemDetail {
        input,
        output,
        diff,
    })
}

pub(super) fn fetch_tool_detail(
    sid: String,
    tool_id: String,
    has_detail: bool,
    needs_detail: bool,
    subscribe_live: bool,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if sid.is_empty() {
        return;
    }
    if needs_detail && has_detail {
        let c = client.clone();
        let sid_c = sid.clone();
        let iid = tool_id.clone();
        let txc = tx.clone();
        tokio::spawn(async move {
            if let Some(detail) = fetch_item_detail(&c, &sid_c, &iid).await {
                let _ = txc.send(InternalMsg::ItemDetail {
                    item_id: iid,
                    input: detail.input,
                    output: detail.output,
                    diff: detail.diff,
                });
            }
        });
    }
    if subscribe_live {
        let c = client.clone();
        tokio::spawn(async move {
            let _ = c
                .call(
                    "command.subscribe",
                    Some(json!({ "sessionId": sid, "itemId": tool_id })),
                )
                .await;
        });
    }
}

pub(super) fn toggle_status_drawer(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.status_bar_expanded {
        app.status_bar_expanded = false;
        app.status_drawer_scroll = 0;
        app.status_drawer_follow_tail = true;
        let sid = app.session_id.clone();
        if let Some(turn) = app.turns.last() {
            let folded = turn.is_work_folded(app.global_collapsed);
            if folded {
                for tool in &turn.tools {
                    if tool.item_type == "command_execution"
                        && !app.expanded_tools.contains(&tool.id)
                    {
                        unsubscribe_tool_live(sid.clone(), tool.id.clone(), client);
                    }
                }
            }
        }
        return;
    }
    if !crate::ui::composer::has_status_drawer_content(app) {
        return;
    }
    app.status_bar_expanded = true;
    app.status_drawer_scroll = 0;
    app.status_drawer_follow_tail = true;
    let sid = app.session_id.clone();
    if let Some(turn) = app.turns.last() {
        let running: Vec<&ToolItemState> = turn
            .tools
            .iter()
            .filter(|tl| tl.status == "running")
            .collect();
        if !running.is_empty() {
            for tool in running {
                let needs = tool.expanded_output.is_none()
                    && tool.expanded_diff.is_none()
                    && tool.expanded_input.is_none();
                let live = tool.item_type == "command_execution";
                fetch_tool_detail(
                    sid.clone(),
                    tool.id.clone(),
                    tool.has_detail,
                    needs,
                    live,
                    client,
                    tx,
                );
            }
        } else if !turn.has_any_thought() {
            if let Some(tool) = turn
                .tools
                .iter()
                .rev()
                .find(|tl| tl.status == "failed")
                .or_else(|| turn.tools.last())
            {
                let needs = tool.expanded_output.is_none()
                    && tool.expanded_diff.is_none()
                    && tool.expanded_input.is_none();
                fetch_tool_detail(
                    sid,
                    tool.id.clone(),
                    tool.has_detail,
                    needs,
                    false,
                    client,
                    tx,
                );
            }
        }
    }
}

pub(super) fn unsubscribe_tool_live(sid: String, tool_id: String, client: &BridgeClient) {
    if sid.is_empty() {
        return;
    }
    let c = client.clone();
    tokio::spawn(async move {
        let _ = c
            .call(
                "command.unsubscribe",
                Some(json!({ "sessionId": sid, "itemId": tool_id })),
            )
            .await;
    });
}

pub(super) fn toggle_single_tool(
    app: &mut AppState,
    turn_idx: usize,
    tool_id: &str,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if let Some(tool) = app
        .turns
        .get(turn_idx)
        .and_then(|t| t.tools.iter().find(|t| t.id == tool_id))
    {
        if tool.item_type == "subagent" {
            if let Some(sa_id) = app
                .subagents
                .iter()
                .find(|sa| {
                    sa.id == tool.id
                        || sa.native_task_id.as_deref() == Some(tool.id.as_str())
                        || (!sa.title.is_empty() && sa.title == tool.label)
                })
                .map(|sa| sa.id.clone())
            {
                open_subagent_action(&sa_id, app, tx, false);
                return;
            }
        }
    }
    let sid = app.session_id.clone();
    if app.expanded_tools.contains(tool_id) {
        app.expanded_tools.remove(tool_id);
        let is_latest_turn = app.turns.len().checked_sub(1) == Some(turn_idx);
        if let Some(turn) = app.turns.get(turn_idx) {
            if let Some(tool) = turn.tools.iter().find(|t| t.id == tool_id) {
                let keep_for_drawer =
                    app.status_bar_expanded && is_latest_turn && tool.status == "running";
                if tool.item_type == "command_execution" && !keep_for_drawer {
                    unsubscribe_tool_live(sid, tool_id.to_string(), client);
                }
            }
        }
    } else {
        app.expanded_tools.insert(tool_id.to_string());
        if let Some(turn) = app.turns.get(turn_idx) {
            if let Some(tool) = turn.tools.iter().find(|t| t.id == tool_id) {
                let needs = tool.expanded_output.is_none() && tool.expanded_diff.is_none();
                let live = tool.item_type == "command_execution" && tool.status == "running";
                fetch_tool_detail(
                    sid,
                    tool_id.to_string(),
                    tool.has_detail,
                    needs,
                    live,
                    client,
                    tx,
                );
            }
        }
    }
}

pub(super) fn toggle_turn_fold(
    app: &mut AppState,
    turn_idx: usize,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let Some(turn) = app.turns.get_mut(turn_idx) else {
        return;
    };
    let currently_folded = turn.is_work_folded(app.global_collapsed);
    turn.expanded_override = Some(currently_folded);
    turn.expanded_batches.clear();
    let sid = app.session_id.clone();
    if currently_folded {
        for tool in &turn.tools {
            let needs = tool.expanded_output.is_none() && tool.expanded_diff.is_none();
            let live = tool.item_type == "command_execution" && tool.status == "running";
            fetch_tool_detail(
                sid.clone(),
                tool.id.clone(),
                tool.has_detail,
                needs,
                live,
                client,
                tx,
            );
        }
    } else {
        let is_latest_turn = app.turns.len().checked_sub(1) == Some(turn_idx);
        let keep_drawer = app.status_bar_expanded && is_latest_turn;
        let Some(turn) = app.turns.get(turn_idx) else {
            return;
        };
        for tool in &turn.tools {
            app.expanded_tools.remove(&tool.id);
            if tool.item_type == "command_execution" && !(keep_drawer && tool.status == "running") {
                unsubscribe_tool_live(sid.clone(), tool.id.clone(), client);
            }
        }
    }
}

pub(super) fn toggle_batch_fold(
    app: &mut AppState,
    turn_idx: usize,
    batch_idx: usize,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let Some(turn) = app.turns.get(turn_idx) else {
        return;
    };
    let currently_folded = turn.is_batch_folded(batch_idx, app.global_collapsed);
    let batch_tools: Vec<(String, String, String, bool, bool)> = turn
        .batch_tools(batch_idx, app.settings.compact_thoughts)
        .into_iter()
        .map(|tl| {
            let needs = tl.expanded_output.is_none() && tl.expanded_diff.is_none();
            (
                tl.id.clone(),
                tl.item_type.clone(),
                tl.status.clone(),
                tl.has_detail,
                needs,
            )
        })
        .collect();

    if let Some(turn_mut) = app.turns.get_mut(turn_idx) {
        turn_mut
            .expanded_batches
            .insert(batch_idx, currently_folded);
    }
    let sid = app.session_id.clone();
    if currently_folded {
        for (tool_id, item_type, status, has_detail, needs) in batch_tools {
            let live = item_type == "command_execution" && status == "running";
            fetch_tool_detail(sid.clone(), tool_id, has_detail, needs, live, client, tx);
        }
    } else {
        let is_latest_turn = app.turns.len().checked_sub(1) == Some(turn_idx);
        let keep_drawer = app.status_bar_expanded && is_latest_turn;
        for (tool_id, item_type, status, _, _) in batch_tools {
            app.expanded_tools.remove(&tool_id);
            if item_type == "command_execution" && !(keep_drawer && status == "running") {
                unsubscribe_tool_live(sid.clone(), tool_id, client);
            }
        }
    }
}

pub(super) fn toggle_expand_all(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    app.global_collapsed = !app.global_collapsed;
    for turn in &mut app.turns {
        turn.expanded_override = None;
        turn.expanded_batches.clear();
    }
    if app.session_id.is_empty() {
        return;
    }
    let sid = app.session_id.clone();
    if !app.global_collapsed {
        for turn in &app.turns {
            for tool in &turn.tools {
                let needs = tool.expanded_output.is_none() && tool.expanded_diff.is_none();
                let live = tool.item_type == "command_execution" && tool.status == "running";
                fetch_tool_detail(
                    sid.clone(),
                    tool.id.clone(),
                    tool.has_detail,
                    needs,
                    live,
                    client,
                    tx,
                );
            }
        }
    } else {
        app.expanded_tools.clear();
        let last_idx = app.turns.len().checked_sub(1);
        for (idx, turn) in app.turns.iter().enumerate() {
            let keep_drawer = app.status_bar_expanded && last_idx == Some(idx);
            for tool in &turn.tools {
                if tool.item_type == "command_execution"
                    && !(keep_drawer && tool.status == "running")
                {
                    unsubscribe_tool_live(sid.clone(), tool.id.clone(), client);
                }
            }
        }
    }
}

pub(super) fn short_activity_detail(
    file_path: Option<&str>,
    command: Option<&str>,
    label: &str,
) -> Option<String> {
    let raw = if let Some(fp) = file_path {
        fp.rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(fp)
    } else if let Some(cmd) = command {
        &command_row(cmd)
    } else {
        plain_tool_label(label.trim())
    };
    let clean = sanitize_terminal_text(raw);
    if clean.is_empty() {
        return None;
    }
    let clipped: String = clean.chars().take(28).collect();
    Some(if clean.chars().count() > 28 {
        format!("{clipped}…")
    } else {
        clipped
    })
}

pub(super) fn copy_active_selection(
    app: &AppState,
    last_areas: &Option<LayoutAreas>,
    proto: &TerminalProto,
) -> Option<usize> {
    let text = if let Some(comp) = app.selected_composer_text() {
        comp
    } else if let (Some(sel), Some(areas)) = (app.timeline_selection_range(), last_areas.as_ref()) {
        areas.timeline_plain_lines.extract_selection(sel)
    } else {
        return None;
    };
    if text.is_empty() {
        return None;
    }
    let count = text.chars().count();
    copy_text_everywhere(&text, proto);
    Some(count)
}

pub(super) fn execute_timeline_hit(
    hit: TimelineHit,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    kitty: &mut KittyMediaManager,
    proto: &TerminalProto,
) {
    match hit {
        TimelineHit::Thought(t_idx) | TimelineHit::ToolGroup(t_idx) => {
            toggle_turn_fold(app, t_idx, client, tx);
        }
        TimelineHit::ToolBatch {
            turn_idx,
            batch_idx,
        } => {
            toggle_batch_fold(app, turn_idx, batch_idx, client, tx);
        }
        TimelineHit::Tool { turn_idx, tool_id } => {
            toggle_single_tool(app, turn_idx, &tool_id, client, tx);
        }
        TimelineHit::Plan(t_idx) => {
            if let Some(plan) = app.turns.get(t_idx).and_then(|t| t.proposed_plan.clone()) {
                open_doc_text(app, "Proposed Plan", plan);
            }
        }
        TimelineHit::LoadEarlier => {
            if !app.session_id.is_empty()
                && app.hidden_earlier_turns > 0
                && !app.history_prefetch_in_flight
            {
                spawn_earlier_turns_prefetch(app, tx, app.hidden_earlier_turns);
            }
        }
        TimelineHit::FileCitation(path) => {
            open_local_file_via_router(app, &path, proto, tx, false);
        }
        TimelineHit::UserPromptToggle(t_idx) => {
            if let Some(t) = app.turns.get_mut(t_idx) {
                t.user_prompt_expanded = !t.user_prompt_expanded;
            }
        }
        TimelineHit::TeamReportsToggle(t_idx) => {
            if let Some(t) = app.turns.get_mut(t_idx) {
                t.team_reports_expanded = !t.team_reports_expanded;
            }
        }
        TimelineHit::Message { turn_idx, role } if app.role == PaneRole::Main => {
            open_message_actions(app, turn_idx, role);
        }
        TimelineHit::Message { .. } => {}
        TimelineHit::OpenLink(target) => {
            open_timeline_link(app, &target, proto, tx);
        }
        TimelineHit::OpenAttachment(path) => {
            open_local_file_via_router(app, &path, proto, tx, false);
        }
        TimelineHit::MediaControl { slot_id, action } => match action {
            MediaControlAction::TogglePlay => kitty.toggle_media(slot_id),
            MediaControlAction::SeekBack => kitty.seek_media(slot_id, -1.0),
            MediaControlAction::SeekFwd => kitty.seek_media(slot_id, 1.0),
            MediaControlAction::ToggleMute => kitty.toggle_video_mute(slot_id),
            MediaControlAction::ToggleRepeat => kitty.toggle_repeat(slot_id),
            MediaControlAction::CompareTab(tab) => kitty.set_compare_tab(slot_id, tab),
            MediaControlAction::PdfPrev => kitty.pdf_step(slot_id, -1),
            MediaControlAction::PdfNext => kitty.pdf_step(slot_id, 1),
            MediaControlAction::OpenSource(path) => {
                open_local_file_via_router(app, &path, proto, tx, false);
            }
            MediaControlAction::OpenCompare {
                path,
                before,
                after,
                mode,
            } => {
                open_compare_via_router(app, &path, before, after, mode, proto, tx, false);
            }
        },
    }
}
