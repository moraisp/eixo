//! Composer input: pastes, drafts, popups and the pointer.

use super::*;

pub(super) fn attach_paths_with_toast(app: &mut AppState, paths: Vec<PathBuf>) {
    let mut attached: Vec<Attachment> = Vec::new();
    let mut first_err: Option<String> = None;
    let max_edge =
        crate::state::settings::clamp_attachment_max_edge_px(app.settings.attachment_max_edge_px);
    for path in paths {
        match attach_local_file_with_max_edge(&path, &app.attachments, max_edge) {
            Ok(att) => {
                attached.push(att.clone());
                app.attachments.push(att);
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    if attached.len() == 1 {
        let a = &attached[0];
        let msg = format!("Attached {} ({})", a.name, format_bytes(a.size_bytes));
        if let Some(err) = first_err {
            app.set_toast(format!("{msg} · error: {err}"));
        } else {
            app.set_toast(msg);
        }
    } else if attached.len() > 1 {
        let msg = format!("Attached {} files", attached.len());
        if let Some(err) = first_err {
            app.set_toast(format!("{msg} · error: {err}"));
        } else {
            app.set_toast(msg);
        }
    } else if let Some(err) = first_err {
        app.set_toast(err);
    }
}

pub(super) fn handle_smart_text_paste(app: &mut AppState, raw: &str) {
    if let Some(paths) = detect_pasted_file_paths(raw, &app.cwd) {
        attach_paths_with_toast(app, paths);
        return;
    }
    let norm = if raw.contains('\r') {
        raw.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        raw.to_string()
    };
    if norm.len() >= PASTED_TEXT_ATTACHMENT_THRESHOLD_BYTES {
        match attach_pasted_text_file(&norm, &app.attachments) {
            Ok(att) => {
                let msg = format!(
                    "Large paste ({}) attached as {}",
                    format_bytes(att.size_bytes),
                    att.name
                );
                app.attachments.push(att);
                app.set_toast(msg);
            }
            Err(e) => {
                app.insert_pasted_block(norm);
                app.set_toast(format!("Paste collapsed (attach failed: {e})"));
            }
        }
        return;
    }
    let line_count = norm.lines().count();
    let char_count = norm.chars().count();
    let min_collapse_lines = clamp_collapse_paste_lines(app.settings.collapse_paste_lines);
    if min_collapse_lines > 0
        && (line_count >= min_collapse_lines || char_count >= COLLAPSE_PASTE_MIN_CHARS)
    {
        app.insert_pasted_block(norm);
        return;
    }
    app.insert_str(&norm);
}

pub(super) fn spawn_smart_clipboard_paste(tx: &mpsc::UnboundedSender<InternalMsg>) {
    let txc = tx.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(read_clipboard_smart)
            .await
            .unwrap_or_else(|e| Err(format!("clipboard task failed: {e}")));
        let _ = txc.send(InternalMsg::ClipboardPasted(res));
    });
}

pub(super) fn stash_or_restore_draft(app: &mut AppState) {
    let has_draft = !app.composer_text.is_empty() || !app.attachments.is_empty();
    let pasted_blocks = std::mem::take(&mut app.pasted_blocks);
    let draft = has_draft.then(|| StashedDraft {
        text: app.clear_composer(),
        attachments: std::mem::take(&mut app.attachments),
        pasted_blocks,
    });
    let stashed = std::mem::replace(&mut app.stashed_draft, draft);
    let restored = stashed.is_some();
    if let Some(stashed) = stashed {
        app.set_composer_text(&stashed.text);
        app.pasted_blocks = stashed.pasted_blocks;
        app.attachments = stashed.attachments;
    }
    match (has_draft, restored) {
        (true, true) => app.set_toast("Swapped with the stashed draft"),
        (true, false) => app.set_toast("Draft stashed (Ctrl+S to restore)"),
        (false, true) => app.set_toast("Restored stashed draft"),
        (false, false) => {}
    }
}

#[derive(Debug, Clone)]
pub(super) struct MouseDragState {
    pub(super) down_col: u16,
    pub(super) last_row: u16,
    pub(super) dragged: bool,
    pub(super) row_dragged: bool,
    pub(super) started_in_overlay: bool,
    pub(super) started_inside_overlay: bool,
    pub(super) started_in_popup: bool,
    pub(super) started_inside_popup: bool,
    pub(super) started_on_rail: bool,
    pub(super) started_in_timeline: bool,
    pub(super) started_in_composer: bool,
    pub(super) timeline_anchor: Option<(usize, usize)>,
    pub(super) composer_anchor: Option<usize>,
    pub(super) pressed_hit: Option<UiHit>,
    pub(super) pressed_timeline_hit: Option<TimelineHit>,
    pub(super) suppress_up: bool,
    pub(super) selection_created: bool,
}

/// Adds what was typed to the history, as an older prompt is about to take its place.
fn keep_draft_in_history(app: &mut AppState) {
    let draft = app.resolve_composer_text_for_send();
    let shown = app.history_idx.and_then(|i| app.prompt_history.get(i));
    if !draft.trim().is_empty() && shown != Some(&draft) {
        app.prompt_history.push(draft);
    }
}

pub(super) fn handle_composer_vertical_key(
    app: &mut AppState,
    text_width: usize,
    up: bool,
    extend: bool,
) {
    let delta = if up { -1 } else { 1 };
    if let Some(pos) = crate::ui::composer::move_cursor_vertical(
        &app.composer_text,
        app.composer_cursor,
        text_width,
        delta,
    ) {
        app.move_composer_cursor_to(pos, extend);
        return;
    }
    if extend {
        let target = if up { 0 } else { app.composer_text.len() };
        app.move_composer_cursor_to(target, true);
        return;
    }
    if up {
        if (app.composer_text.is_empty()
            || app.history_idx.is_some()
            || !app.composer_text.contains('\n'))
            && !app.prompt_history.is_empty()
        {
            let last = app.prompt_history.len() - 1;
            keep_draft_in_history(app);
            let idx = app.history_idx.map_or(last, |i| i.saturating_sub(1));
            app.history_idx = Some(idx);
            let h = app.prompt_history[idx].clone();
            app.set_composer_text(&h);
        }
    } else if let Some(i) = app.history_idx {
        keep_draft_in_history(app);
        if i + 1 < app.prompt_history.len() {
            app.history_idx = Some(i + 1);
            let h = app.prompt_history[i + 1].clone();
            app.set_composer_text(&h);
        } else {
            app.clear_composer();
        }
    }
}

pub(super) fn apply_popup_item(idx: usize, app: &mut AppState) {
    if !app.slash_popup.is_empty() {
        if let Some(item) = app.slash_popup.get(idx).cloned() {
            app.slash_seq = app.slash_seq.wrapping_add(1);
            app.files_seq = app.files_seq.wrapping_add(1);
            app.clear_composer();
            app.insert_str(&item.value);
            app.slash_popup.clear();
        }
    } else if !app.at_popup.is_empty() {
        if let Some(item) = app.at_popup.get(idx).cloned() {
            app.slash_seq = app.slash_seq.wrapping_add(1);
            app.files_seq = app.files_seq.wrapping_add(1);
            let cur = app.clamped_cursor();
            // Not the last `@`: a path can have one too, as `@types/`.
            if let Some(pos) = app.current_at_query().map(|q| cur - q.len() - 1) {
                app.composer_text
                    .replace_range(pos..cur, &format!("@{} ", item.value));
                app.composer_cursor = pos + item.value.len() + 2;
                app.composer_selection = None;
                app.composer_follow_cursor = true;
                app.prune_orphan_pasted_blocks();
            }
            app.at_popup.clear();
        }
    }
}

pub(super) fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    col >= rect.x
        && col < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}
