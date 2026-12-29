//! Results of work the UI started in the background.

use super::*;

impl Ui {
    /// Applies one result to the app state, and lets the team react to it.
    pub(super) fn on_internal(&mut self, msg: InternalMsg) {
        let msg = match msg {
            // The bar of an executor is that of the main session.
            InternalMsg::ForWorker { msg, .. } if matches!(*msg, InternalMsg::Plugin(_)) => *msg,
            msg => msg,
        };
        match msg {
            InternalMsg::Plugin(msg) => {
                self.on_plugin_msg(msg);
            }
            InternalMsg::RunTarget(target) => self.run_target(&target),
            InternalMsg::ClipboardPasted(Ok(ClipboardPayload::Text(s))) => self.on_paste(s),
            InternalMsg::GitInfo {
                cwd,
                branch,
                worktree,
            } => {
                let workers = self.app.team.workers.iter_mut().map(|w| &mut *w.app);
                let workers: Vec<&mut AppState> = workers.filter(|app| app.cwd == cwd).collect();
                for app in workers {
                    (app.git_branch, app.git_worktree) = (branch.clone(), worktree.clone());
                }
                if self.app.cwd == cwd {
                    (self.app.git_branch, self.app.git_worktree) = (branch, worktree);
                }
            }
            msg => {
                let opened = matches!(msg, InternalMsg::SessionReady { .. });
                self.apply_internal(msg);
                if opened {
                    self.warm_harness();
                }
            }
        }
        self.run_team();
        self.run_plugins();
    }

