//! Looking at a session that is led elsewhere: in a terminal of its own with `--view`, or an
//! executor in place of the main session.

use super::keys::overlay_accepts_text_paste;
use super::*;

const FIRST_TRIES: usize = 40;
const FIRST_PAUSE: Duration = Duration::from_millis(250);
/// An executor that sleeps may be used again in an hour, or never.
const PAUSE: Duration = Duration::from_secs(2);

impl Ui {
    /// Runs `f` on what is on screen: the main session, or the executor shown in its place.
    pub(super) fn on_screen<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let team = &self.app.team;
        let at = team
            .workers
            .iter()
            .position(|w| Some(&w.id) == team.viewed.as_ref());
        let Some(at) = at else {
            self.app.team.viewed = None;
            return f(self);
        };
        let mut worker = self.app.team.workers.remove(at);
        std::mem::swap(&mut self.app, &mut *worker.app);
        std::mem::swap(&mut self.tx, &mut worker.tx);
        // There is one spinner and one place for a toast.
        self.app.spinner_tick = worker.app.spinner_tick;
        self.app.status_toast = worker.app.status_toast.take();
        self.app.kitty_enabled = worker.app.kitty_enabled;
        std::mem::swap(&mut self.app.bar_outputs, &mut worker.app.bar_outputs);
        let result = f(self);
        std::mem::swap(&mut self.app, &mut *worker.app);
        std::mem::swap(&mut self.tx, &mut worker.tx);
        self.app.status_toast = worker.app.status_toast.take();
        std::mem::swap(&mut self.app.bar_outputs, &mut worker.app.bar_outputs);
        if std::mem::take(&mut worker.app.should_quit) {
            worker.app.close_overlay();
            worker.app.clear_selection();
            self.app.team.viewed = None;
        }
        self.app.team.workers.insert(at, worker);
        result
    }

    /// A key press while a session is on screen that takes no prompts here.
    pub(super) fn on_viewer_key(&mut self, kev: KeyEvent) {
        let Self {
            app,
            client,
            tx,
            proto,
            keybindings,
            areas,
            ..
        } = self;
        if overlay_accepts_text_paste(app)
            && keybindings.match_action(kev, &app.settings.shortcuts, &app.plugins.commands)
                == Some(Action::PasteImage)
        {
            spawn_smart_clipboard_paste(tx);
            return;
        }
        if handle_overlay_key(kev, app, client, tx, proto, areas) {
            return;
        }
        let prompts = areas.as_ref().map(|a| a.prompt_indices.clone());
        let page = app.timeline_viewport_height.saturating_sub(2).max(1) as usize;
        match keybindings.match_action(kev, &app.settings.shortcuts, &app.plugins.commands) {
            Some(Action::CopyOrCancel) => match copy_active_selection(app, areas, proto) {
                Some(n) => app.set_toast(format!("Copied {n} chars")),
                None if !kev.modifiers.contains(KeyModifiers::SHIFT) => app.should_quit = true,
                None => {}
            },
            Some(Action::Quit) => app.should_quit = true,
            Some(Action::InterruptOrClose) if app.has_selection() => app.clear_selection(),
            // By itself, Esc would close a pane that someone else opened.
            Some(Action::InterruptOrClose) if app.role == PaneRole::Worker => {
                app.should_quit = true;
            }
            Some(Action::ToggleFoldAll) => toggle_expand_all(app, client, tx),
            Some(Action::ToggleTurnFold) => {
                let last = app.turns.len().checked_sub(1);
                if let Some(turn) = app.focused_turn.or(last) {
                    toggle_turn_fold(app, turn, client, tx);
                }
            }
            Some(Action::PrevPrompt) => app.jump_to_prev_prompt(&prompts.unwrap_or_default()),
            Some(Action::NextPrompt) => app.jump_to_next_prompt(&prompts.unwrap_or_default()),
            Some(Action::OpenFind) => {
                app.overlay = Overlay::Find;
                app.overlay_query.clear();
                app.find_matches.clear();
                app.find_idx = 0;
            }
            Some(Action::OpenTurnJump) => {
                app.overlay = Overlay::TurnJump;
                app.overlay_query.clear();
                app.overlay_selected = 0;
            }
            Some(Action::OpenDocDiff) => open_diff_viewer(app, tx),
            Some(_) => {}
            None => match kev.code {
                KeyCode::Char('q') => app.should_quit = true,
                KeyCode::Up | KeyCode::Char('k') => scroll_back(app, 1),
                KeyCode::Down | KeyCode::Char('j') => scroll_on(app, 1),
                KeyCode::PageUp => scroll_back(app, page),
                KeyCode::PageDown | KeyCode::Char(' ') => scroll_on(app, page),
                KeyCode::Home | KeyCode::Char('g') => scroll_back(app, usize::MAX),
                KeyCode::End | KeyCode::Char('G') => scroll_on(app, usize::MAX),
                _ => {}
            },
        }
    }
}

