//! Clicks, drags and the wheel outside of what overlays handle themselves.

use super::*;

/// The request whose card is under the pointer.
fn card_under<'a>(
    app: &'a mut AppState,
    areas: &Option<LayoutAreas>,
    m: &MouseEvent,
) -> Option<&'a mut PendingRequest> {
    let card = areas.as_ref()?.request_card;
    let is_there = app.overlay == Overlay::None && rect_contains(card, m.column, m.row);
    app.pending_requests.first_mut().filter(|_| is_there)
}

impl Ui {
    /// Handles one mouse event.
    pub(super) fn on_mouse(&mut self, m: MouseEvent) {
        self.on_screen(|ui| ui.point(m));
        if matches!(m.kind, MouseEventKind::Down(_)) {
            self.run_team();
        }
        self.run_plugins();
    }

    fn point(&mut self, m: MouseEvent) {
        let Self {
            app,
            client,
            tx,
            proto,
            kitty,
            areas: last_areas,
            drag: drag_state,
            last_click,
            ..
        } = self;
        match m.kind {
            MouseEventKind::ScrollUp => {
                let wheel_lines = clamp_mouse_scroll_lines(app.settings.mouse_scroll_lines);
                if matches!(app.overlay, Overlay::DocDiff) {
                    app.doc_scroll = app.doc_scroll.saturating_sub(wheel_lines);
                } else if let Some(len) = overlay_item_count(app) {
                    app.overlay_selected = step_index(app.overlay_selected, len, -1);
                    sync_picker_selection(app);
                } else if matches!(app.overlay, Overlay::Plugin | Overlay::Status) {
                    let cur = app.card_scroll.min(app.card_max_scroll.get());
                    app.card_scroll = cur.saturating_sub(wheel_lines);
                } else if matches!(app.overlay, Overlay::Context) {
                    // ignore timeline scroll behind modal
                } else if !app.slash_popup.is_empty() || !app.at_popup.is_empty() {
                    let len = if !app.slash_popup.is_empty() {
                        app.slash_popup.len()
                    } else {
                        app.at_popup.len()
                    };
                    app.popup_selected = step_index(app.popup_selected, len, -1);
                } else if let Some(request) = card_under(app, last_areas, &m) {
                    request.scroll_by(-(wheel_lines as isize));
                } else if matches!(app.overlay, Overlay::None)
                    && last_areas
                        .as_ref()
                        .is_some_and(|a| rect_contains(a.bg_terminal, m.column, m.row))
                {
                    let max_scroll = app
                        .bg_terminal_total_lines
                        .saturating_sub(app.bg_terminal_viewport_height);
                    if max_scroll > 0 {
                        app.bg_terminal_follow_tail = false;
                        app.bg_terminal_scroll = app
                            .bg_terminal_scroll
                            .saturating_add(wheel_lines)
                            .min(max_scroll);
                    }
                } else if matches!(app.overlay, Overlay::None)
                    && app.bg_panel_expanded
                    && app.bg_list_viewport > 0
                    && app.bg_list_total > app.bg_list_viewport
                    && last_areas
                        .as_ref()
                        .is_some_and(|a| rect_contains(a.bg_panel, m.column, m.row))
                {
                    app.bg_list_scroll = app.bg_list_scroll.saturating_sub(wheel_lines);
                } else if matches!(app.overlay, Overlay::None)
                    && last_areas
                        .as_ref()
                        .is_some_and(|a| rect_contains(a.status_drawer, m.column, m.row))
                {
                    let max_scroll = app
                        .status_drawer_total_lines
                        .saturating_sub(app.status_drawer_viewport_height);
                    if max_scroll > 0 {
                        app.status_drawer_follow_tail = false;
                        app.status_drawer_scroll =
                            app.status_drawer_scroll.saturating_add(2).min(max_scroll);
                    }
                } else if matches!(app.overlay, Overlay::None)
                    && last_areas
                        .as_ref()
                        .is_some_and(|a| rect_contains(a.composer, m.column, m.row))
                {
                    let max_scroll = app
                        .composer_total_lines
                        .saturating_sub(app.composer_viewport_height);
                    if max_scroll > 0 {
                        app.composer_scroll = app.composer_scroll.saturating_sub(2).min(max_scroll);
                        app.composer_follow_cursor = false;
                    }
                } else {
                    app.follow_tail = false;
                    app.scroll_offset = app.scroll_offset.saturating_add(wheel_lines as usize);
                }
            }
            MouseEventKind::ScrollDown => {
                let wheel_lines = clamp_mouse_scroll_lines(app.settings.mouse_scroll_lines);
                if matches!(app.overlay, Overlay::DocDiff) {
                    app.doc_scroll = app.doc_scroll.saturating_add(wheel_lines);
                } else if let Some(len) = overlay_item_count(app) {
                    app.overlay_selected = step_index(app.overlay_selected, len, 1);
                    sync_picker_selection(app);
                } else if matches!(app.overlay, Overlay::Plugin | Overlay::Status) {
                    let max_scroll = app.card_max_scroll.get();
                    app.card_scroll = app
                        .card_scroll
                        .min(max_scroll)
                        .saturating_add(wheel_lines)
                        .min(max_scroll);
                } else if matches!(app.overlay, Overlay::Context) {
                    // ignore timeline scroll behind modal
                } else if !app.slash_popup.is_empty() || !app.at_popup.is_empty() {
                    let len = if !app.slash_popup.is_empty() {
                        app.slash_popup.len()
                    } else {
                        app.at_popup.len()
                    };
                    app.popup_selected = step_index(app.popup_selected, len, 1);
                } else if let Some(request) = card_under(app, last_areas, &m) {
                    request.scroll_by(wheel_lines as isize);
                } else if matches!(app.overlay, Overlay::None)
                    && last_areas
                        .as_ref()
                        .is_some_and(|a| rect_contains(a.bg_terminal, m.column, m.row))
                {
                    app.bg_terminal_scroll = app.bg_terminal_scroll.saturating_sub(wheel_lines);
                    if app.bg_terminal_scroll == 0 {
                        app.bg_terminal_follow_tail = true;
                    }
                } else if matches!(app.overlay, Overlay::None)
                    && app.bg_panel_expanded
                    && app.bg_list_viewport > 0
                    && app.bg_list_total > app.bg_list_viewport
                    && last_areas
                        .as_ref()
                        .is_some_and(|a| rect_contains(a.bg_panel, m.column, m.row))
                {
                    let max_scroll = app.bg_list_total.saturating_sub(app.bg_list_viewport);
                    app.bg_list_scroll = app
                        .bg_list_scroll
                        .saturating_add(wheel_lines)
                        .min(max_scroll);
                } else if matches!(app.overlay, Overlay::None)
                    && last_areas
                        .as_ref()
                        .is_some_and(|a| rect_contains(a.status_drawer, m.column, m.row))
                {
                    app.status_drawer_scroll = app.status_drawer_scroll.saturating_sub(2);
                    if app.status_drawer_scroll == 0 {
                        app.status_drawer_follow_tail = true;
                    }
                } else if matches!(app.overlay, Overlay::None)
                    && last_areas
                        .as_ref()
                        .is_some_and(|a| rect_contains(a.composer, m.column, m.row))
                {
                    let max_scroll = app
                        .composer_total_lines
                        .saturating_sub(app.composer_viewport_height);
                    if max_scroll > 0 {
                        app.composer_scroll = app.composer_scroll.saturating_add(2).min(max_scroll);
                        app.composer_follow_cursor = false;
                    }
                } else {
                    app.scroll_offset = app.scroll_offset.saturating_sub(wheel_lines as usize);
                    if app.scroll_offset == 0 {
                        app.follow_tail = true;
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let now_inst = std::time::Instant::now();
                let click_count = match *last_click {
                    Some((prev_t, pc, pr, cnt))
                        if now_inst.duration_since(prev_t) < Duration::from_millis(400)
                            && pc == m.column
                            && pr == m.row =>
                    {
                        cnt.saturating_add(1).min(3)
                    }
                    _ => 1,
                };
                *last_click = Some((now_inst, m.column, m.row, click_count));

                let overlay_open = !matches!(app.overlay, Overlay::None);
                let popup_open = !app.slash_popup.is_empty() || !app.at_popup.is_empty();
                let mut ds = MouseDragState {
                    down_col: m.column,
                    last_row: m.row,
                    dragged: false,
                    row_dragged: false,
                    started_in_overlay: overlay_open,
                    started_inside_overlay: false,
                    started_in_popup: !overlay_open && popup_open,
                    started_inside_popup: false,
                    started_on_rail: false,
                    started_in_timeline: false,
                    started_in_composer: false,
                    timeline_anchor: None,
                    composer_anchor: None,
                    pressed_hit: None,
                    pressed_timeline_hit: None,
                    suppress_up: false,
                    selection_created: false,
                };
                if let Some(ref areas) = last_areas {
                    if areas
                        .ui_hits
                        .iter()
                        .rev()
                        .any(|r| r.hit == UiHit::DismissToast && r.contains(m.column, m.row))
                    {
                        app.status_toast = None;
                        ds.suppress_up = true;
                    } else if overlay_open {
                        ds.started_inside_overlay = areas
                            .overlay_rect
                            .is_some_and(|r| rect_contains(r, m.column, m.row));
                        if ds.started_inside_overlay {
                            ds.pressed_hit = areas
                                .ui_hits
                                .iter()
                                .rev()
                                .find(|r| {
                                    r.contains(m.column, m.row)
                                        && matches!(
                                            r.hit,
                                            UiHit::OverlayItem(_)
                                                | UiHit::OverlayToggleHandoff
                                                | UiHit::OverlayCycleEffort
                                                | UiHit::OverlayCycleSpeed
                                                | UiHit::OverlayApplyModel
                                                | UiHit::OverlaySetDefaultModel
                                                | UiHit::OverlayPickerTab(_)
                                                | UiHit::OverlayCycleTeamRow(_)
                                                | UiHit::OverlayApplyPicker
                                                | UiHit::OverlayToggleMcpDeferred(_)
                                                | UiHit::OverlayToggleRule(_)
                                                | UiHit::PluginCard(_)
                                                | UiHit::OverlayRefreshStatus
                                                | UiHit::OverlayCopyStatus
                                                | UiHit::OverlayCompactContext
                                                | UiHit::OverlayToggleBgCompaction
                                                | UiHit::OverlayCompactThresholdStep(_)
                                                | UiHit::OverlayCompactThresholdSet(_)
                                                | UiHit::OverlaySettingsTab(_)
                                                | UiHit::OverlayResetShortcuts
                                                | UiHit::OverlayKey(..)
                                                | UiHit::OverlaySkillScopeTab(_)
                                                | UiHit::OverlaySkillFilter
                                                | UiHit::OverlaySkillSort
                                                | UiHit::OverlaySkillToggleHidden
                                                | UiHit::OverlaySkillToggleEnabled
                                                | UiHit::OverlaySkillDelete
                                                | UiHit::OverlaySkillDedup
                                                | UiHit::OverlaySkillDedupAll
                                                | UiHit::OverlaySkillUpdate
                                                | UiHit::OverlaySkillCheckUpdates
                                                | UiHit::OverlaySkillConfirmOk
                                                | UiHit::OverlaySkillConfirmCancel
                                                | UiHit::OverlaySkillConfirmToggleTarget
                                                | UiHit::OverlayCopyDoc
                                                | UiHit::OverlayClose
                                                | UiHit::OverlayOpenDocExternal
                                                | UiHit::OverlayCopyDocScp
                                                | UiHit::OverlayShareMedia
                                                | UiHit::OverlayToggleHtmlSource
                                                | UiHit::OverlayOpenDocLink(_)
                                                | UiHit::OverlayDocScroll(_)
                                                | UiHit::OverlayDocMediaControl { .. }
                                        )
                                })
                                .map(|r| r.hit.clone());
                        }
                    } else if popup_open {
                        ds.started_inside_popup = areas
                            .popup_rect
                            .is_some_and(|r| rect_contains(r, m.column, m.row));
                        if ds.started_inside_popup {
                            ds.pressed_hit = areas
                                .ui_hits
                                .iter()
                                .rev()
                                .find(|r| {
                                    r.contains(m.column, m.row)
                                        && matches!(r.hit, UiHit::PopupItem(_))
                                })
                                .map(|r| r.hit.clone());
                        }
                    } else if let Some(hit) = areas
                        .ui_hits
                        .iter()
                        .rev()
                        .find(|r| r.contains(m.column, m.row))
                        .map(|r| r.hit.clone())
                    {
                        match hit {
                            UiHit::OpenHarness => {
                                open_harness_switcher(app, client, tx);
                                ds.suppress_up = true;
                            }
                            UiHit::OpenModel => {
                                open_model_or_team_picker(app, client, tx);
                                ds.suppress_up = true;
                            }
                            UiHit::OpenTeam => {
                                open_team_tab(app, client, tx);
                                ds.suppress_up = true;
                            }
                            UiHit::OpenMode => {
                                open_mode_picker(app);
                                ds.suppress_up = true;
                            }
                            UiHit::Request(hit) => {
                                click_request(hit, app, client, tx);
                                ds.suppress_up = true;
                            }
                            UiHit::LeaveView => {
                                app.should_quit = true;
                                ds.suppress_up = true;
                            }
                            UiHit::CycleEffort => {
                                cycle_effort(app, client, tx);
                                ds.suppress_up = true;
                            }
                            UiHit::ToggleFast => {
                                toggle_fast(app, client, tx);
                                ds.suppress_up = true;
                            }
                            UiHit::Run(target) => {
                                if app.role == PaneRole::Main {
                                    let _ = tx.send(InternalMsg::RunTarget(target));
                                }
                                ds.suppress_up = true;
                            }
                            UiHit::PluginItem(item) => {
                                let msg = PluginMsg::ItemClicked(item);
                                let _ = tx.send(InternalMsg::Plugin(msg));
                                ds.suppress_up = true;
                            }
                            UiHit::OpenContext => {
                                open_context_overlay(app);
                                ds.suppress_up = true;
                            }
                            UiHit::CopySelection => {
                                if let Some(n) = copy_active_selection(app, last_areas, proto) {
                                    app.set_toast(format!(
                                        "Copied {n} char{}",
                                        if n == 1 { "" } else { "s" }
                                    ));
                                }
                                ds.suppress_up = true;
                            }
                            UiHit::ClearSelection => {
                                app.clear_selection();
                                ds.suppress_up = true;
                            }
                            UiHit::SteerQueued => {
                                send_first_queued(app, proto, client, tx);
                                ds.suppress_up = true;
                            }
                            UiHit::EditQueued => {
                                if app.unlock_first_queued_to_composer() {
                                    app.set_toast("Unlocked queued message for editing");
                                }
                                ds.suppress_up = true;
                            }
                            UiHit::ToggleTodos => {
                                let next = !app.todos_is_expanded();
                                app.todos_expanded = Some(next);
                                ds.suppress_up = true;
                            }
                            UiHit::ToggleBgPanel => {
                                app.toggle_bg_panel();
                                ds.suppress_up = true;
                            }
                            UiHit::ToggleStatusDrawer => {
                                toggle_status_drawer(app, client, tx);
                                ds.suppress_up = true;
                            }
                            UiHit::OpenBackgroundTask(task_id) => {
                                open_background_task_action(&task_id, app, client, tx, true);
                                ds.suppress_up = true;
                            }
                            UiHit::KillBackgroundTask(task_id) => {
                                kill_background_task_action(&task_id, app, client, tx);
                                ds.suppress_up = true;
                            }
                            UiHit::OpenSubagent(subagent_id) => {
                                open_subagent_action(&subagent_id, app, tx, true);
                                ds.suppress_up = true;
                            }
                            UiHit::KillSubagent(subagent_id) => {
                                kill_subagent_action(&subagent_id, app, client, tx);
                                ds.suppress_up = true;
                            }
                            UiHit::CloseBgTerminal => {
                                app.close_bg_terminal();
                                ds.suppress_up = true;
                            }
                            UiHit::ScrollBgTerminalTail => {
                                app.bg_terminal_scroll = 0;
                                app.bg_terminal_follow_tail = true;
                                ds.suppress_up = true;
                            }
                            UiHit::JumpToTurn(turn_idx) => {
                                app.clear_selection();
                                let ln = areas.prompt_indices.get(turn_idx).copied();
                                app.jump_to_turn_at_line(turn_idx, ln);
                                ds.suppress_up = true;
                            }
                            UiHit::ExpandPastedBlock(id) => {
                                ds.started_in_composer = true;
                                let tr = areas.composer_text_rect;
                                if tr.width > 0 && tr.height > 0 {
                                    let row = m
                                        .row
                                        .saturating_sub(tr.y)
                                        .saturating_add(app.composer_scroll);
                                    let col = m.column.saturating_sub(tr.x);
                                    ds.composer_anchor =
                                        Some(crate::ui::composer::cursor_byte_at_visual_pos(
                                            &app.composer_text,
                                            tr.width as usize,
                                            row as usize,
                                            col as usize,
                                        ));
                                }
                                ds.pressed_hit = Some(UiHit::ExpandPastedBlock(id));
                            }
                            UiHit::RemoveAttachment(id) => {
                                ds.pressed_hit = Some(UiHit::RemoveAttachment(id));
                            }
                            UiHit::OpenAttachment(id) => {
                                ds.pressed_hit = Some(UiHit::OpenAttachment(id));
                            }
                            _ => {}
                        }
                    } else if m.column.saturating_add(1) == areas.timeline.right()
                        && m.row >= areas.timeline.y
                        && m.row < areas.timeline.bottom()
                    {
                        ds.started_on_rail = true;
                        let rel =
                            (m.row - areas.timeline.y) as f32 / areas.timeline.height.max(1) as f32;
                        let target_line = (rel * areas.total_lines as f32) as usize;
                        if let Some((idx, &ln)) = areas
                            .prompt_indices
                            .iter()
                            .enumerate()
                            .min_by_key(|(_, &ln)| ln.abs_diff(target_line))
                        {
                            app.jump_to_turn_at_line(idx, Some(ln));
                        }
                        ds.suppress_up = true;
                    } else if m.column >= areas.timeline.x
                        && m.column.saturating_add(1) < areas.timeline.right()
                        && m.row >= areas.timeline.y
                        && m.row < areas.timeline.bottom()
                    {
                        ds.started_in_timeline = true;
                        let doc_line = (m.row - areas.timeline.y) as usize + areas.scroll_y;
                        let rel_col = m.column.saturating_sub(areas.timeline.x) as usize;
                        ds.timeline_anchor = Some((doc_line, rel_col));
                        ds.pressed_timeline_hit = areas
                            .hit_rows
                            .iter()
                            .find(|(ln, col_rng, _)| {
                                *ln == doc_line
                                    && col_rng.is_none_or(|(s, e)| {
                                        (rel_col as u16) >= s && (rel_col as u16) < e
                                    })
                            })
                            .map(|(_, _, h)| h.clone());
                        if click_count == 2 {
                            if let Some(line_txt) = areas.timeline_plain_lines.get(doc_line) {
                                if let Some((ws, we)) =
                                    crate::ui::timeline::word_range_at_col(line_txt, rel_col)
                                {
                                    app.set_timeline_selection((doc_line, ws), (doc_line, we));
                                    ds.selection_created = true;
                                }
                            }
                            ds.suppress_up = true;
                        } else if click_count >= 3 {
                            if doc_line < areas.timeline_plain_lines.len() {
                                app.set_timeline_selection((doc_line, 0), (doc_line, usize::MAX));
                                ds.selection_created = true;
                            }
                            ds.suppress_up = true;
                        }
                    } else if rect_contains(areas.composer_text_rect, m.column, m.row) {
                        ds.started_in_composer = true;
                        let tr = areas.composer_text_rect;
                        if tr.width > 0 && tr.height > 0 {
                            let row = m
                                .row
                                .saturating_sub(tr.y)
                                .min(tr.height.saturating_sub(1))
                                .saturating_add(app.composer_scroll);
                            let col = m.column.saturating_sub(tr.x);
                            let byte = crate::ui::composer::cursor_byte_at_visual_pos(
                                &app.composer_text,
                                tr.width as usize,
                                row as usize,
                                col as usize,
                            );
                            ds.composer_anchor = Some(byte);
                            if click_count == 2 {
                                let (ws, we) = crate::ui::composer::word_byte_range_at(
                                    &app.composer_text,
                                    byte,
                                );
                                app.set_composer_selection(ws, we);
                                app.composer_cursor = we;
                                ds.selection_created = true;
                                ds.suppress_up = true;
                            } else if click_count >= 3 {
                                let (ls, le) = crate::ui::composer::line_byte_range_at(
                                    &app.composer_text,
                                    byte,
                                );
                                app.set_composer_selection(ls, le);
                                app.composer_cursor = le;
                                ds.selection_created = true;
                                ds.suppress_up = true;
                            }
                        }
                    }
                }
                *drag_state = Some(ds);
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(ref mut ds) = drag_state {
                    if m.column != ds.down_col || m.row != ds.last_row {
                        ds.dragged = true;
                    }
                    if ds.started_on_rail {
                        if let Some(ref areas) = last_areas {
                            let clamped_r = m.row.clamp(
                                areas.timeline.y,
                                areas
                                    .timeline
                                    .y
                                    .saturating_add(areas.timeline.height.saturating_sub(1)),
                            );
                            let rel = (clamped_r - areas.timeline.y) as f32
                                / areas.timeline.height.saturating_sub(1).max(1) as f32;
                            let max_scroll = app.max_timeline_scroll();
                            let target_y = (rel * max_scroll as f32).round() as usize;
                            app.scroll_offset = max_scroll.saturating_sub(target_y);
                            app.follow_tail = app.scroll_offset == 0;
                        }
                    } else if ds.started_in_timeline && !ds.suppress_up {
                        if let (Some(anchor), Some(ref areas)) = (ds.timeline_anchor, last_areas) {
                            let tl_bottom = areas.timeline.y.saturating_add(areas.timeline.height);
                            if m.row < areas.timeline.y {
                                app.follow_tail = false;
                                app.scroll_offset = app.scroll_offset.saturating_add(1);
                            } else if m.row >= tl_bottom {
                                app.scroll_offset = app.scroll_offset.saturating_sub(1);
                                if app.scroll_offset == 0 {
                                    app.follow_tail = true;
                                }
                            }
                            let max_row = areas
                                .timeline
                                .y
                                .saturating_add(areas.timeline.height.saturating_sub(1));
                            let clamped_r = m.row.clamp(areas.timeline.y, max_row);
                            let doc_line = (clamped_r - areas.timeline.y) as usize + areas.scroll_y;
                            let max_line = areas.timeline_plain_lines.len().saturating_sub(1);
                            let doc_line = doc_line.min(max_line);
                            let content_right = areas
                                .timeline
                                .x
                                .saturating_add(areas.timeline.width.saturating_sub(1));
                            let rel_col = m
                                .column
                                .clamp(areas.timeline.x, content_right)
                                .saturating_sub(areas.timeline.x)
                                as usize;
                            if ds.dragged {
                                app.set_timeline_selection(anchor, (doc_line, rel_col));
                                ds.selection_created = true;
                            }
                        }
                    } else if ds.started_in_composer && !ds.suppress_up {
                        if let (Some(anchor), Some(ref areas)) = (ds.composer_anchor, last_areas) {
                            let tr = areas.composer_text_rect;
                            if tr.width > 0 && tr.height > 0 {
                                let max_scroll = app
                                    .composer_total_lines
                                    .saturating_sub(app.composer_viewport_height);
                                if m.row < tr.y && max_scroll > 0 {
                                    app.composer_scroll = app.composer_scroll.saturating_sub(1);
                                    app.composer_follow_cursor = false;
                                } else if m.row >= tr.y.saturating_add(tr.height) && max_scroll > 0
                                {
                                    app.composer_scroll =
                                        app.composer_scroll.saturating_add(1).min(max_scroll);
                                    app.composer_follow_cursor = false;
                                }
                                let max_r = tr.y.saturating_add(tr.height.saturating_sub(1));
                                let row = m
                                    .row
                                    .clamp(tr.y, max_r)
                                    .saturating_sub(tr.y)
                                    .saturating_add(app.composer_scroll);
                                let col = m.column.saturating_sub(tr.x);
                                let byte = crate::ui::composer::cursor_byte_at_visual_pos(
                                    &app.composer_text,
                                    tr.width as usize,
                                    row as usize,
                                    col as usize,
                                );
                                if ds.dragged {
                                    app.composer_cursor = byte;
                                    app.set_composer_selection(anchor, byte);
                                    ds.selection_created = true;
                                }
                            }
                        }
                    } else if m.row != ds.last_row {
                        let delta = m.row as isize - ds.last_row as isize;
                        let first_drag = !ds.row_dragged;
                        ds.last_row = m.row;
                        ds.row_dragged = true;
                        if ds.started_in_overlay && ds.started_inside_overlay {
                            if matches!(app.overlay, Overlay::DocDiff) {
                                if delta < 0 {
                                    app.doc_scroll = app.doc_scroll.saturating_add((-delta) as u16);
                                } else {
                                    app.doc_scroll = app.doc_scroll.saturating_sub(delta as u16);
                                }
                            } else if let Some(len) = overlay_item_count(app) {
                                let base = if first_drag {
                                    match ds.pressed_hit {
                                        Some(UiHit::OverlayItem(idx)) => idx,
                                        _ => app.overlay_selected,
                                    }
                                } else {
                                    app.overlay_selected
                                };
                                app.overlay_selected = step_index(base, len, delta);
                                sync_picker_selection(app);
                            }
                        } else if ds.started_in_popup && ds.started_inside_popup {
                            let len = if !app.slash_popup.is_empty() {
                                app.slash_popup.len()
                            } else {
                                app.at_popup.len()
                            };
                            let base = if first_drag {
                                match ds.pressed_hit {
                                    Some(UiHit::PopupItem(idx)) => idx,
                                    _ => app.popup_selected,
                                }
                            } else {
                                app.popup_selected
                            };
                            app.popup_selected = step_index(base, len, delta);
                        }
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some(ds) = drag_state.take() else {
                    return;
                };
                if ds.dragged || ds.suppress_up {
                    if ds.selection_created && app.settings.auto_copy_on_selection {
                        if let Some(n) = copy_active_selection(app, last_areas, proto) {
                            app.set_toast(format!(
                                "Copied {n} char{}",
                                if n == 1 { "" } else { "s" }
                            ));
                        }
                    }
                    return;
                }
                if let Some(ref areas) = last_areas {
                    if ds.started_in_overlay && !matches!(app.overlay, Overlay::None) {
                        if ds.started_inside_overlay {
                            if let Some(hit) = ds.pressed_hit {
                                match hit {
                                    UiHit::OverlayItem(idx) => {
                                        activate_overlay_item(
                                            idx, app, client, tx, proto, last_areas,
                                        );
                                    }
                                    UiHit::OverlayToggleHandoff => {
                                        app.harness_carry_context = !app.harness_carry_context;
                                    }
                                    UiHit::OverlayCycleEffort => cycle_picker_effort(app, true),
                                    UiHit::OverlayCycleSpeed => cycle_picker_speed(app),
                                    UiHit::OverlayApplyModel => {
                                        apply_model_picker_selection(app, client, tx);
                                    }
                                    UiHit::OverlaySetDefaultModel => {
                                        set_default_and_apply_model_picker_selection(
                                            app, client, tx,
                                        );
                                    }
                                    UiHit::OverlayPickerTab(tab) => {
                                        open_picker(app, tab, client, tx);
                                    }
                                    UiHit::OverlayCycleTeamRow(idx) => {
                                        app.overlay_selected = idx;
                                        change_team_row(app, true, client, tx);
                                    }
                                    UiHit::OverlayApplyPicker => {
                                        if app.overlay == Overlay::Picker(PickerTab::Team) {
                                            apply_team_picker(app, client, tx);
                                        } else {
                                            apply_picker(app, client, tx);
                                        }
                                    }
                                    UiHit::OverlayToggleMcpDeferred(idx) => {
                                        app.overlay_selected = idx;
                                        toggle_mcp_server(app, idx, true, client, tx);
                                    }
                                    UiHit::OverlayToggleRule(idx) => {
                                        app.overlay_selected = idx;
                                        toggle_rule(app, idx, client, tx);
                                    }
                                    UiHit::PluginCard(input) => tell_card(input, tx),
                                    UiHit::OverlayRefreshStatus => {
                                        request_status(app, client, tx);
                                    }
                                    UiHit::OverlayCopyStatus => {
                                        let text = format_status_plain_text(app);
                                        copy_text_everywhere(&text, proto);
                                        app.set_toast("Copied status summary");
                                    }
                                    UiHit::OverlayCompactContext => {
                                        app.close_overlay();
                                        trigger_compact(app, "", client, tx);
                                    }
                                    UiHit::OverlayToggleBgCompaction => {
                                        app.overlay_selected = 0;
                                        toggle_bg_compaction(app, client);
                                    }
                                    UiHit::OverlayCompactThresholdStep(delta) => {
                                        app.overlay_selected = 1;
                                        step_auto_compact_percent(app, delta, client);
                                    }
                                    UiHit::OverlayCompactThresholdSet(pct) => {
                                        app.overlay_selected = 1;
                                        set_auto_compact_percent(app, pct, client);
                                    }
                                    UiHit::OverlaySettingsTab(tab) => {
                                        open_settings_modal_tab(app, tab);
                                    }
                                    UiHit::OverlayKey(code, modifiers) => {
                                        let key = KeyEvent::new(code, modifiers);
                                        handle_overlay_key(key, app, client, tx, proto, last_areas);
                                    }
                                    UiHit::OverlayResetShortcuts => {
                                        app.settings.shortcuts.clear();
                                        app.settings_capturing_shortcut = None;
                                        persist_settings_with_toast(
                                            app,
                                            "Shortcuts",
                                            "reset to defaults",
                                        );
                                    }
                                    UiHit::OverlayCopyDoc => {
                                        doc_modal_copy_action(app, proto);
                                    }
                                    UiHit::OverlayClose => {
                                        app.close_overlay();
                                    }
                                    UiHit::OverlayOpenDocExternal => {
                                        doc_modal_open_external_action(app, proto, tx);
                                    }
                                    UiHit::OverlayCopyDocScp => {
                                        doc_modal_copy_scp_action(app, proto);
                                    }
                                    UiHit::OverlayShareMedia => {
                                        doc_modal_share_media_action(app, proto);
                                    }
                                    UiHit::OverlayToggleHtmlSource => {
                                        if matches!(&app.doc_mode, DocViewerMode::Media { kind, .. } if kind == "html")
                                        {
                                            app.doc_show_html_source = !app.doc_show_html_source;
                                            app.doc_scroll = 0;
                                        }
                                    }
                                    UiHit::OverlayOpenDocLink(target) => {
                                        open_timeline_link(app, &target, proto, tx);
                                    }
                                    UiHit::OverlayDocScroll(delta) => {
                                        if delta < 0 {
                                            app.doc_scroll =
                                                app.doc_scroll.saturating_sub((-delta) as u16);
                                        } else {
                                            app.doc_scroll =
                                                app.doc_scroll.saturating_add(delta as u16);
                                        }
                                    }
                                    UiHit::OverlayDocMediaControl { slot_id, action } => {
                                        match action {
                                            MediaControlAction::TogglePlay => {
                                                kitty.toggle_media(slot_id)
                                            }
                                            MediaControlAction::SeekBack => {
                                                kitty.seek_media(slot_id, -1.0)
                                            }
                                            MediaControlAction::SeekFwd => {
                                                kitty.seek_media(slot_id, 1.0)
                                            }
                                            MediaControlAction::ToggleMute => {
                                                kitty.toggle_video_mute(slot_id)
                                            }
                                            MediaControlAction::ToggleRepeat => {
                                                kitty.toggle_repeat(slot_id)
                                            }
                                            MediaControlAction::CompareTab(tab) => {
                                                kitty.set_compare_tab(slot_id, tab)
                                            }
                                            MediaControlAction::PdfPrev => {
                                                kitty.pdf_step(slot_id, -1)
                                            }
                                            MediaControlAction::PdfNext => {
                                                kitty.pdf_step(slot_id, 1)
                                            }
                                            MediaControlAction::OpenSource(path) => {
                                                open_local_file_via_router(
                                                    app, &path, proto, tx, true,
                                                );
                                            }
                                            MediaControlAction::OpenCompare {
                                                path,
                                                before,
                                                after,
                                                mode,
                                            } => {
                                                open_compare_via_router(
                                                    app, &path, before, after, mode, proto, tx,
                                                    true,
                                                );
                                            }
                                        }
                                    }
                                    UiHit::OverlaySkillScopeTab(tab) => {
                                        app.skills_scope_tab = tab;
                                        app.overlay_selected = 0;
                                    }
                                    UiHit::OverlaySkillFilter => {
                                        app.skills_filter_mode = !app.skills_filter_mode;
                                    }
                                    UiHit::OverlaySkillSort => {
                                        app.skills_sort = app.skills_sort.next();
                                        app.overlay_selected = 0;
                                    }
                                    UiHit::OverlaySkillToggleHidden => {
                                        app.skills_show_other_harness_internal =
                                            !app.skills_show_other_harness_internal;
                                        app.overlay_selected = 0;
                                    }
                                    UiHit::OverlaySkillToggleEnabled => {
                                        trigger_skill_toggle(app, client, tx, "global");
                                    }
                                    UiHit::OverlaySkillDelete => {
                                        open_skill_delete_confirm(app);
                                    }
                                    UiHit::OverlaySkillDedup => {
                                        open_skill_dedup_confirm(app);
                                    }
                                    UiHit::OverlaySkillDedupAll => {
                                        open_skill_dedup_all_confirm(app);
                                    }
                                    UiHit::OverlaySkillUpdate => {
                                        trigger_skill_update(app, client, tx);
                                    }
                                    UiHit::OverlaySkillCheckUpdates => {
                                        trigger_skills_check_updates(app, client, tx);
                                    }
                                    UiHit::OverlaySkillConfirmOk => {
                                        execute_skill_confirm(app, client, tx);
                                    }
                                    UiHit::OverlaySkillConfirmCancel => {
                                        app.skills_confirm = None;
                                    }
                                    UiHit::OverlaySkillConfirmToggleTarget => {
                                        if let Some(ref mut confirm) = app.skills_confirm {
                                            if let SkillConfirmKind::Dedup {
                                                ref mut target_global,
                                            } = confirm.kind
                                            {
                                                *target_global = !*target_global;
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        } else if areas
                            .overlay_rect
                            .is_some_and(|r| !rect_contains(r, m.column, m.row))
                        {
                            if matches!(app.overlay, Overlay::Picker(_)) {
                                dismiss_picker(app, client, tx);
                            } else {
                                app.close_overlay();
                            }
                        }
                    } else if ds.started_in_popup
                        && (!app.slash_popup.is_empty() || !app.at_popup.is_empty())
                    {
                        if ds.started_inside_popup {
                            if let Some(UiHit::PopupItem(idx)) = ds.pressed_hit {
                                app.popup_selected = idx;
                                apply_popup_item(idx, app);
                            }
                        } else if areas
                            .popup_rect
                            .is_some_and(|r| !rect_contains(r, m.column, m.row))
                        {
                            app.slash_popup.clear();
                            app.at_popup.clear();
                        }
                    } else if !ds.started_in_overlay && !ds.started_in_popup {
                        match ds.pressed_hit {
                            Some(UiHit::ExpandPastedBlock(id)) => {
                                app.expand_pasted_block(id);
                            }
                            Some(UiHit::RemoveAttachment(id)) => {
                                if let Some(att) = app.remove_attachment_by_id(&id) {
                                    cleanup_unsent_attachment(&att);
                                    app.set_toast(format!("Removed {}", att.name));
                                }
                            }
                            Some(UiHit::OpenAttachment(id)) => {
                                if let Some(path) = app
                                    .attachments
                                    .iter()
                                    .find(|a| a.id == id)
                                    .map(|a| a.stored_path.clone())
                                {
                                    open_local_file_via_router(app, &path, proto, tx, false);
                                }
                            }
                            _ if ds.started_in_timeline && matches!(app.overlay, Overlay::None) => {
                                let had_selection = app.has_selection();
                                app.clear_selection();
                                if let Some(hit) = ds.pressed_timeline_hit {
                                    if !(had_selection
                                        && matches!(hit, TimelineHit::Message { .. }))
                                    {
                                        execute_timeline_hit(hit, app, client, tx, kitty, proto);
                                    }
                                }
                            }
                            _ if ds.started_in_composer
                                && matches!(app.overlay, Overlay::None)
                                && app.pending_requests.is_empty()
                                && app.slash_popup.is_empty()
                                && app.at_popup.is_empty() =>
                            {
                                app.clear_selection();
                                if let Some(byte) = ds.composer_anchor {
                                    app.composer_cursor = byte;
                                    app.composer_follow_cursor = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
