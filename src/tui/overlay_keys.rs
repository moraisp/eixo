//! Keys and clicks inside overlays.

use super::*;

pub(super) fn step_index(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let max_idx = (len - 1) as isize;
    let cur = current.min(len - 1) as isize;
    cur.saturating_add(delta).clamp(0, max_idx) as usize
}

pub(super) fn overlay_item_count(app: &AppState) -> Option<usize> {
    match app.overlay {
        Overlay::Picker(PickerTab::Harness) => {
            Some(filtered_harnesses_for_app(app, &app.overlay_query).len())
        }
        Overlay::Picker(PickerTab::Model) => Some(model_picker_rows(app).len()),
        Overlay::Picker(PickerTab::Team) => Some(team_picker_rows(app).len()),
        Overlay::Help => Some(filtered_help_items_for_app(app, &app.overlay_query).len()),
        Overlay::Resume => Some(filtered_resume_entries(app).len()),
        Overlay::TurnJump => Some(filtered_turn_jumps(app).len()),
        Overlay::Mcp => Some(filtered_mcp_servers(app).len()),
        Overlay::Skills => Some(filtered_skills(app).len()),
        Overlay::Rules => Some(filtered_rules(app).len()),
        Overlay::Settings => match app.settings_tab {
            SettingsTab::General => Some(filtered_settings(&app.overlay_query).len()),
            SettingsTab::Shortcuts => {
                Some(filtered_shortcut_entries(app, &app.overlay_query).len())
            }
            _ => Some(look_row_count(app)),
        },
        Overlay::MessageActions => Some(3),
        Overlay::RollbackConfirm => Some(3),
        Overlay::Mode => Some(MODE_ROWS),
        Overlay::Plugin => {
            let picks = app.plugins.card.as_ref().map(|card| card.picks.len());
            picks.filter(|count| *count > 0)
        }
        _ => None,
    }
}