fn scroll_back(app: &mut AppState, rows: usize) {
    app.follow_tail = false;
    app.scroll_offset = app.scroll_offset.saturating_add(rows);
}

fn scroll_on(app: &mut AppState, rows: usize) {
    app.scroll_offset = app.scroll_offset.saturating_sub(rows);
    app.follow_tail = app.scroll_offset == 0;
}

/// Joins the session as soon as its owner has it open, and again after it was closed.
pub(super) fn view_session(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    static VIEW_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let my_gen = VIEW_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let request = app.begin_session_request();
    let params = json!({ "sessionId": app.session_id, "readOnly": true });
    let (client, tx) = (client.clone(), tx.clone());
    tokio::spawn(async move {
        for attempt in 0.. {
            if VIEW_GEN.load(std::sync::atomic::Ordering::SeqCst) != my_gen {
                return;
            }
            if client.connect().await.is_ok() {
                let answer = client
                    .call_if_connected("session.attach", Some(params.clone()))
                    .await;
                let info = answer.map(|v| serde_json::from_value(v["session"].clone()));
                if let Ok(Ok(info)) = info {
                    let info = Ok(info);
                    let _ = tx.send(InternalMsg::SessionReady { request, info });
                    return;
                }
            }
            if tx.is_closed() || VIEW_GEN.load(std::sync::atomic::Ordering::SeqCst) != my_gen {
                return;
            }
            let first = attempt < FIRST_TRIES;
            tokio::time::sleep(if first { FIRST_PAUSE } else { PAUSE }).await;
        }
    });
}

/// Shows what is on disk of a session that was just joined to view it.
pub(super) fn show_saved_turns(app: &mut AppState) {
    if app.role != PaneRole::Viewer {
        return;
    }
    let window = clamp_resume_window_turns(app.settings.resume_window_turns);
    if let Ok((turns, hidden)) = history::load_turns_windowed(&app.session_id, window) {
        app.turns = turns;
        app.hidden_earlier_turns = hidden;
    }
    if app.is_running && app.turns.last().is_none_or(|t| t.completed) {
        let turn_id = format!("t-{}", app.turns.len() + app.hidden_earlier_turns + 1);
        app.turns.push(TurnState::new(turn_id, String::new()));
    }
}

/// Loads what the owner of a viewed session has saved. Events that this process missed while it
/// started are in there.
pub(super) fn reload_viewed_turns(app: &AppState, tx: &mpsc::UnboundedSender<InternalMsg>) {
    let session_id = app.session_id.clone();
    let window = clamp_resume_window_turns(app.settings.resume_window_turns);
    let tx = tx.clone();
    tokio::spawn(async move {
        // The owner saves when it gets the event that led here.
        tokio::time::sleep(Duration::from_millis(400)).await;
        let load = move || history::load_turns_windowed(&session_id, window);
        if let Ok(Ok((turns, hidden))) = tokio::task::spawn_blocking(load).await {
            let _ = tx.send(InternalMsg::ViewedTurns { turns, hidden });
        }
    });
}
