//! Key presses that no overlay or pending request took.

use super::*;

impl Ui {
    /// Handles one key press.
    pub(super) fn on_key(&mut self, kev: KeyEvent) {
        self.on_screen(|ui| match ui.app.role {
            PaneRole::Main => ui.on_main_key(kev),
            _ => ui.on_viewer_key(kev),
        });
        self.warm_harness();
        self.run_team();
        self.run_plugins();
    }

    fn on_main_key(&mut self, kev: KeyEvent) {
        let Self {
            app,
            client,
            tx,
            proto,
            keybindings,
            areas: last_areas,
            editor_requested,
            ..
        } = self;
        if matches!(app.overlay, Overlay::Picker(_)) {
            let action =
                keybindings.match_action(kev, &app.settings.shortcuts, &app.plugins.commands);
            if run_picker_shortcut(app, action, client, tx) {
                return;
            }
        }
        if overlay_accepts_text_paste(app)
            && keybindings.match_action(kev, &app.settings.shortcuts, &app.plugins.commands)
                == Some(Action::PasteImage)
        {
            spawn_smart_clipboard_paste(tx);
            return;
        }
        // An open overlay covers the request.
        if handle_overlay_key(kev, app, client, tx, proto, last_areas)
            || handle_pending_request_key(kev, app, client, tx)
        {
            return;
        }
        if app.pending_ctrl_x {
            app.pending_ctrl_x = false;
            if matches!(kev.code, KeyCode::Char('e') | KeyCode::Char('E'))
                && !kev.modifiers.intersects(KeyModifiers::ALT)
            {
                *editor_requested = true;
                return;
            }
        }
        if let Some(action) =
            keybindings.match_action(kev, &app.settings.shortcuts, &app.plugins.commands)
        {
            self.run_action(action, kev.modifiers.contains(KeyModifiers::SHIFT));
            return;
        }

        // Popup navigation: Tab autocompletes & dismisses; Enter submits directly,
        // or first completes the name of a `//` command.
        if !app.slash_popup.is_empty() || !app.at_popup.is_empty() {
            let len = if !app.slash_popup.is_empty() {
                app.slash_popup.len()
            } else {
                app.at_popup.len()
            };
            match kev.code {
                KeyCode::Up => {
                    if app.popup_selected > 0 {
                        app.popup_selected -= 1;
                    }
                    return;
                }
                KeyCode::Down => {
                    if app.popup_selected + 1 < len {
                        app.popup_selected += 1;
                    }
                    return;
                }
                KeyCode::Tab => {
                    apply_popup_item(app.popup_selected, app);
                    return;
                }
                KeyCode::Enter if enter_picks_harness_command(app) => {
                    apply_popup_item(app.popup_selected, app);
                    return;
                }
                _ => {}
            }
        }

        let has_word_mod = kev
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let has_shift = kev.modifiers.contains(KeyModifiers::SHIFT);
        match kev.code {
            KeyCode::Enter => {
                app.slash_seq = app.slash_seq.wrapping_add(1);
                app.files_seq = app.files_seq.wrapping_add(1);
                if app.composer_text.trim().is_empty() && app.attachments.is_empty() {
                    send_first_queued(app, proto, client, tx);
                    return;
                }
                let raw_text = app.composer_text.clone();
                let pasted_blocks = app.pasted_blocks.clone();
                let text = app.resolve_composer_text_for_send();
                app.clear_composer();
                let command = is_local_slash(text.trim(), &app.plugins);
                let waits = app.is_running
                    || app.activity == ActivityState::Compacting
                    || match app.session_state {
                        SessionState::Live => false,
                        SessionState::Opening => true,
                        // Commands can get out of this state, e.g. by switching harness.
                        SessionState::Failed => !command,
                    };
                if waits && !is_immediate_local_slash(text.trim(), &app.plugins) {
                    let attachments = if command {
                        Vec::new()
                    } else {
                        std::mem::take(&mut app.attachments)
                    };
                    let prompt = QueuedPrompt {
                        text,
                        raw_text,
                        pasted_blocks,
                        attachments,
                    };
                    if app.session_state == SessionState::Live {
                        app.queued_prompts.push(prompt);
                        app.set_toast("Locked in bar — Enter steer · Esc edit · waits otherwise");
                    } else {
                        queue_until_ready(prompt, app, client, tx);
                    }
                } else {
                    dispatch_turn(text, app, proto, client, tx);
                }
                return;
            }
            KeyCode::Tab => {
                if let Some(ghost) = app.prompt_suggestion.take() {
                    app.insert_str(&ghost);
                }
            }
            KeyCode::Backspace if has_word_mod => {
                app.delete_word_backward();
                app.last_typed_at = Some(Instant::now());
            }
            KeyCode::Backspace => {
                app.backspace();
                app.last_typed_at = Some(Instant::now());
            }
            KeyCode::Delete if has_word_mod => {
                app.delete_word_forward();
                app.last_typed_at = Some(Instant::now());
            }
            KeyCode::Delete => {
                app.delete_forward();
                app.last_typed_at = Some(Instant::now());
            }
            KeyCode::Left if has_word_mod => app.move_cursor_word_left(has_shift),
            KeyCode::Right if has_word_mod => app.move_cursor_word_right(has_shift),
            KeyCode::Home if kev.modifiers.contains(KeyModifiers::CONTROL) => {
                app.move_cursor_doc_start(has_shift)
            }
            KeyCode::End if kev.modifiers.contains(KeyModifiers::CONTROL) => {
                app.move_cursor_doc_end(has_shift)
            }
            KeyCode::Left if has_shift => app.move_cursor_left_selecting(),
            KeyCode::Right if has_shift => app.move_cursor_right_selecting(),
            KeyCode::Home if has_shift => app.move_cursor_home_selecting(),
            KeyCode::End if has_shift => app.move_cursor_end_selecting(),
            KeyCode::Left => app.move_cursor_left(),
            KeyCode::Right => app.move_cursor_right(),
            KeyCode::Home => app.move_cursor_home(),
            KeyCode::End => app.move_cursor_end(),
            KeyCode::Char('w' | 'W') if kev.modifiers == KeyModifiers::CONTROL => {
                app.delete_word_backward();
                app.last_typed_at = Some(Instant::now());
            }
            KeyCode::Char('k' | 'K') if kev.modifiers == KeyModifiers::CONTROL => {
                app.kill_to_line_end();
                app.last_typed_at = Some(Instant::now());
            }
            KeyCode::Char('e' | 'E') if kev.modifiers == KeyModifiers::CONTROL => {
                app.move_cursor_end();
            }
            KeyCode::PageUp => {
                app.follow_tail = false;
                app.scroll_offset = app.scroll_offset.saturating_add(10);
            }
            KeyCode::PageDown => {
                app.scroll_offset = app.scroll_offset.saturating_sub(10);
                if app.scroll_offset == 0 {
                    app.follow_tail = true;
                }
            }
            KeyCode::Up => {
                let text_w = last_areas
                    .as_ref()
                    .map(|a| a.composer_text_rect.width.max(1) as usize)
                    .unwrap_or(60);
                handle_composer_vertical_key(
                    app,
                    text_w,
                    true,
                    kev.modifiers.contains(KeyModifiers::SHIFT),
                );
            }
            KeyCode::Down => {
                let text_w = last_areas
                    .as_ref()
                    .map(|a| a.composer_text_rect.width.max(1) as usize)
                    .unwrap_or(60);
                handle_composer_vertical_key(
                    app,
                    text_w,
                    false,
                    kev.modifiers.contains(KeyModifiers::SHIFT),
                );
            }
            KeyCode::Char(c)
                if !kev.modifiers.contains(KeyModifiers::CONTROL)
                    && !kev.modifiers.contains(KeyModifiers::ALT) =>
            {
                app.insert_str(&c.to_string());
                app.last_typed_at = Some(Instant::now());
            }
            _ => {}
        }

        // A prompt from the history opens no popup, or Up and Down would move in that instead.
        if matches!(kev.code, KeyCode::Up | KeyCode::Down) {
            app.slash_popup.clear();
            app.at_popup.clear();
            return;
        }
        refresh_slash_popup(app, client, tx);

        // Refresh `@` file popup via sequence-guarded bridge call
        if let Some(q) = app.current_at_query() {
            let qs = q.to_string();
            app.files_seq = app.files_seq.wrapping_add(1);
            let seq = app.files_seq;
            let c = client.clone();
            let cwd_c = app.cwd.clone();
            let txc = tx.clone();
            tokio::spawn(async move {
                if let Ok(v) = c
                    .call(
                        "workspace.files",
                        Some(json!({ "cwd": cwd_c, "query": qs })),
                    )
                    .await
                {
                    let files = v
                        .get("files")
                        .and_then(|x| x.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|s| s.as_str().map(String::from))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let _ = txc.send(InternalMsg::FilesList { seq, files });
                }
            });
        } else {
            app.at_popup.clear();
        }
    }