pub(super) fn activate_overlay_item(
    idx: usize,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    proto: &TerminalProto,
    last_areas: &Option<LayoutAreas>,
) {
    let prev_selected = app.overlay_selected;
    app.overlay_selected = idx;
    match app.overlay.clone() {
        Overlay::Picker(PickerTab::Harness) => choose_selected_harness(app, client, tx),
        Overlay::Picker(PickerTab::Model) => sync_picker_selection(app),
        // Form values change by a click on their value; filtered model choices pick on click.
        Overlay::Picker(PickerTab::Team) => {
            if matches!(selected_team_row(app), Some(TeamPickerRow::Choice(_))) {
                choose_team_row(app, client, tx);
            }
        }
        Overlay::Help => {
            let entries = filtered_help_items_for_app(app, &app.overlay_query);
            if let Some(entry) = entries.get(idx) {
                let id = entry.id.clone();
                app.close_overlay();
                execute_help_item(&id, app, client, tx, proto, last_areas);
            }
        }
        Overlay::Resume => {
            let entries = filtered_resume_entries(app);
            if let Some(entry) = entries.get(idx).cloned() {
                app.close_overlay();
                resume_entry(app, entry, client, tx);
            }
        }
        Overlay::TurnJump => {
            let hits = filtered_turn_jumps(app);
            if let Some(&(turn_idx, _, _)) = hits.get(idx) {
                let ln = last_areas
                    .as_ref()
                    .and_then(|a| a.prompt_indices.get(turn_idx).copied());
                app.jump_to_turn_at_line(turn_idx, ln);
            }
            app.close_overlay();
        }
        Overlay::Mcp => toggle_mcp_server(app, idx, false, client, tx),
        Overlay::Rules if idx == prev_selected => open_rule(app, idx),
        Overlay::Skills => {
            if app.skills_confirm.is_some() {
                app.overlay_selected = prev_selected;
                return;
            }
            if idx != prev_selected {
                return;
            }
            let skills = filtered_skill_views(app);
            if let Some(sk) = skills.get(idx) {
                app.insert_str(&format!("/skill:{} ", sk.name));
            }
            app.close_overlay();
        }
        Overlay::Settings => match app.settings_tab {
            SettingsTab::General => {
                let items = filtered_settings(&app.overlay_query);
                if let Some(item) = items.get(idx) {
                    adjust_setting_by_id(app, item.id, 0, client);
                }
            }
            SettingsTab::Shortcuts => {
                let items = filtered_shortcut_entries(app, &app.overlay_query);
                if let Some(row) = items.get(idx) {
                    app.settings_capturing_shortcut = Some(row.id.clone());
                    app.set_toast(format!(
                        "Press desired shortcut for {} (Backspace unbind · Esc cancel)",
                        row.label
                    ));
                }
            }
            _ => on_look_click(idx, prev_selected, app, tx),
        },
        Overlay::Mode => {
            let mode = PermissionMode::ALL.get(idx);
            if mode.is_none_or(|mode| app.has_mode(*mode)) {
                app.close_overlay();
            }
            match mode {
                Some(mode) => choose_mode(app, *mode, client, tx),
                None => set_bypass_all(app, !app.bypass_all, client),
            }
        }
        Overlay::Plugin => tell_card(CardInput::Pick(idx), tx),
        Overlay::MessageActions => {
            let Some(target) = app.message_action_target else {
                app.close_overlay();
                return;
            };
            if target.turn_idx >= app.turns.len() {
                app.close_overlay();
                app.set_toast("Conversation changed — action cancelled; please reselect");
                return;
            }
            match idx {
                0 => {
                    app.close_overlay();
                    trigger_fork_at_target(app, target, client, tx);
                }
                1 => {
                    if target.can_return(app.turns.len()) {
                        app.close_overlay();
                        trigger_return_to_target(app, target, client, tx);
                    } else {
                        app.set_toast("Already at the latest message — use Fork to branch");
                    }
                }
                2 => {
                    if target.can_return(app.turns.len()) {
                        open_rollback_confirm_from_target(app, target);
                    } else {
                        app.set_toast("Already at the latest message — use Fork to branch");
                    }
                }
                _ => {}
            }
        }
        Overlay::RollbackConfirm => {
            let Some(step) = app.rollback_confirm.as_ref().map(|s| s.step) else {
                app.close_overlay();
                return;
            };
            match (step, idx) {
                (RollbackConfirmStep::Review, 0) => {
                    if let Some(ref mut state) = app.rollback_confirm {
                        state.include_outside_repo = !state.include_outside_repo;
                    }
                }
                (RollbackConfirmStep::Review, 1) => {
                    advance_rollback_to_confirm(app);
                }
                (RollbackConfirmStep::Review, 2) => {
                    app.close_overlay();
                    app.set_toast("Rollback cancelled");
                }
                (RollbackConfirmStep::ConfirmDestructive, 0) => {
                    app.close_overlay();
                    app.set_toast("Rollback cancelled");
                }
                (RollbackConfirmStep::ConfirmDestructive, 1) => {
                    return_rollback_to_review(app);
                }
                (RollbackConfirmStep::ConfirmDestructive, 2) => {
                    confirm_and_execute_rollback(app, client, tx);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

pub(super) fn jump_and_expand_find(app: &mut AppState, last_areas: &Option<LayoutAreas>) {
    if let Some(&(turn_idx, _)) = app.find_matches.get(app.find_idx) {
        let q = app.overlay_query.trim().to_lowercase();
        let mut expand_tools = Vec::new();
        if let Some(t) = app.turns.get_mut(turn_idx) {
            t.expanded_override = Some(true);
            t.expanded_batches.clear();
            if !q.is_empty() {
                if t.user_prompt.to_lowercase().contains(&q) {
                    t.user_prompt_expanded = true;
                }
                if t.team_reports.to_lowercase().contains(&q) {
                    t.team_reports_expanded = true;
                }
                for tool in &t.tools {
                    let body_matches = tool
                        .expanded_output
                        .as_deref()
                        .is_some_and(|s| s.to_lowercase().contains(&q))
                        || tool
                            .expanded_diff
                            .as_deref()
                            .is_some_and(|s| s.to_lowercase().contains(&q))
                        || tool.live_output.to_lowercase().contains(&q);
                    if body_matches {
                        expand_tools.push(tool.id.clone());
                    }
                }
            }
        }
        for tool_id in expand_tools {
            app.expanded_tools.insert(tool_id);
        }
        if app.focused_turn != Some(turn_idx) || app.follow_tail {
            let ln = last_areas
                .as_ref()
                .and_then(|a| a.prompt_indices.get(turn_idx).copied());
            app.jump_to_turn_at_line(turn_idx, ln);
        }
        app.find_scroll_pending = true;
    }
}

pub(super) fn handle_overlay_key(
    ev: KeyEvent,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    proto: &TerminalProto,
    last_areas: &Option<LayoutAreas>,
) -> bool {
    if matches!(app.overlay, Overlay::None) {
        return false;
    }
    if matches!(app.overlay, Overlay::Settings) {
        if app.settings_tab.is_look() {
            on_look_key(ev, app, tx);
            return true;
        }
        if let Some((edit_key, mut draft)) = app.settings_editing_text.clone() {
            if ev.code == KeyCode::Esc && ev.modifiers.is_empty() {
                app.settings_editing_text = None;
                app.set_toast("Edit cancelled");
                return true;
            }
            if ev.code == KeyCode::Enter && ev.modifiers.is_empty() {
                app.settings_editing_text = None;
                if edit_key == "background_task_hook" {
                    app.settings.background_task_hook = draft.trim().to_string();
                    let (val, _) = setting_value_display(app, SettingId::BackgroundTaskHook);
                    persist_settings_with_toast(app, "Background task hook", &val);
                } else if edit_key == "subagent_hook" {
                    app.settings.subagent_hook = draft.trim().to_string();
                    let (val, _) = setting_value_display(app, SettingId::SubagentHook);
                    persist_settings_with_toast(app, "Subagent viewer hook", &val);
                } else if edit_key == "open_hook" {
                    app.settings.open_hook = draft.trim().to_string();
                    let (val, _) = setting_value_display(app, SettingId::OpenHook);
                    persist_settings_with_toast(app, "External open hook", &val);
                } else if edit_key == "secret_hook" {
                    save_secret_hook(app, &draft, client);
                }
                return true;
            }
            if ev.code == KeyCode::Char('u') && ev.modifiers.contains(KeyModifiers::CONTROL) {
                draft.clear();
                app.settings_editing_text = Some((edit_key, draft));
                return true;
            }
            if ev.code == KeyCode::Backspace {
                draft.pop();
                app.settings_editing_text = Some((edit_key, draft));
                return true;
            }
            if let KeyCode::Char(c) = ev.code {
                if !ev.modifiers.contains(KeyModifiers::CONTROL)
                    && !ev.modifiers.contains(KeyModifiers::ALT)
                {
                    draft.push(c);
                    app.settings_editing_text = Some((edit_key, draft));
                    return true;
                }
            }
            return true;
        }
        if let Some(target_id) = app.settings_capturing_shortcut.clone() {
            if ev.code == KeyCode::Esc && ev.modifiers.is_empty() {
                app.settings_capturing_shortcut = None;
                app.set_toast("Shortcut capture cancelled");
                return true;
            }
            if matches!(ev.code, KeyCode::Backspace | KeyCode::Delete) && ev.modifiers.is_empty() {
                unbind_shortcut(
                    &target_id,
                    &mut app.settings.shortcuts,
                    &app.plugins.commands,
                );
                app.settings_capturing_shortcut = None;
                persist_settings_with_toast(app, &format!("Shortcut {target_id}"), "unbound");
                return true;
            }
            if Keybindings::is_bindable_shortcut(ev) {
                let combo = Keybindings::format_key(ev);
                let displaced = set_shortcut_with_conflict_clear(
                    &target_id,
                    &combo,
                    &mut app.settings.shortcuts,
                    &app.plugins.commands,
                );
                app.settings_capturing_shortcut = None;
                let value_note = match displaced {
                    Some(other) => format!("{combo} (unbound from {other})"),
                    None => combo,
                };
                persist_settings_with_toast(app, &format!("Shortcut {target_id}"), &value_note);
                return true;
            }
            app.set_toast("Use Ctrl+ / Alt+ / F1–F12 / Shift+Tab (Backspace unbind · Esc cancel)");
            return true;
        }
    }
    if ev.code == KeyCode::Esc {
        if matches!(app.overlay, Overlay::Skills) {
            if app.skills_confirm.is_some() {
                app.skills_confirm = None;
                return true;
            }
            if app.skills_filter_mode {
                app.skills_filter_mode = false;
                return true;
            }
            if !app.overlay_query.is_empty() {
                app.overlay_query.clear();
                app.overlay_selected = 0;
                return true;
            }
        }
        if app.overlay == Overlay::Rules && leave_rules_filter(app) {
            return true;
        }
        if !matches!(app.overlay, Overlay::Picker(_)) {
            app.close_overlay();
        } else if app.picker.listing.is_some() {
            leave_team_models(app);
        } else {
            close_picker(app, None, client, tx);
        }
        return true;
    }
    let is_plain_char = |c: char| {
        let _ = c;
        !ev.modifiers.contains(KeyModifiers::CONTROL) && !ev.modifiers.contains(KeyModifiers::ALT)
    };
    if let (Overlay::Picker(tab), KeyCode::Tab | KeyCode::BackTab) = (&app.overlay, ev.code) {
        let next = tab.step(ev.code == KeyCode::Tab);
        open_picker(app, next, client, tx);
        return true;
    }
    match app.overlay.clone() {
        Overlay::Picker(PickerTab::Harness) => {
            let items = filtered_harnesses_for_app(app, &app.overlay_query);
            match ev.code {
                KeyCode::Up => app.overlay_selected = app.overlay_selected.saturating_sub(1),
                KeyCode::Down => {
                    if app.overlay_selected + 1 < items.len() {
                        app.overlay_selected += 1;
                    }
                }
                KeyCode::Char(' ') if ev.modifiers.is_empty() => {
                    app.harness_carry_context = !app.harness_carry_context
                }
                KeyCode::Enter => choose_selected_harness(app, client, tx),
                KeyCode::Backspace => {
                    app.overlay_query.pop();
                    app.overlay_selected = 0;
                }
                KeyCode::Char(c) if is_plain_char(c) => {
                    app.overlay_query.push(c);
                    app.overlay_selected = 0;
                }
                _ => {}
            }
        }
        Overlay::Picker(PickerTab::Model) => {
            let rows = model_picker_rows(app);
            match ev.code {
                KeyCode::Up => {
                    app.overlay_selected = app.overlay_selected.saturating_sub(1);
                    sync_picker_effort_for_selected(app);
                }
                KeyCode::Down => {
                    if app.overlay_selected + 1 < rows.len() {
                        app.overlay_selected += 1;
                        sync_picker_effort_for_selected(app);
                    }
                }
                KeyCode::Right => match selected_picker_row(app) {
                    Some(ModelPickerRow::Orchestrator { .. }) => {
                        cycle_picker_orchestrator_model(app, true, true);
                    }
                    Some(ModelPickerRow::OrchestratorExecutor { .. }) => {
                        cycle_picker_orchestrator_model(app, false, true);
                    }
                    _ => cycle_picker_effort(app, true),
                },
                KeyCode::Left => match selected_picker_row(app) {
                    Some(ModelPickerRow::Orchestrator { .. }) => {
                        cycle_picker_orchestrator_model(app, true, false);
                    }
                    Some(ModelPickerRow::OrchestratorExecutor { .. }) => {
                        cycle_picker_orchestrator_model(app, false, false);
                    }
                    _ => cycle_picker_effort(app, false),
                },
                KeyCode::Char('d') | KeyCode::Char('D')
                    if ev.modifiers.contains(KeyModifiers::ALT) =>
                {
                    set_default_and_apply_model_picker_selection(app, client, tx);
                }
                KeyCode::Enter if ev.modifiers.contains(KeyModifiers::ALT) => {
                    set_default_and_apply_model_picker_selection(app, client, tx);
                }
                KeyCode::Enter => apply_model_picker_selection(app, client, tx),
                KeyCode::Backspace => {
                    app.overlay_query.pop();
                    app.overlay_selected = 0;
                    sync_picker_effort_for_selected(app);
                }
                KeyCode::Char(c) if is_plain_char(c) => {
                    app.overlay_query.push(c);
                    app.overlay_selected = 0;
                    sync_picker_effort_for_selected(app);
                }
                _ => {}
            }
        }
        Overlay::Picker(PickerTab::Team) => match ev.code {
            KeyCode::Up => app.overlay_selected = app.overlay_selected.saturating_sub(1),
            KeyCode::Down => {
                let len = team_picker_rows(app).len();
                app.overlay_selected = step_index(app.overlay_selected, len, 1);
            }
            KeyCode::Left | KeyCode::Right => {
                change_team_row(app, ev.code == KeyCode::Right, client, tx);
            }
            KeyCode::Enter => choose_team_row(app, client, tx),
            KeyCode::Backspace if app.overlay_query.is_empty() => {
                if app.picker.listing.is_some() {
                    leave_team_models(app);
                }
            }
            KeyCode::Backspace => {
                app.overlay_query.pop();
                app.overlay_selected = 0;
            }
            KeyCode::Char(c) if is_plain_char(c) => {
                if app.picker.listing.is_none() {
                    list_team_models(app);
                }
                app.overlay_query.push(c);
                app.overlay_selected = 0;
            }
            _ => {}
        },
        Overlay::Help => {
            let entries = filtered_help_items_for_app(app, &app.overlay_query);
            match ev.code {
                KeyCode::Up => app.overlay_selected = app.overlay_selected.saturating_sub(1),
                KeyCode::Down => {
                    if app.overlay_selected + 1 < entries.len() {
                        app.overlay_selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(entry) = entries.get(app.overlay_selected) {
                        let id = entry.id.clone();
                        app.close_overlay();
                        execute_help_item(&id, app, client, tx, proto, last_areas);
                    }
                }
                KeyCode::Backspace => {
                    app.overlay_query.pop();
                    app.overlay_selected = 0;
                }
                KeyCode::Char(c) if is_plain_char(c) => {
                    app.overlay_query.push(c);
                    app.overlay_selected = 0;
                }
                _ => {}
            }
        }
        Overlay::Plugin => on_card_key(ev, app, tx),
        Overlay::Rules => on_rules_key(ev, app, client, tx, proto),
        Overlay::Status => match ev.code {
            KeyCode::Char('r') | KeyCode::Char('R') => request_status(app, client, tx),
            KeyCode::Char('c') | KeyCode::Char('C') => {
                let text = format_status_plain_text(app);
                copy_text_everywhere(&text, proto);
                app.set_toast("Copied status summary");
            }
            code => scroll_card(app, code),
        },
        Overlay::Context => match ev.code {
            KeyCode::Up | KeyCode::BackTab => {
                app.overlay_selected = if app.overlay_selected == 0 {
                    2
                } else {
                    app.overlay_selected - 1
                };
            }
            KeyCode::Down | KeyCode::Tab => {
                app.overlay_selected = (app.overlay_selected + 1) % 3;
            }
            KeyCode::Left | KeyCode::Char('-') | KeyCode::Char('_') => {
                if app.overlay_selected == 0 && matches!(ev.code, KeyCode::Left) {
                    toggle_bg_compaction(app, client);
                } else {
                    app.overlay_selected = 1;
                    step_auto_compact_percent(app, -5, client);
                }
            }
            KeyCode::Right | KeyCode::Char('+') | KeyCode::Char('=') => {
                if app.overlay_selected == 0 && matches!(ev.code, KeyCode::Right) {
                    toggle_bg_compaction(app, client);
                } else {
                    app.overlay_selected = 1;
                    step_auto_compact_percent(app, 5, client);
                }
            }
            KeyCode::Char(' ') | KeyCode::Enter => match app.overlay_selected {
                0 => toggle_bg_compaction(app, client),
                1 => cycle_auto_compact_percent(app, client),
                _ => {
                    app.close_overlay();
                    trigger_compact(app, "", client, tx);
                }
            },
            KeyCode::Char('b') | KeyCode::Char('B') => {
                app.overlay_selected = 0;
                toggle_bg_compaction(app, client);
            }
            KeyCode::Char('c') | KeyCode::Char('C') => {
                app.close_overlay();
                trigger_compact(app, "", client, tx);
            }
            _ => {}
        },
        Overlay::Resume => {
            let entries = filtered_resume_entries(app);
            match ev.code {
                KeyCode::Up => app.overlay_selected = app.overlay_selected.saturating_sub(1),
                KeyCode::Down => {
                    if app.overlay_selected + 1 < entries.len() {
                        app.overlay_selected += 1;
                    }
                }
                KeyCode::PageUp => app.overlay_selected = app.overlay_selected.saturating_sub(5),
                KeyCode::PageDown => {
                    if !entries.is_empty() {
                        app.overlay_selected = (app.overlay_selected + 5).min(entries.len() - 1);
                    }
                }
                KeyCode::Home => app.overlay_selected = 0,
                KeyCode::End => {
                    if !entries.is_empty() {
                        app.overlay_selected = entries.len() - 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(entry) = entries.get(app.overlay_selected).cloned() {
                        app.close_overlay();
                        resume_entry(app, entry, client, tx);
                    }
                }
                KeyCode::Backspace => {
                    app.overlay_query.pop();
                    app.overlay_selected = 0;
                }
                KeyCode::Char(c) if is_plain_char(c) => {
                    app.overlay_query.push(c);
                    app.overlay_selected = 0;
                }
                _ => {}
            }
        }
        Overlay::TurnJump => {
            let hits = filtered_turn_jumps(app);
            match ev.code {
                KeyCode::Up => app.overlay_selected = app.overlay_selected.saturating_sub(1),
                KeyCode::Down => {
                    if app.overlay_selected + 1 < hits.len() {
                        app.overlay_selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(&(turn_idx, _, _)) = hits.get(app.overlay_selected) {
                        let ln = last_areas
                            .as_ref()
                            .and_then(|a| a.prompt_indices.get(turn_idx).copied());
                        app.jump_to_turn_at_line(turn_idx, ln);
                    }
                    app.close_overlay();
                }
                KeyCode::Backspace => {
                    app.overlay_query.pop();
                    app.overlay_selected = 0;
                }
                KeyCode::Char(c) if is_plain_char(c) => {
                    app.overlay_query.push(c);
                    app.overlay_selected = 0;
                }
                _ => {}
            }
        }
        Overlay::Find => match ev.code {
            KeyCode::Enter | KeyCode::Down => {
                if !app.find_matches.is_empty() {
                    app.find_idx = (app.find_idx + 1) % app.find_matches.len();
                    jump_and_expand_find(app, last_areas);
                }
            }
            KeyCode::Char('n') if ev.modifiers.contains(KeyModifiers::CONTROL) => {
                if !app.find_matches.is_empty() {
                    app.find_idx = (app.find_idx + 1) % app.find_matches.len();
                    jump_and_expand_find(app, last_areas);
                }
            }
            KeyCode::Up | KeyCode::BackTab => {
                if !app.find_matches.is_empty() {
                    app.find_idx =
                        (app.find_idx + app.find_matches.len() - 1) % app.find_matches.len();
                    jump_and_expand_find(app, last_areas);
                }
            }
            KeyCode::Char('p') if ev.modifiers.contains(KeyModifiers::CONTROL) => {
                if !app.find_matches.is_empty() {
                    app.find_idx =
                        (app.find_idx + app.find_matches.len() - 1) % app.find_matches.len();
                    jump_and_expand_find(app, last_areas);
                }
            }
            KeyCode::Backspace => {
                app.overlay_query.pop();
                app.update_find_matches();
                jump_and_expand_find(app, last_areas);
            }
            KeyCode::Char(c) if is_plain_char(c) => {
                app.overlay_query.push(c);
                app.update_find_matches();
                jump_and_expand_find(app, last_areas);
            }
            _ => {}
        },
        Overlay::Mcp => {
            let servers = filtered_mcp_servers(app);
            let is_toggle_deferred = matches!(ev.code, KeyCode::Tab)
                || (matches!(ev.code, KeyCode::Char('d') | KeyCode::Char('D'))
                    && ev.modifiers.contains(KeyModifiers::ALT));
            match ev.code {
                KeyCode::Up => app.overlay_selected = app.overlay_selected.saturating_sub(1),
                KeyCode::Down => {
                    if app.overlay_selected + 1 < servers.len() {
                        app.overlay_selected += 1;
                    }
                }
                KeyCode::Char(' ') if is_plain_char(' ') => {
                    toggle_mcp_server(app, app.overlay_selected, false, client, tx);
                }
                _ if is_toggle_deferred => {
                    toggle_mcp_server(app, app.overlay_selected, true, client, tx);
                }
                KeyCode::Backspace => {
                    app.overlay_query.pop();
                    app.overlay_selected = 0;
                }
                KeyCode::Char(c) if is_plain_char(c) => {
                    app.overlay_query.push(c);
                    app.overlay_selected = 0;
                }
                _ => {}
            }
        }
        Overlay::Skills => {
            let plain = !ev
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            if let Some(ref mut confirm) = app.skills_confirm {
                match ev.code {
                    KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                        confirm.ok_focused = !confirm.ok_focused;
                    }
                    KeyCode::Char('t') | KeyCode::Char('T') if plain => {
                        if let SkillConfirmKind::Dedup {
                            ref mut target_global,
                        } = confirm.kind
                        {
                            *target_global = !*target_global;
                        }
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') if plain => {
                        app.skills_confirm = None;
                    }
                    KeyCode::Char('y') | KeyCode::Char('Y') if plain => {
                        execute_skill_confirm(app, client, tx);
                    }
                    KeyCode::Enter => {
                        if confirm.ok_focused {
                            execute_skill_confirm(app, client, tx);
                        } else {
                            app.skills_confirm = None;
                        }
                    }
                    _ => {}
                }
            } else if app.skills_filter_mode {
                let skills = filtered_skill_views(app);
                match ev.code {
                    KeyCode::Left if ev.modifiers.is_empty() => {
                        app.skills_scope_tab = app.skills_scope_tab.prev();
                        app.overlay_selected = 0;
                    }
                    KeyCode::Right if ev.modifiers.is_empty() => {
                        app.skills_scope_tab = app.skills_scope_tab.next();
                        app.overlay_selected = 0;
                    }
                    KeyCode::Up => app.overlay_selected = app.overlay_selected.saturating_sub(1),
                    KeyCode::Down => {
                        if app.overlay_selected + 1 < skills.len() {
                            app.overlay_selected += 1;
                        }
                    }
                    KeyCode::Enter => {
                        app.skills_filter_mode = false;
                    }
                    KeyCode::Backspace => {
                        app.overlay_query.pop();
                        app.overlay_selected = 0;
                    }
                    KeyCode::Char(c) if is_plain_char(c) => {
                        app.overlay_query.push(c);
                        app.overlay_selected = 0;
                    }
                    _ => {}
                }
            } else {
                let skills = filtered_skill_views(app);
                match ev.code {
                    KeyCode::Left if ev.modifiers.is_empty() => {
                        app.skills_scope_tab = app.skills_scope_tab.prev();
                        app.overlay_selected = 0;
                    }
                    KeyCode::Right if ev.modifiers.is_empty() => {
                        app.skills_scope_tab = app.skills_scope_tab.next();
                        app.overlay_selected = 0;
                    }
                    KeyCode::BackTab => {
                        app.skills_scope_tab = app.skills_scope_tab.prev();
                        app.overlay_selected = 0;
                    }
                    KeyCode::Tab if ev.modifiers.is_empty() => {
                        app.skills_scope_tab = app.skills_scope_tab.next();
                        app.overlay_selected = 0;
                    }
                    KeyCode::Up | KeyCode::Char('k') if plain => {
                        app.overlay_selected = app.overlay_selected.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') if plain => {
                        if app.overlay_selected + 1 < skills.len() {
                            app.overlay_selected += 1;
                        }
                    }
                    KeyCode::PageUp => {
                        app.overlay_selected = app.overlay_selected.saturating_sub(8);
                    }
                    KeyCode::PageDown => {
                        if !skills.is_empty() {
                            app.overlay_selected = (app.overlay_selected + 8).min(skills.len() - 1);
                        }
                    }
                    KeyCode::Home => app.overlay_selected = 0,
                    KeyCode::End => {
                        if !skills.is_empty() {
                            app.overlay_selected = skills.len() - 1;
                        }
                    }
                    KeyCode::Enter => {
                        if let Some(sk) = skills.get(app.overlay_selected) {
                            app.insert_str(&format!("/skill:{} ", sk.name));
                        }
                        app.close_overlay();
                    }
                    KeyCode::Char('/') if is_plain_char('/') => {
                        app.skills_filter_mode = true;
                    }
                    KeyCode::Backspace => {
                        if !app.overlay_query.is_empty() {
                            app.overlay_query.clear();
                            app.overlay_selected = 0;
                        }
                    }
                    KeyCode::Char('s') | KeyCode::Char('S') if plain => {
                        app.skills_sort = app.skills_sort.next();
                        app.overlay_selected = 0;
                    }
                    KeyCode::Char('h') | KeyCode::Char('H') if plain => {
                        app.skills_show_other_harness_internal =
                            !app.skills_show_other_harness_internal;
                        app.overlay_selected = 0;
                    }
                    KeyCode::Char('e') | KeyCode::Char(' ') if plain => {
                        trigger_skill_toggle(app, client, tx, "global");
                    }
                    KeyCode::Char('E') if plain => {
                        trigger_skill_toggle(app, client, tx, "project");
                    }
                    KeyCode::Char('d') if plain => {
                        open_skill_delete_confirm(app);
                    }
                    KeyCode::Char('m') | KeyCode::Char('D') if plain => {
                        open_skill_dedup_confirm(app);
                    }
                    KeyCode::Char('M') if plain => {
                        open_skill_dedup_all_confirm(app);
                    }
                    KeyCode::Char('u') if plain => {
                        trigger_skill_update(app, client, tx);
                    }
                    KeyCode::Char('c') | KeyCode::Char('C') | KeyCode::Char('U') if plain => {
                        trigger_skills_check_updates(app, client, tx);
                    }
                    KeyCode::Char('r') | KeyCode::Char('R') if plain => {
                        trigger_skills_refresh_usage(app, client, tx);
                    }
                    _ => {}
                }
            }
        }
        Overlay::Settings => {
            if matches!(ev.code, KeyCode::Tab | KeyCode::BackTab) {
                let next = app.settings_tab.step(ev.code == KeyCode::Tab);
                open_settings_modal_tab(app, next);
                return true;
            }
            match app.settings_tab {
                SettingsTab::General => {
                    let items = filtered_settings(&app.overlay_query);
                    match ev.code {
                        KeyCode::Up => {
                            app.overlay_selected = app.overlay_selected.saturating_sub(1)
                        }
                        KeyCode::Down => {
                            if app.overlay_selected + 1 < items.len() {
                                app.overlay_selected += 1;
                            }
                        }
                        KeyCode::Left => {
                            if let Some(item) = items.get(app.overlay_selected) {
                                adjust_setting_by_id(app, item.id, -1, client);
                            }
                        }
                        KeyCode::Right => {
                            if let Some(item) = items.get(app.overlay_selected) {
                                adjust_setting_by_id(app, item.id, 1, client);
                            }
                        }
                        KeyCode::Enter => {
                            if let Some(item) = items.get(app.overlay_selected) {
                                adjust_setting_by_id(app, item.id, 0, client);
                            }
                        }
                        KeyCode::Char(' ') if is_plain_char(' ') => {
                            if let Some(item) = items.get(app.overlay_selected) {
                                adjust_setting_by_id(app, item.id, 0, client);
                            }
                        }
                        KeyCode::Backspace => {
                            app.overlay_query.pop();
                            app.overlay_selected = 0;
                        }
                        KeyCode::Char(c) if is_plain_char(c) => {
                            app.overlay_query.push(c);
                            app.overlay_selected = 0;
                        }
                        _ => {}
                    }
                }
                _ => {
                    let items = filtered_shortcut_entries(app, &app.overlay_query);
                    match ev.code {
                        KeyCode::Up => {
                            app.overlay_selected = app.overlay_selected.saturating_sub(1)
                        }
                        KeyCode::Down => {
                            if app.overlay_selected + 1 < items.len() {
                                app.overlay_selected += 1;
                            }
                        }
                        KeyCode::Enter => {
                            if let Some(row) = items.get(app.overlay_selected) {
                                app.settings_capturing_shortcut = Some(row.id.clone());
                                app.set_toast(format!(
                                    "Press desired shortcut for {} (Backspace unbind · Esc cancel)",
                                    row.label
                                ));
                            }
                        }
                        KeyCode::Delete if ev.modifiers.is_empty() => {
                            if let Some(row) = items.get(app.overlay_selected) {
                                let id = row.id.clone();
                                unbind_shortcut(
                                    &id,
                                    &mut app.settings.shortcuts,
                                    &app.plugins.commands,
                                );
                                persist_settings_with_toast(
                                    app,
                                    &format!("Shortcut {id}"),
                                    "unbound",
                                );
                            }
                        }
                        KeyCode::Char('r') | KeyCode::Char('R')
                            if ev.modifiers.contains(KeyModifiers::CONTROL) =>
                        {
                            if let Some(row) = items.get(app.overlay_selected) {
                                let id = row.id.clone();
                                reset_shortcut(
                                    &id,
                                    &mut app.settings.shortcuts,
                                    &app.plugins.commands,
                                );
                                let next = crate::ui::keybindings::resolve_shortcut_for_target(
                                    &id,
                                    &app.settings.shortcuts,
                                    &app.plugins.commands,
                                )
                                .unwrap_or_else(|| "unbound".into());
                                persist_settings_with_toast(app, &format!("Reset {id}"), &next);
                            }
                        }
                        KeyCode::Backspace => {
                            app.overlay_query.pop();
                            app.overlay_selected = 0;
                        }
                        KeyCode::Char(c) if is_plain_char(c) => {
                            app.overlay_query.push(c);
                            app.overlay_selected = 0;
                        }
                        _ => {}
                    }
                }
            }
        }
        Overlay::Mode => {
            let step = match ev.code {
                KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => -1,
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => 1,
                KeyCode::Enter => {
                    activate_overlay_item(app.overlay_selected, app, client, tx, proto, last_areas);
                    return true;
                }
                _ => return true,
            };
            app.overlay_selected = step_index(app.overlay_selected, MODE_ROWS, step);
        }
        Overlay::MessageActions => match ev.code {
            KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('K') => {
                app.overlay_selected = step_index(app.overlay_selected, 3, -1);
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('J') => {
                app.overlay_selected = step_index(app.overlay_selected, 3, 1);
            }
            KeyCode::Tab => {
                app.overlay_selected = (app.overlay_selected.min(2) + 1) % 3;
            }
            KeyCode::BackTab => {
                app.overlay_selected = (app.overlay_selected.min(2) + 2) % 3;
            }
            KeyCode::Enter => {
                activate_overlay_item(
                    app.overlay_selected.min(2),
                    app,
                    client,
                    tx,
                    proto,
                    last_areas,
                );
            }
            KeyCode::Char('f') | KeyCode::Char('F') if is_plain_char('f') => {
                activate_overlay_item(0, app, client, tx, proto, last_areas);
            }
            KeyCode::Char('r') | KeyCode::Char('R') if is_plain_char('r') => {
                activate_overlay_item(1, app, client, tx, proto, last_areas);
            }
            KeyCode::Char('b') | KeyCode::Char('B') if is_plain_char('b') => {
                activate_overlay_item(2, app, client, tx, proto, last_areas);
            }
            _ => {}
        },
        Overlay::RollbackConfirm => {
            let step = app.rollback_confirm.as_ref().map(|s| s.step);
            match ev.code {
                KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('K') => {
                    app.overlay_selected = step_index(app.overlay_selected, 3, -1);
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('J') => {
                    app.overlay_selected = step_index(app.overlay_selected, 3, 1);
                }
                KeyCode::Tab => {
                    app.overlay_selected = (app.overlay_selected.min(2) + 1) % 3;
                }
                KeyCode::BackTab => {
                    app.overlay_selected = (app.overlay_selected.min(2) + 2) % 3;
                }
                KeyCode::Enter => {
                    activate_overlay_item(
                        app.overlay_selected.min(2),
                        app,
                        client,
                        tx,
                        proto,
                        last_areas,
                    );
                }
                KeyCode::Char(' ') if step == Some(RollbackConfirmStep::Review) => {
                    if let Some(ref mut state) = app.rollback_confirm {
                        state.include_outside_repo = !state.include_outside_repo;
                    }
                }
                KeyCode::Char('o') | KeyCode::Char('O')
                    if step == Some(RollbackConfirmStep::Review) && is_plain_char('o') =>
                {
                    if let Some(ref mut state) = app.rollback_confirm {
                        state.include_outside_repo = !state.include_outside_repo;
                    }
                }
                KeyCode::Backspace if step == Some(RollbackConfirmStep::ConfirmDestructive) => {
                    return_rollback_to_review(app);
                }
                KeyCode::Char('n') | KeyCode::Char('N') if is_plain_char('n') => {
                    app.close_overlay();
                    app.set_toast("Rollback cancelled");
                }
                _ => {}
            }
        }
        Overlay::DocDiff => match ev.code {
            KeyCode::Up | KeyCode::Char('k') => app.doc_scroll = app.doc_scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => app.doc_scroll = app.doc_scroll.saturating_add(1),
            KeyCode::PageUp => app.doc_scroll = app.doc_scroll.saturating_sub(15),
            KeyCode::PageDown => app.doc_scroll = app.doc_scroll.saturating_add(15),
            KeyCode::Char('c' | 'C') | KeyCode::Char('y') => {
                doc_modal_copy_action(app, proto);
            }
            KeyCode::Char('o') => {
                if !is_effective_remote_session(&app.settings.open_fallback)
                    || !app.settings.open_hook.trim().is_empty()
                {
                    doc_modal_open_external_action(app, proto, tx);
                }
            }
            KeyCode::Char('s') => {
                doc_modal_copy_scp_action(app, proto);
            }
            KeyCode::Char('v') => {
                if matches!(&app.doc_mode, DocViewerMode::Media { kind, .. } if kind == "html") {
                    app.doc_show_html_source = !app.doc_show_html_source;
                    app.doc_scroll = 0;
                }
            }
            _ => {}
        },
        _ => {}
    }
    true
}

/// The keys of an overlay that only shows text.
pub(super) fn scroll_card(app: &mut AppState, code: KeyCode) {
    let max_scroll = app.card_max_scroll.get();
    let cur = app.card_scroll.min(max_scroll);
    app.card_scroll = match code {
        KeyCode::Up => cur.saturating_sub(1),
        KeyCode::Down => cur.saturating_add(1).min(max_scroll),
        KeyCode::PageUp => cur.saturating_sub(6),
        KeyCode::PageDown => cur.saturating_add(6).min(max_scroll),
        KeyCode::Home => 0,
        _ => return,
    };
}