    fn apply_internal(&mut self, msg: InternalMsg) {
        let Self {
            app,
            client,
            tx,
            proto,
            restored_reload_reason,
            hot_reload_on,
            ..
        } = self;
        let ceiling_mode = app.runtime_mode.clone();
        // An executor is a session like the main one, so its results are handled the same way.
        let (app, tx, proto, msg) = match msg {
            InternalMsg::ForWorker { session_id, msg } => {
                if matches!(*msg, InternalMsg::SteerSent { .. }) {
                    app.team.message_arrived(&session_id);
                }
                let Some(worker) = app.team.by_session_mut(&session_id) else {
                    // Clean up late session creation / worktree if the worker was closed while opening.
                    match *msg {
                        InternalMsg::SessionReady { info: Ok(info), .. }
                        | InternalMsg::BridgeReconnected {
                            result: Ok((info, _)),
                            ..
                        } => {
                            close_session(info.session_id, client);
                        }
                        _ => {}
                    }
                    let wt = crate::team::worktree::worktrees_dir().join(&session_id);
                    if crate::team::worktree::is_safe_worktree_path(&wt) && wt.exists() {
                        tokio::spawn(async move {
                            crate::team::worktree::remove_worktree(&wt).await;
                        });
                    }
                    return;
                };
                note_failed_steer(worker, &msg);
                (&mut *worker.app, &worker.tx, &mut worker.proto, *msg)
            }
            msg => (app, &*tx, proto, msg),
        };
        match msg {
            InternalMsg::ForWorker { .. }
            | InternalMsg::Plugin(_)
            | InternalMsg::GitInfo { .. }
            | InternalMsg::RunTarget(_) => {}
            InternalMsg::TeamTick => app.team.timer = None,
            InternalMsg::ReportsUndelivered(reports) => app.team.put_back(reports),
            InternalMsg::WorktreeChecked {
                worker,
                call_id,
                unmerged,
            } => close_checked_worker(app, &worker, call_id, unmerged, client, tx),
            InternalMsg::AnswerIsPrompt { session_id, prompt } => {
                if session_id == app.session_id {
                    app.queued_prompts
                        .insert(0, QueuedPrompt::new(prompt, Vec::new()));
                    send_queued(app, proto, client, tx);
                }
            }
            InternalMsg::ViewedTurns { turns, hidden } => {
                if !app.is_running
                    && turns.len() + hidden >= app.turns.len() + app.hidden_earlier_turns
                {
                    app.turns = turns;
                    app.hidden_earlier_turns = hidden;
                }
            }
            InternalMsg::SessionReady { request, info } => {
                if !app.end_session_request(&request) {
                    close_if_unused(app, info, client);
                    return;
                }
                let info = match info {
                    Ok(info) => info,
                    Err(e) => {
                        show_open_error(app, "Bridge error", e.clone());
                        proto.report_status(
                            OscState::Error,
                            &app.osc_app,
                            None,
                            None,
                            Some(&app.title),
                            Some(&e),
                        );
                        return;
                    }
                };
                let nobody_chooses = app.role == PaneRole::Worker || app.team.without_user;
                if nobody_chooses && !info.ambiguous_models.is_empty() {
                    let names: Vec<_> = info.ambiguous_models.iter().map(|m| &*m.slug).collect();
                    app.open_error = Some(format!("the model could be {}", names.join(", ")));
                    app.session_state = SessionState::Failed;
                    close_session(info.session_id, client);
                    return;
                }
                if app.role == PaneRole::Worker
                    && (is_above(&info.runtime_mode, &app.runtime_mode)
                        || is_above(&info.runtime_mode, &ceiling_mode))
                {
                    // It would be free to do what the orchestrator has to ask for.
                    app.open_error = Some(format!(
                        "{} cannot run in {} mode",
                        app.osc_app, ceiling_mode
                    ));
                    app.session_state = SessionState::Failed;
                    close_session(info.session_id, client);
                    return;
                }
                let has_ambiguous = !info.ambiguous_models.is_empty();
                let amb_json = json!({ "ambiguousModels": info.ambiguous_models });
                apply_session_info(app, info, proto, client, tx, false);
                if app.role == PaneRole::Viewer {
                    show_saved_turns(app);
                    return;
                }
                if app.role == PaneRole::Worker {
                    if app.session_state == SessionState::Failed {
                        close_session(app.session_id.clone(), client);
                        return;
                    }
                    show_saved_turns(app);
                    send_queued(app, proto, client, tx);
                    return;
                }
                sync_team_tools(app, None, client);
                warm_executor(app, client, tx);
                sync_compaction_config(app, client);
                request_drivers_list(app, client, tx, false);
                if let Some(reason) = restored_reload_reason.take() {
                    app.set_toast(format!("Hot-reloaded ({reason})"));
                }
                if has_ambiguous {
                    app.overlay = Overlay::Picker(PickerTab::Model);
                    app.overlay_query.clear();
                    app.overlay_data = amb_json;
                    app.overlay_selected = 0;
                    app.picker_effort = app.effort.clone();
                    app.picker_speed = app.speed.clone();
                    app.picker_orchestrator =
                        normalized_orchestrator_config(app, &app.orchestrator);
                    sync_picker_effort_for_selected(app);
                    app.unlock_first_queued_to_composer();
                    app.set_toast("Multiple models match — choose one");
                } else {
                    send_queued(app, proto, client, tx);
                }
            }
            InternalMsg::BridgeReconnected { request, result } => {
                let was_reloading = app.bridge_reloading || app.bridge_update_pending;
                let was_running = app.is_running;
                if app.reconnecting_request == Some(request.id) {
                    app.reconnecting_bridge = false;
                    app.reconnecting_request = None;
                }
                app.bridge_reloading = false;
                if !app.end_session_request(&request) {
                    close_if_unused(app, result.map(|(info, _)| info), client);
                    return;
                }
                let (info, daemon_info) = match result {
                    Ok(reconnected) => reconnected,
                    Err(e) => {
                        if was_running {
                            fail_active_turn(app, "Lost the connection to the bridge");
                        }
                        app.session_state = SessionState::Failed;
                        show_open_error(app, "Bridge reconnect failed", e);
                        return;
                    }
                };
                if app.role == PaneRole::Worker
                    && (is_above(&info.runtime_mode, &app.runtime_mode)
                        || is_above(&info.runtime_mode, &ceiling_mode))
                {
                    app.open_error = Some(format!(
                        "{} cannot run in {} mode",
                        app.osc_app, ceiling_mode
                    ));
                    app.session_state = SessionState::Failed;
                    close_session(info.session_id, client);
                    return;
                }
                app.bridge_update_pending = false;
                let turn_lost = was_running && !info.is_running;
                if turn_lost {
                    fail_active_turn(app, "The bridge stopped while this turn was running");
                }
                if let Some(di) = daemon_info {
                    app.daemon_pid = di.get("pid").and_then(|v| v.as_u64()).map(|n| n as u32);
                    app.cgroup_memory_bytes = di.get("cgroupMemoryBytes").and_then(|v| v.as_u64());
                    app.daemon_supports_rewind = di
                        .get("supportsRewind")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    app.daemon_supports_bounded_fork = di
                        .get("supportsBoundedFork")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                }
                apply_session_info(app, info, proto, client, tx, false);
                if app.role == PaneRole::Main {
                    sync_team_tools(app, None, client);
                    warm_executor(app, client, tx);
                    sync_compaction_config(app, client);
                    request_drivers_list(app, client, tx, false);
                }
                app.set_toast(if was_reloading {
                    "Bridge hot-reloaded"
                } else {
                    "Reconnected to bridge"
                });
                if !turn_lost {
                    send_queued(app, proto, client, tx);
                }
            }
            InternalMsg::BridgeReloadResult(Ok(reloading_now)) => {
                if !reloading_now {
                    app.bridge_reloading = false;
                    app.bridge_update_pending = true;
                    app.set_toast("Bridge reload queued until turn completes");
                }
            }
            InternalMsg::BridgeReloadResult(Err(e)) => {
                app.bridge_reloading = false;
                app.set_toast(format!("Bridge reload failed: {e}"));
            }
            InternalMsg::SessionSwitched {
                request,
                info,
                label,
                resume,
            } => {
                if !app.end_session_request(&request) {
                    close_if_unused(app, info, client);
                    return;
                }
                let info = match info {
                    Ok(info) => info,
                    Err(e) => {
                        app.team.leaving = false;
                        if app.conn_status == "Connecting" {
                            app.conn_status = if app.session_state == SessionState::Live {
                                "Connected".into()
                            } else {
                                "Error".into()
                            };
                        }
                        app.set_toast(format!("Could not switch session: {e}"));
                        return;
                    }
                };
                // Sending what was queued for one conversation to another is the user's call.
                let resumed = matches!(
                    resume,
                    Some(PendingResumeState::Loaded { .. } | PendingResumeState::Resumed { .. })
                );
                let mut restored_prompt = false;
                let mut restored_atts = false;
                let mut restored_usage: (Option<u64>, Option<u64>) = (None, None);
                if let Some(r) = resume {
                    match r {
                        PendingResumeState::Forked { old_session_id } => {
                            match history::copy_session_turns(
                                app.session_owner.as_deref(),
                                &old_session_id,
                                &info.session_id,
                                app.hidden_earlier_turns,
                            ) {
                                Ok(new_lease) => {
                                    app.session_owner = Some(new_lease);
                                }
                                Err(e) => {
                                    app.team.leaving = false;
                                    close_session(info.session_id, client);
                                    app.set_toast(format!(
                                        "Could not copy session history for fork: {e}"
                                    ));
                                    return;
                                }
                            }
                        }
                        PendingResumeState::SwitchHarness { old_session_id } => {
                            if info.session_id != old_session_id {
                                match history::migrate_session_id(
                                    app.session_owner.as_deref(),
                                    &old_session_id,
                                    &info.session_id,
                                ) {
                                    Ok(new_lease) => {
                                        new_lease.note_durable_turns(
                                            app.hidden_earlier_turns + app.turns.len(),
                                        );
                                        app.session_owner = Some(new_lease);
                                    }
                                    Err(e) => {
                                        app.team.leaving = false;
                                        close_session(info.session_id, client);
                                        app.set_toast(format!(
                                            "Could not migrate session history: {e}"
                                        ));
                                        return;
                                    }
                                }
                            }
                        }
                        PendingResumeState::Resumed {
                            turns,
                            hidden,
                            owner_lease,
                            title,
                            used_tokens,
                            context_window,
                        } => {
                            app.turns = turns;
                            app.hidden_earlier_turns = hidden;
                            app.session_owner = Some(owner_lease);
                            app.expanded_tools.clear();
                            app.focused_turn = None;
                            app.scroll_offset = 0;
                            app.title = title;
                            app.follow_tail = true;
                            restored_usage = (used_tokens, context_window);
                            proto.set_title(&app.title);
                        }
                        PendingResumeState::Loaded {
                            turns,
                            hidden,
                            title,
                            used_tokens,
                            context_window,
                            restore_prompt,
                            restore_attachments,
                        } => {
                            app.turns = turns;
                            app.hidden_earlier_turns = hidden;
                            app.expanded_tools.clear();
                            app.focused_turn = None;
                            app.scroll_offset = 0;
                            app.title = title;
                            app.follow_tail = true;
                            restored_usage = (used_tokens, context_window);
                            proto.set_title(&app.title);
                            (restored_prompt, restored_atts) = restore_turn_into_composer(
                                app,
                                restore_prompt,
                                restore_attachments,
                            );
                        }
                    }
                }
                app.message_action_target = None;
                app.rollback_confirm = None;
                if matches!(
                    app.overlay,
                    Overlay::MessageActions | Overlay::RollbackConfirm
                ) {
                    app.close_overlay();
                }
                cleanup_active_hooks(app, tx);
                let left = app.session_id.clone();
                apply_session_info(app, info, proto, client, tx, true);
                if !left.is_empty() && left != app.session_id {
                    close_session(left, client);
                }
                if app.used_tokens.is_none() {
                    app.used_tokens = restored_usage.0;
                }
                if app.context_window.is_none() {
                    app.context_window = restored_usage.1;
                }
                if resumed {
                    adopt_team(app, client, tx);
                }
                sync_team_tools(app, None, client);
                warm_executor(app, client, tx);
                sync_compaction_config(app, client);
                persist_session(app);
                let note = composer_restore_toast_suffix(restored_prompt, restored_atts);
                app.set_toast(format!("{label}{note}"));
                if !resumed {
                    send_queued(app, proto, client, tx);
                } else if !app.queued_prompts.is_empty() {
                    app.set_toast(format!("{label} — Enter sends the queued message here"));
                }
            }
            InternalMsg::DaemonInfo(info) => {
                app.daemon_pid = info.get("pid").and_then(|v| v.as_u64()).map(|n| n as u32);
                app.cgroup_memory_bytes = info.get("cgroupMemoryBytes").and_then(|v| v.as_u64());
                app.daemon_supports_rewind = info
                    .get("supportsRewind")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                app.daemon_supports_bounded_fork = info
                    .get("supportsBoundedFork")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let supports_reload = info
                    .get("supportsReload")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !supports_reload
                    && *hot_reload_on
                    && !app.legacy_daemon_reload_pending
                    && !app.reconnecting_bridge
                    && !app.bridge_reloading
                {
                    app.legacy_daemon_reload_pending = true;
                    app.bridge_update_pending = true;
                    if app.is_running || !app.pending_requests.is_empty() {
                        app.set_toast("Upgrading bridge daemon when idle…");
                    }
                }
            }
            InternalMsg::SlashList { seq, items } => {
                if seq == app.slash_seq {
                    if let Some(q) = app.current_slash_query() {
                        app.slash_popup = build_slash_popup_items(q, &app.plugins, &items);
                        app.popup_selected = 0;
                    }
                }
            }
            InternalMsg::FilesList { seq, files } => {
                if seq == app.files_seq && app.current_at_query().is_some() {
                    app.at_popup = files
                        .into_iter()
                        .map(|f| PopupItem {
                            label: f.clone(),
                            value: f,
                            description: None,
                            badge: Some("file".into()),
                        })
                        .collect();
                    app.popup_selected = 0;
                }
            }
            InternalMsg::ModelUpdated { session_id, .. }
            | InternalMsg::ModeUpdated { session_id, .. }
            | InternalMsg::TurnError { session_id, .. }
                if session_id != app.session_id => {}
            InternalMsg::ModelUpdated {
                session_id: _,
                value: v,
                show_toast,
                toast_override,
            } => {
                let prev_model = app.model.clone();
                if let Some(m) = v.get("model").and_then(|x| x.as_str()) {
                    app.model = m.to_string();
                }
                if let Some(mn) = v.get("modelName") {
                    app.model_name = mn.as_str().map(String::from);
                }
                if let Some(e) = v.get("effort") {
                    app.effort = e.as_str().map(String::from);
                }
                if let Some(s) = v.get("speed") {
                    app.speed = s.as_str().map(String::from);
                }
                if let Some(orch) = v.get("orchestrator") {
                    if !orch.is_null() {
                        if let Ok(parsed) =
                            serde_json::from_value::<OrchestratorConfig>(orch.clone())
                        {
                            app.orchestrator = parsed;
                        }
                    }
                }
                if let Some(desc) = v.get("optionDescriptors") {
                    if let Ok(parsed) = serde_json::from_value(desc.clone()) {
                        app.option_descriptors = parsed;
                    }
                }
                if let Some(amb) = v.get("ambiguousModels").and_then(|x| x.as_array()) {
                    if !amb.is_empty() {
                        app.overlay = Overlay::Picker(PickerTab::Model);
                        app.overlay_query.clear();
                        app.overlay_data = json!({ "ambiguousModels": amb });
                        app.overlay_selected = 0;
                        app.picker_effort = app.effort.clone();
                        app.picker_speed = app.speed.clone();
                        app.picker_orchestrator =
                            normalized_orchestrator_config(app, &app.orchestrator);
                        sync_picker_effort_for_selected(app);
                    }
                }
                if app.model != prev_model {
                    app.auto_compact_threshold = None;
                    app.context_window = None;
                }
                persist_session(app);
                persist_last_config(app);
                sync_herdr_resume(app, proto);
                if let Some(custom_toast) = toast_override {
                    app.set_toast(custom_toast);
                } else if show_toast || app.model != prev_model {
                    let live = v
                        .get("appliedLive")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    let label = {
                        let name = app.effective_model_name();
                        if !name.is_empty() {
                            name
                        } else {
                            app.effective_model_slug()
                        }
                    };
                    if !label.is_empty() {
                        app.set_toast(format!(
                            "Model → {label}{}",
                            if live { " (live)" } else { " (next turn)" }
                        ));
                    }
                }
            }
            InternalMsg::ModeUpdated { seq, value, .. } => mode_updated(app, seq, &value, proto),
            InternalMsg::HarnessModels { driver, result } => {
                apply_harness_models(app, driver, result);
            }
            InternalMsg::DriversListed(res) => {
                app.drivers_loading = false;
                if let Ok(drivers) = res {
                    app.configured_harnesses = Some(drivers);
                    if app.overlay == Overlay::Picker(PickerTab::Harness) {
                        let items = filtered_harnesses_for_app(app, &app.overlay_query);
                        if app.overlay_query.is_empty() {
                            app.overlay_selected = items
                                .iter()
                                .position(|(k, _, _)| *k == app.picker_driver())
                                .unwrap_or(0);
                        } else if !items.is_empty() {
                            app.overlay_selected =
                                app.overlay_selected.min(items.len().saturating_sub(1));
                        } else {
                            app.overlay_selected = 0;
                        }
                    }
                    app.tell_plugins("harnesses.updated", Value::Null);
                }
            }
            InternalMsg::StatusInfo { daemon, auth } => {
                if let Some(ref d) = daemon {
                    app.daemon_pid = d.get("pid").and_then(|v| v.as_u64()).map(|n| n as u32);
                    app.cgroup_memory_bytes = d.get("cgroupMemoryBytes").and_then(|v| v.as_u64());
                }
                if app.overlay == Overlay::Status {
                    app.overlay_data = json!({
                        "daemon": daemon.unwrap_or(Value::Null),
                        "auth": auth.unwrap_or(Value::Null),
                    });
                }
            }
            InternalMsg::AuthResult(res) => match res {
                Ok(v) => {
                    if v.get("ok").and_then(|x| x.as_bool()) == Some(false) {
                        let msg = v
                            .get("message")
                            .and_then(|x| x.as_str())
                            .unwrap_or("Authentication action unavailable");
                        app.set_toast(msg);
                    } else if let Some(state) = v.get("state") {
                        handle_auth_updated_event(state, app, proto, client, tx);
                    }
                }
                Err(e) => {
                    app.active_auth_flow_id = None;
                    app.set_toast(format!("Auth failed: {e}"));
                }
            },
            InternalMsg::RewindDone { request, .. } if !app.end_session_request(&request) => {}
            InternalMsg::RewindDone {
                request: _,
                turns,
                restore_prompt,
                rollback_files,
                result,
            } => match result {
                Ok(v) if v.get("ok").and_then(|x| x.as_bool()) != Some(false) => {
                    let native_thread_id = v
                        .get("nativeThreadId")
                        .map(|nt_val| nt_val.as_str().map(String::from));
                    let reseeded = v.get("reseeded").and_then(|x| x.as_bool()) == Some(true);
                    let files_ok = v.get("filesOk").and_then(|x| x.as_bool()) != Some(false);
                    let daemon_msg = v.get("message").and_then(|x| x.as_str());
                    apply_rewind_with_outcome(
                        app,
                        turns,
                        restore_prompt,
                        native_thread_id,
                        reseeded,
                        false,
                        rollback_files,
                        files_ok,
                        daemon_msg,
                    );
                }
                Ok(v) => {
                    app.pending_quick_return = None;
                    let fallback = if rollback_files {
                        "Rollback failed"
                    } else {
                        "Rewind failed"
                    };
                    let msg = v
                        .get("message")
                        .and_then(|x| x.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(crate::ui::text::sanitize_terminal_text)
                        .unwrap_or_else(|| fallback.into());
                    app.set_toast(msg);
                }
                Err(e) => {
                    app.pending_quick_return = None;
                    let prefix = if rollback_files {
                        "Rollback failed"
                    } else {
                        "Rewind failed"
                    };
                    app.set_toast(format!(
                        "{prefix}: {}",
                        crate::ui::text::sanitize_terminal_text(&e)
                    ));
                }
            },
            InternalMsg::McpList(res) => {
                if app.overlay == Overlay::Mcp {
                    match res {
                        Ok(v) => app.overlay_data = v,
                        Err(e) => {
                            app.overlay_data = json!({ "servers": [] });
                            app.set_toast(format!("MCP error: {e}"));
                        }
                    }
                }
            }
            InternalMsg::RulesList(list) => show_rules(app, list),
            InternalMsg::RuleToggled {
                id,
                enabled,
                result,
            } => on_rule_toggled(app, &id, enabled, result),
            InternalMsg::SkillsList(res) => {
                app.skills_busy = None;
                if app.overlay == Overlay::Skills {
                    match res {
                        Ok(v) => {
                            if let Some(arr) = v.get("autoDeduped").and_then(|x| x.as_array()) {
                                if !arr.is_empty() {
                                    let names: Vec<&str> =
                                        arr.iter().filter_map(|x| x.as_str()).collect();
                                    app.set_toast(format!(
                                        "Auto-deduped {} duplicate skill{} → .agents ({})",
                                        names.len(),
                                        if names.len() == 1 { "" } else { "s" },
                                        names.join(", ")
                                    ));
                                }
                            }
                            app.overlay_data = v;
                            let len = filtered_skill_views(app).len();
                            if len == 0 {
                                app.overlay_selected = 0;
                            } else if app.overlay_selected >= len {
                                app.overlay_selected = len - 1;
                            }
                        }
                        Err(e) => {
                            app.overlay_data = json!({ "skills": [] });
                            app.set_toast(format!("Skills error: {e}"));
                        }
                    }
                }
            }
            InternalMsg::SkillsActionDone(res) => {
                app.skills_busy = None;
                match res {
                    Ok(v) => {
                        let msg = v
                            .get("message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("Done")
                            .to_string();
                        if app.overlay == Overlay::Skills && v.get("skills").is_some() {
                            app.overlay_data = v;
                            let len = filtered_skill_views(app).len();
                            if len == 0 {
                                app.overlay_selected = 0;
                            } else if app.overlay_selected >= len {
                                app.overlay_selected = len - 1;
                            }
                        }
                        app.set_toast(msg);
                    }
                    Err(e) => app.set_toast(format!("Skill action failed: {e}")),
                }
            }
            InternalMsg::SkillsCheckDone(res) => {
                app.skills_busy = None;
                match res {
                    Ok(v) => {
                        let checked = v.get("checkedCount").and_then(|n| n.as_u64()).unwrap_or(0);
                        let outdated = v.get("outdatedCount").and_then(|n| n.as_u64()).unwrap_or(0);
                        if app.overlay == Overlay::Skills && v.get("skills").is_some() {
                            app.overlay_data = v;
                        }
                        if checked == 0 {
                            app.set_toast("No remote-tracked skills found to check");
                        } else if outdated > 0 {
                            app.set_toast(format!(
                        "Checked {checked} tracked skill(s): {outdated} update(s) available (press u)"
                    ));
                        } else {
                            app.set_toast(format!("All {checked} tracked skill(s) are up to date"));
                        }
                    }
                    Err(e) => app.set_toast(format!("Update check failed: {e}")),
                }
            }
            InternalMsg::CompactAnswered {
                session_id,
                begun,
                message,
            } => {
                if session_id != app.session_id {
                    return;
                }
                app.set_toast(message);
                // Once the user has stopped it, the queue waits as after a stopped turn.
                if !begun && app.activity == ActivityState::Compacting {
                    end_compaction(app);
                    send_queued(app, proto, client, tx);
                }
            }
            InternalMsg::ClipboardPasted(res) => match res {
                Ok(ClipboardPayload::Files(paths)) if matches!(app.overlay, Overlay::None) => {
                    attach_paths_with_toast(app, paths)
                }
                Ok(ClipboardPayload::Image { bytes, mime })
                    if matches!(app.overlay, Overlay::None) =>
                {
                    let max_edge = crate::state::settings::clamp_attachment_max_edge_px(
                        app.settings.attachment_max_edge_px,
                    );
                    match attach_clipboard_image_bytes_with_max_edge(
                        &bytes,
                        &mime,
                        &app.attachments,
                        max_edge,
                    ) {
                        Ok(att) => {
                            let msg =
                                format!("Attached {} ({})", att.name, format_bytes(att.size_bytes));
                            app.attachments.push(att);
                            app.set_toast(msg);
                        }
                        Err(e) => app.set_toast(e),
                    }
                }
                Ok(ClipboardPayload::Files(_) | ClipboardPayload::Image { .. }) => {}
                Ok(ClipboardPayload::Text(mut s)) => {
                    if matches!(app.overlay, Overlay::None) {
                        if paste_into_request(app, &s) {
                            unsafe { s.as_bytes_mut().fill(0) };
                        } else {
                            handle_smart_text_paste(app, &s);
                        }
                    }
                }
                Err(e) => app.set_toast(e),
            },
            InternalMsg::ItemDetail {
                item_id,
                input,
                output,
                diff,
            } => {
                for turn in app.turns.iter_mut().rev() {
                    if let Some(tool) = turn.tools.iter_mut().find(|t| t.id == item_id) {
                        if input.is_some() {
                            tool.expanded_input = input;
                        }
                        if output.is_some() {
                            tool.expanded_output = output;
                        }
                        if diff.is_some() {
                            tool.expanded_diff = diff;
                        }
                        break;
                    }
                }
            }
            InternalMsg::Toast(m) => app.set_toast(m),
            InternalMsg::SteerSent {
                session_id,
                message_id,
                seq,
            } => {
                if session_id == app.session_id {
                    for turn in app.turns.iter_mut().rev() {
                        if let Some(crate::state::app::WorkTimelineEntry::Steer {
                            status, ..
                        }) = turn.work_timeline.iter_mut().rev().find(|e| {
                            matches!(
                                e,
                                crate::state::app::WorkTimelineEntry::Steer { id, .. }
                                    if id == &message_id
                            )
                        }) {
                            if status == "sending" {
                                *status = "sent".into();
                            }
                            if let Some(s) = seq {
                                turn.update_steer_seq(&message_id, s);
                            }
                            break;
                        }
                    }
                    // It would get the message only after its calls.
                    app.team.answer_calls_now();
                    app.set_toast("Steer sent");
                }
            }
            InternalMsg::SteerFailed {
                session_id,
                message_id,
                prompt,
                error,
            } => {
                if session_id != app.session_id {
                    for att in prompt.attachments {
                        cleanup_unsent_attachment(&att);
                    }
                    return;
                }
                let mut removed_from_completed = false;
                let mut removed_from_turn = false;
                for turn in app.turns.iter_mut().rev() {
                    if turn.remove_steer(&message_id).is_some() {
                        removed_from_turn = true;
                        removed_from_completed = turn.completed;
                        break;
                    }
                }
                let removed_from_active = app
                    .active_steers
                    .iter()
                    .position(|(id, _)| id == &message_id)
                    .map(|idx| app.active_steers.remove(idx))
                    .is_some();
                if !removed_from_turn && !removed_from_active {
                    // Already handled (e.g. re-queued by a `steer.updated` cancelled event).
                    return;
                }
                if removed_from_completed {
                    persist_session(app);
                }
                if app.is_running {
                    app.queued_prompts.insert(0, prompt);
                    app.set_toast(format!("Steer failed (kept queued): {error}"));
                } else if !app.session_id.is_empty() {
                    dispatch_turn_with_attachments(
                        prompt.text,
                        prompt.attachments,
                        app,
                        proto,
                        client,
                        tx,
                    );
                } else {
                    app.queued_prompts.insert(0, prompt);
                    app.set_toast(format!("Steer failed: {error}"));
                }
            }
            InternalMsg::EarlierTurnsLoaded {
                session_id,
                range,
                turns,
            } => match turns {
                Ok(turns) => {
                    if app.session_id == session_id {
                        app.history_prefetch_in_flight = false;
                    }
                    apply_earlier_turns_loaded(app, &session_id, range, turns);
                }
                // The request stays in flight, or scrolling would repeat it on every frame.
                Err(e) => app.set_toast(format!("Could not load earlier turns: {e}")),
            },
            InternalMsg::RunSlash(cmd) => {
                execute_slash_shortcut(&cmd, app, proto, client, tx);
            }
            InternalMsg::TurnResumed { mode } => {
                if mode == "fallback" {
                    app.activity_detail = Some("Continuing (fallback)...".into());
                }
            }
            InternalMsg::OpenHookDone {
                req,
                is_remote,
                opened,
            } => {
                if opened {
                    let label = req.title.as_deref().unwrap_or(&req.target);
                    app.set_toast(format!("Opened via hook: {}", truncate_display(label, 52)));
                } else if matches!(app.overlay, Overlay::None | Overlay::DocDiff) {
                    open_without_hook(req, app, proto, is_remote);
                } else {
                    let label = req.title.as_deref().unwrap_or(&req.target);
                    app.set_toast(format!(
                        "Open hook declined: {}",
                        truncate_display(label, 48)
                    ));
                }
            }
            InternalMsg::TaskHookFailed {
                id,
                is_subagent,
                remove_active_hook,
                error,
            } => {
                clear_failed_task_hook(&id, is_subagent, remove_active_hook, app);
                if matches!(app.overlay, Overlay::None) {
                    open_without_task_hook(&id, is_subagent, app, client, tx);
                }
                app.set_toast(format!("Hook failed: {error}"));
            }
            InternalMsg::SubagentPaneState { id, open } => {
                if open {
                    if app.subagents.iter().any(|s| s.id == id) {
                        app.open_subagent_panes.insert(id);
                    }
                } else {
                    app.open_subagent_panes.remove(&id);
                }
            }
            InternalMsg::DiffReady(diff) => {
                if app.overlay == Overlay::DocDiff && app.doc_mode == DocViewerMode::Diff {
                    app.doc_content = diff;
                }
            }
            InternalMsg::TurnError {
                session_id: _,
                prompt,
                error: e,
            } => handle_turn_error(app, prompt, e, proto, client, tx),
            InternalMsg::SubagentStopResult {
                session_id,
                subagent_id,
                title,
                ok,
                clear_local,
                error,
            } => {
                if clear_local && session_id == app.session_id {
                    let cleared_sa =
                        if let Some(sa) = app.subagents.iter_mut().find(|s| s.id == subagent_id) {
                            if sa.is_active() {
                                sa.status = "cancelled".into();
                                sa.activity = None;
                            }
                            Some(sa.clone())
                        } else {
                            None
                        };
                    if let Some(sa) = cleared_sa {
                        sync_subagent_hook_lifecycle(app, &sa, tx);
                    }
                    proto.report_subagent(&subagent_id, OscState::Clear, &app.osc_app, None, None);
                }
                if ok {
                    app.set_toast(format!("Stopped subagent: {title}"));
                } else if clear_local {
                    app.set_toast(format!("Cleared stale subagent: {title}"));
                } else {
                    app.set_toast(error.unwrap_or_else(|| "unable to stop subagent".into()));
                }
            }
        }
    }
}

/// Closes a session that opened after the user had moved on to another one.
fn close_if_unused(app: &AppState, info: Result<SessionInfo, String>, client: &BridgeClient) {
    if let Some(info) = info.ok().filter(|i| i.session_id != app.session_id) {
        close_session(info.session_id, client);
    }
}

pub(super) fn close_session(session_id: String, client: &BridgeClient) {
    let client = client.clone();
    tokio::spawn(async move {
        let params = json!({ "sessionId": session_id });
        let _ = client.call("session.close", Some(params)).await;
    });
}