    /// Runs what a click in the bar stands for.
    pub(super) fn run_target(&mut self, target: &str) {
        if let Some(action) = action_from_target_id(target) {
            self.run_action(action, false);
        }
    }

    fn run_action(&mut self, action: Action, with_shift: bool) {
        let Self {
            app,
            client,
            tx,
            proto,
            areas: last_areas,
            editor_requested,
            ..
        } = self;
        match action {
            Action::Quit if app.composer_text.is_empty() && app.attachments.is_empty() => {
                request_quit(app);
            }
            Action::CopyOrCancel => {
                if let Some(n) = copy_active_selection(app, last_areas, proto) {
                    app.set_toast(format!("Copied {n} char{}", if n == 1 { "" } else { "s" }));
                } else if !with_shift {
                    if !app.composer_text.is_empty() {
                        app.clear_composer();
                    } else if !app.attachments.is_empty() {
                        for att in app.attachments.drain(..) {
                            cleanup_unsent_attachment(&att);
                        }
                    } else {
                        request_quit(app);
                    }
                }
            }
            Action::CutSelection => {
                if let Some(sel) = app.selected_composer_text() {
                    let n = sel.chars().count();
                    copy_text_everywhere(&sel, proto);
                    app.delete_composer_selection();
                    app.set_toast(format!("Cut {n} char{}", if n == 1 { "" } else { "s" }));
                } else {
                    app.pending_ctrl_x = true;
                    app.set_toast("Ctrl+X… press Ctrl+E to open $EDITOR");
                }
            }
            Action::InsertNewline => {
                app.insert_str("\n");
            }
            Action::OpenEditor => {
                *editor_requested = true;
            }
            Action::ToggleFoldAll => toggle_expand_all(app, client, tx),
            Action::ToggleTurnFold => {
                if let Some(t_idx) = app.focused_turn.or_else(|| app.turns.len().checked_sub(1)) {
                    toggle_turn_fold(app, t_idx, client, tx);
                }
            }
            Action::StashDraft => stash_or_restore_draft(app),
            Action::SelectAll => app.select_all_composer(),
            Action::PasteImage => spawn_smart_clipboard_paste(tx),
            Action::PrevPrompt => {
                let prompts = last_areas
                    .as_ref()
                    .map(|a| a.prompt_indices.as_slice())
                    .unwrap_or(&[]);
                app.jump_to_prev_prompt(prompts);
            }
            Action::NextPrompt => {
                let prompts = last_areas
                    .as_ref()
                    .map(|a| a.prompt_indices.as_slice())
                    .unwrap_or(&[]);
                app.jump_to_next_prompt(prompts);
            }
            Action::InterruptOrClose => {
                if !app.slash_popup.is_empty() || !app.at_popup.is_empty() {
                    app.slash_popup.clear();
                    app.at_popup.clear();
                } else if app.has_selection() {
                    app.clear_selection();
                } else if !app.queued_prompts.is_empty() {
                    if app.unlock_first_queued_to_composer() {
                        app.set_toast("Unlocked queued message for editing");
                    }
                } else if !app.is_running && app.pending_recovery.is_some() {
                    cancel_pending_recovery(app, client);
                } else if !app.is_running
                    && (app.open_bg_task_id.is_some() || app.open_subagent_id.is_some())
                {
                    app.close_bg_terminal();
                } else if (app.is_running || app.activity == ActivityState::Compacting)
                    && !app.session_id.is_empty()
                {
                    arm_or_interrupt_active_turn(app, client);
                }
            }
            Action::OpenHarness => {
                open_harness_switcher(app, client, tx);
            }
            Action::OpenModel => open_model_or_team_picker(app, client, tx),
            Action::OpenHelp => {
                app.overlay = Overlay::Help;
                app.overlay_query.clear();
                app.overlay_selected = 0;
            }
            Action::CycleEffort => cycle_effort(app, client, tx),
            Action::ToggleFast => cycle_speed(app, client, tx),
            Action::CycleMode => cycle_mode(app),
            Action::OpenFind => {
                app.overlay = Overlay::Find;
                app.overlay_query.clear();
                app.find_matches.clear();
                app.find_idx = 0;
            }
            Action::OpenTurnJump => {
                app.overlay = Overlay::TurnJump;
                app.overlay_query.clear();
                app.overlay_selected = 0;
            }
            Action::OpenDocDiff => open_diff_viewer(app, tx),
            Action::ToggleBgTerminal => {
                toggle_bg_terminal_action(app, client, tx);
            }
            Action::SlashCommand(cmd) => {
                execute_slash_shortcut(&cmd, app, proto, client, tx);
            }
            _ => {}
        }
    }

    /// Puts pasted text where the user is typing.
    pub(super) fn on_paste(&mut self, pasted: String) {
        self.on_screen(|ui| ui.paste(pasted));
        self.warm_harness();
    }

    fn paste(&mut self, pasted: String) {
        let Self {
            app,
            areas: last_areas,
            ..
        } = self;
        if overlay_accepts_text_paste(app) {
            let clean = sanitize_terminal_text(&pasted).replace(['\n', '\r'], " ");
            if app.overlay == Overlay::Settings && app.settings_editing_text.is_some() {
                insert_into_edit(app, &clean);
                return;
            }
            if app.overlay == Overlay::Picker(PickerTab::Team) && app.picker.listing.is_none() {
                list_team_models(app);
            }
            app.overlay_query.push_str(&clean);
            app.overlay_selected = 0;
            if matches!(app.overlay, Overlay::Skills) {
                app.skills_filter_mode = true;
            }
            if app.overlay == Overlay::Rules {
                app.rules_filter_mode = true;
            }
            sync_picker_selection(app);
            if matches!(app.overlay, Overlay::Find) {
                app.update_find_matches();
                jump_and_expand_find(app, last_areas);
            }
        } else if matches!(app.overlay, Overlay::None) && app.role == PaneRole::Main {
            let mut pasted = pasted;
            if paste_into_request(app, &pasted) {
                unsafe { pasted.as_bytes_mut().fill(0) };
                return;
            }
            handle_smart_text_paste(app, &pasted);
            app.last_typed_at = Some(Instant::now());
        }
    }
}

pub(super) fn overlay_accepts_text_paste(app: &AppState) -> bool {
    match app.overlay {
        Overlay::Picker(_)
        | Overlay::Help
        | Overlay::Resume
        | Overlay::TurnJump
        | Overlay::Find
        | Overlay::Mcp
        | Overlay::Rules => true,
        Overlay::Skills => app.skills_confirm.is_none(),
        Overlay::Settings => {
            app.settings_capturing_shortcut.is_none()
                && (app.settings_editing_text.is_some()
                    || matches!(
                        app.settings_tab,
                        SettingsTab::General | SettingsTab::Shortcuts | SettingsTab::Colors
                    ))
        }
        _ => false,
    }
}
